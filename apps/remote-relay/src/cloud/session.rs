//! Keeps short-lived browser principals, CSRF proofs and in-flight confirmations in memory.
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::http::{header, HeaderMap, HeaderName, StatusCode};
use cookie::{Cookie, SameSite};
use parking_lot::{Mutex, MutexGuard};
use uuid::Uuid;

use super::{
    devices::{self, Device},
    Pending, BUSY,
};
use crate::{
    environments::{digest, secret, Hash},
    identity::Principal,
    single, Reject,
};

const TTL: Duration = Duration::from_secs(15 * 60);
const INVALID: Reject = Reject(
    StatusCode::FORBIDDEN,
    "missing, expired or invalid browser session",
);

pub(super) struct Session {
    key: Hash,
    device_id: String,
    device_name: String,
    expires: Instant,
    pub expires_at_ms: u128,
    pub csrf: String,
    pub user: Option<Principal>,
    pub pending: tokio::sync::Mutex<Option<Pending>>,
}

type Entries = HashMap<Hash, Arc<Session>>;

pub(crate) struct Sessions {
    secure: bool,
    entries: Mutex<Entries>,
}

impl Sessions {
    pub(crate) fn new(secure: bool) -> Self {
        Self {
            secure,
            entries: Mutex::default(),
        }
    }

    fn name(&self) -> &'static str {
        if self.secure {
            "__Host-queryone-cloud"
        } else {
            "queryone-cloud-local"
        }
    }

    fn cookie(&self, token: &str) -> String {
        let lifetime = if token.is_empty() {
            0
        } else {
            TTL.as_secs() as i64
        };
        Cookie::build((self.name(), token))
            .path("/")
            .same_site(SameSite::Strict)
            .http_only(true)
            .secure(self.secure)
            .max_age(cookie::time::Duration::seconds(lifetime))
            .build()
            .to_string()
    }

    pub(super) fn get(&self, headers: &HeaderMap) -> Option<Arc<Session>> {
        let mut keys = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(Cookie::split_parse)
            .filter_map(Result::ok)
            .filter(|cookie| cookie.name() == self.name())
            .map(|cookie| digest(cookie.value()));
        let key = keys.next()?;
        if keys.next().is_some() {
            return None;
        }
        let mut entries = self.entries.lock();
        if entries
            .get(&key)
            .is_some_and(|entry| entry.expires <= Instant::now())
        {
            entries.remove(&key);
        }
        entries.get(&key).cloned()
    }

    pub(super) fn authorize(&self, headers: &HeaderMap) -> Result<Arc<Session>, Reject> {
        // The relay boundary already verified the value. Require its presence on every mutation.
        if !headers.contains_key(header::ORIGIN) {
            return Err(Reject::FORBIDDEN);
        }
        let session = self.get(headers).ok_or(INVALID)?;
        if single(headers, HeaderName::from_static("x-queryone-csrf")) != Some(&session.csrf) {
            return Err(INVALID);
        }
        Ok(session)
    }

    fn live(&self) -> MutexGuard<'_, Entries> {
        let mut entries = self.entries.lock();
        let now = Instant::now();
        entries.retain(|_, entry| entry.expires > now);
        entries
    }

    fn owned(&self, session: &Session) -> Result<MutexGuard<'_, Entries>, Reject> {
        let entries = self.live();
        if !entries
            .get(&session.key)
            .is_some_and(|entry| std::ptr::eq(entry.as_ref(), session))
        {
            return Err(INVALID);
        }
        Ok(entries)
    }

    pub(super) fn ensure_current(&self, session: &Session) -> Result<(), Reject> {
        self.owned(session).map(drop)
    }

    pub(super) fn issue(
        &self,
        previous: Option<&Session>,
        user: Option<Principal>,
        headers: &HeaderMap,
    ) -> Result<(Arc<Session>, String), Reject> {
        let mut entries = self.live();
        if let Some(previous) = previous {
            entries.remove(&previous.key).ok_or(INVALID)?;
        }
        if entries.len() >= 4096 {
            return Err(Reject::LIMITED);
        }
        let token = secret();
        let key = digest(&token);
        let session = Arc::new(Session {
            key,
            device_id: Uuid::new_v4().simple().to_string(),
            device_name: devices::label(headers),
            expires: Instant::now() + TTL,
            expires_at_ms: (SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                + TTL)
                .as_millis(),
            csrf: secret(),
            user,
            pending: tokio::sync::Mutex::new(None),
        });
        entries.insert(key, session.clone());
        Ok((session, self.cookie(&token)))
    }

    pub(super) fn logout(&self, session: &Session) -> Result<String, Reject> {
        self.owned(session)?.remove(&session.key);
        Ok(self.cookie(""))
    }

    // T3 Devices.listForUser projects only the authenticated owner's records.
    pub(super) fn devices(&self, session: &Session) -> Result<Vec<Device>, Reject> {
        let entries = self.owned(session)?;
        let Some(user) = &session.user else {
            return Ok(Vec::new());
        };
        let mut list: Vec<_> = entries
            .values()
            .filter(|entry| {
                entry
                    .user
                    .as_ref()
                    .is_some_and(|other| other.account == user.account)
            })
            .map(|entry| Device {
                id: entry.device_id.clone(),
                name: entry.device_name.clone(),
                current: entry.key == session.key,
                issued_at_ms: entry.expires_at_ms - TTL.as_millis(),
                expires_at_ms: entry.expires_at_ms,
            })
            .collect();
        drop(entries);
        list.sort_unstable_by(|a, b| {
            b.current
                .cmp(&a.current)
                .then_with(|| b.issued_at_ms.cmp(&a.issued_at_ms))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(list)
    }

    pub(super) fn logout_device(&self, actor: &Session, id: &str) -> Result<(), Reject> {
        let mut entries = self.owned(actor)?;
        let user = actor.user.as_ref().ok_or(Reject::UNAUTHORIZED)?;
        if id == actor.device_id {
            return Err(Reject(
                StatusCode::CONFLICT,
                "use browser logout for the current session",
            ));
        }
        // T3 Devices.unregister matches userId and deviceId in the same operation.
        // Never accept a cookie hash, a host ID or an account supplied by the client.
        let target = entries
            .values()
            .find(|entry| {
                entry.device_id == id
                    && entry
                        .user
                        .as_ref()
                        .is_some_and(|other| other.account == user.account)
            })
            .cloned()
            .ok_or(Reject(StatusCode::NOT_FOUND, "browser login not found"))?;
        // Neither login may be mid-mutation. Do not await a per-session lock while
        // holding the directory lock: an in-flight confirmation checks this same map.
        let _actor = actor.pending.try_lock().map_err(|_| BUSY)?;
        let _target = target.pending.try_lock().map_err(|_| BUSY)?;
        entries.remove(&target.key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn principal() -> Principal {
        Principal {
            account: [7; 32],
            email: "owner@example.org".into(),
        }
    }

    #[test]
    fn an_expired_login_is_removed_before_another_browser_can_manage_it() {
        let sessions = Sessions::new(false);
        let (first, _) = sessions
            .issue(None, Some(principal()), &HeaderMap::new())
            .unwrap();
        let (other, _) = sessions
            .issue(None, Some(principal()), &HeaderMap::new())
            .unwrap();
        let expired = other.key;
        drop(other);
        {
            let mut entries = sessions.entries.lock();
            Arc::get_mut(entries.get_mut(&expired).unwrap())
                .unwrap()
                .expires = Instant::now();
        }
        assert_eq!(sessions.devices(&first).unwrap().len(), 1);
        assert!(!sessions.entries.lock().contains_key(&expired));
    }

    #[test]
    fn an_in_flight_mutation_blocks_remote_logout_until_either_side_is_free() {
        let sessions = Sessions::new(false);
        let sign_in = || {
            sessions
                .issue(None, Some(principal()), &HeaderMap::new())
                .unwrap()
                .0
        };
        let actor = sign_in();
        let target = sign_in();
        for active in [&actor, &target] {
            let _mutation = active.pending.try_lock().unwrap();
            assert_eq!(
                sessions
                    .logout_device(&actor, &target.device_id)
                    .unwrap_err()
                    .0,
                StatusCode::CONFLICT
            );
            assert_eq!(sessions.devices(&actor).unwrap().len(), 2);
        }
        sessions.logout_device(&actor, &target.device_id).unwrap();
        assert_eq!(sessions.devices(&actor).unwrap().len(), 1);
        assert!(sessions.devices(&target).is_err());
        assert!(sessions.logout_device(&target, &actor.device_id).is_err());
        assert!(sessions
            .issue(Some(&target), Some(principal()), &HeaderMap::new())
            .is_err());
    }
}
