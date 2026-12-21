//! Persists authenticated browser and mobile sessions in SQLite without a 15-minute expiry.
use std::{
    collections::HashMap,
    path::Path,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::http::{header, HeaderMap, HeaderName, StatusCode};
use cookie::{Cookie, SameSite};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use sqlx::SqlitePool;
use tokio::sync::{Mutex, MutexGuard};
use uuid::Uuid;

use super::{
    devices::{self, ClientKind, ClientPlatform, Device},
    Pending, BUSY,
};
use crate::{
    bearer,
    environments::{digest, secret, Hash},
    identity::Principal,
    single, Reject, SetupError,
};

// Pre-login anonymous CSRF sessions stay in memory only and expire when idle.
const ANON_TTL: Duration = Duration::from_secs(30 * 60);
// Authenticated browser cookies stay valid for 1 year until explicitly signed out.
const COOKIE_MAX_AGE_SECS: i64 = 365 * 24 * 60 * 60;
const INVALID: Reject = Reject(
    StatusCode::FORBIDDEN,
    "missing, expired or invalid browser session",
);

pub(crate) struct Session {
    pub key: Hash,
    pub device_id: String,
    pub device_name: String,
    pub kind: ClientKind,
    pub platform: ClientPlatform,
    pub issued_at_ms: i64,
    anon_expires: Option<Instant>,
    pub csrf: String,
    pub user: Option<Principal>,
    pub pending: tokio::sync::Mutex<Option<Pending>>,
}

type Entries = HashMap<Hash, Arc<Session>>;

pub(crate) struct Sessions {
    secure: bool,
    pool: SqlitePool,
    seal_key: LessSafeKey,
    entries: Mutex<Entries>,
}

fn load_or_create_seal_key(directory: &Path) -> Result<LessSafeKey, SetupError> {
    let path = directory.join("relay.key");
    let raw = if path.exists() {
        std::fs::read(&path)?
    } else {
        let key: [u8; 32] = rand::random();
        std::fs::write(&path, key)?;
        key.to_vec()
    };
    let unbound = UnboundKey::new(&AES_256_GCM, &raw)
        .map_err(|_| "invalid relay.key length (expected 32 bytes)")?;
    Ok(LessSafeKey::new(unbound))
}

fn seal_email(key: &LessSafeKey, email: &str) -> Result<Vec<u8>, Reject> {
    let nonce_bytes: [u8; 12] = rand::random();
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let mut in_out = email.as_bytes().to_vec();
    key.seal_in_place_append_tag(nonce, Aad::empty(), &mut in_out)
        .map_err(|_| Reject(StatusCode::INTERNAL_SERVER_ERROR, "session seal failed"))?;
    let mut out = Vec::with_capacity(12 + in_out.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&in_out);
    Ok(out)
}

fn open_email(key: &LessSafeKey, sealed: &[u8]) -> Option<String> {
    if sealed.len() <= 28 {
        return None;
    }
    let nonce = Nonce::try_assume_unique_for_key(&sealed[..12]).ok()?;
    let mut buf = sealed[12..].to_vec();
    let plain = key.open_in_place(nonce, Aad::empty(), &mut buf).ok()?;
    String::from_utf8(plain.to_vec()).ok()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

type PersistedSessionRow = (
    String,
    Vec<u8>,
    Vec<u8>,
    Vec<u8>,
    Option<String>,
    String,
    String,
    String,
    i64,
);

impl Sessions {
    pub(crate) async fn open(
        directory: &Path,
        pool: SqlitePool,
        secure: bool,
    ) -> Result<Self, SetupError> {
        let seal_key = load_or_create_seal_key(directory)?;
        let rows: Vec<PersistedSessionRow> = sqlx::query_as(
            "SELECT id, account_hash, email, token_hash, csrf_token, kind, platform, device_name, issued_at_ms
             FROM account_sessions",
        )
        .fetch_all(&pool)
        .await?;

        let mut entries = HashMap::with_capacity(rows.len());
        for (
            id,
            account_bytes,
            email_sealed,
            token_bytes,
            csrf,
            kind_raw,
            platform_raw,
            name,
            issued_at_ms,
        ) in rows
        {
            let Ok(account) = <[u8; 32]>::try_from(account_bytes.as_slice()) else {
                continue;
            };
            let Some(email) = open_email(&seal_key, &email_sealed) else {
                continue;
            };
            let Ok(key) = <[u8; 32]>::try_from(token_bytes.as_slice()) else {
                continue;
            };
            let Some(kind) = ClientKind::parse(&kind_raw) else {
                continue;
            };
            let Some(platform) = ClientPlatform::parse(&platform_raw) else {
                continue;
            };
            entries.insert(
                key,
                Arc::new(Session {
                    key,
                    device_id: id,
                    device_name: name,
                    kind,
                    platform,
                    issued_at_ms,
                    anon_expires: None,
                    csrf: csrf.unwrap_or_default(),
                    user: Some(Principal { account, email }),
                    pending: tokio::sync::Mutex::new(None),
                }),
            );
        }
        Ok(Self {
            secure,
            pool,
            seal_key,
            entries: Mutex::new(entries),
        })
    }

    fn name(&self) -> &'static str {
        if self.secure {
            "__Host-queryone-cloud"
        } else {
            "queryone-cloud-local"
        }
    }

    fn cookie(&self, token: &str, authenticated: bool) -> String {
        let lifetime = if token.is_empty() {
            0
        } else if authenticated {
            COOKIE_MAX_AGE_SECS
        } else {
            ANON_TTL.as_secs() as i64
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

    pub(crate) async fn get(&self, headers: &HeaderMap) -> Option<Arc<Session>> {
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
        let mut entries = self.entries.lock().await;
        if entries
            .get(&key)
            .is_some_and(|entry| entry.anon_expires.is_some_and(|exp| exp <= Instant::now()))
        {
            entries.remove(&key);
        }
        entries
            .get(&key)
            .filter(|entry| entry.kind == ClientKind::Browser)
            .cloned()
    }

    pub(crate) async fn authorize(&self, headers: &HeaderMap) -> Result<Arc<Session>, Reject> {
        // The relay boundary already verified the value. Require its presence on every browser mutation.
        if !headers.contains_key(header::ORIGIN) {
            return Err(Reject::FORBIDDEN);
        }
        let session = self.get(headers).await.ok_or(INVALID)?;
        if session.csrf.is_empty()
            || single(headers, HeaderName::from_static("x-queryone-csrf")) != Some(&session.csrf)
        {
            return Err(INVALID);
        }
        Ok(session)
    }

    /// Authenticates a mobile app request strictly by persistent Bearer token (never Cookie).
    pub(crate) async fn authorize_mobile(
        &self,
        headers: &HeaderMap,
    ) -> Result<Arc<Session>, Reject> {
        let key = digest(bearer(headers)?);
        let entries = self.entries.lock().await;
        let session = entries
            .get(&key)
            .filter(|entry| entry.kind == ClientKind::Mobile && entry.user.is_some())
            .cloned()
            .ok_or(Reject::UNAUTHORIZED)?;
        Ok(session)
    }

    async fn live(&self) -> MutexGuard<'_, Entries> {
        let mut entries = self.entries.lock().await;
        let now = Instant::now();
        entries.retain(|_, entry| entry.anon_expires.is_none_or(|exp| exp > now));
        entries
    }

    async fn owned(&self, session: &Session) -> Result<MutexGuard<'_, Entries>, Reject> {
        let entries = self.live().await;
        if !entries
            .get(&session.key)
            .is_some_and(|entry| std::ptr::eq(entry.as_ref(), session))
        {
            return Err(if session.kind == ClientKind::Mobile {
                Reject::UNAUTHORIZED
            } else {
                INVALID
            });
        }
        Ok(entries)
    }

    pub(crate) async fn ensure_current(&self, session: &Session) -> Result<(), Reject> {
        self.owned(session).await.map(drop)
    }

    pub(crate) async fn issue_browser(
        &self,
        previous: Option<&Session>,
        user: Option<Principal>,
        headers: &HeaderMap,
    ) -> Result<(Arc<Session>, String), Reject> {
        let mut entries = self.live().await;
        if let Some(previous) = previous {
            if !entries
                .get(&previous.key)
                .is_some_and(|entry| std::ptr::eq(entry.as_ref(), previous))
            {
                return Err(INVALID);
            }
        }
        if entries.len() >= 4096 {
            return Err(Reject::LIMITED);
        }
        let token = secret();
        let key = digest(&token);
        let device_id = Uuid::new_v4().simple().to_string();
        let device_name = devices::label(headers);
        let issued_at_ms = now_ms();
        let csrf = secret();
        let authenticated = user.is_some();

        if let Some(principal) = &user {
            let sealed_email = seal_email(&self.seal_key, &principal.email)?;
            let mut tx = self.pool.begin().await?;
            if let Some(prev) = previous.filter(|p| p.user.is_some()) {
                sqlx::query("DELETE FROM account_sessions WHERE token_hash = ?")
                    .bind(prev.key.as_slice())
                    .execute(&mut *tx)
                    .await?;
            }
            sqlx::query(
                "INSERT INTO account_sessions(id, account_hash, email, token_hash, csrf_token, kind, platform, device_name, issued_at_ms, last_seen_at_ms)
                 VALUES(?, ?, ?, ?, ?, 'browser', 'web', ?, ?, ?)",
            )
            .bind(&device_id)
            .bind(principal.account.as_slice())
            .bind(&sealed_email)
            .bind(key.as_slice())
            .bind(&csrf)
            .bind(&device_name)
            .bind(issued_at_ms)
            .bind(issued_at_ms)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }

        if let Some(previous) = previous {
            entries.remove(&previous.key);
        }

        let session = Arc::new(Session {
            key,
            device_id,
            device_name,
            kind: ClientKind::Browser,
            platform: ClientPlatform::Web,
            issued_at_ms,
            anon_expires: (!authenticated).then(|| Instant::now() + ANON_TTL),
            csrf,
            user,
            pending: tokio::sync::Mutex::new(None),
        });
        entries.insert(key, session.clone());
        Ok((session, self.cookie(&token, authenticated)))
    }

    pub(crate) async fn issue_mobile(
        &self,
        user: Principal,
        platform: ClientPlatform,
        device_name: String,
    ) -> Result<(Arc<Session>, String), Reject> {
        let mut entries = self.live().await;
        if entries.len() >= 4096 {
            return Err(Reject::LIMITED);
        }
        let token = secret();
        let key = digest(&token);
        let device_id = Uuid::new_v4().simple().to_string();
        let issued_at_ms = now_ms();

        let sealed_email = seal_email(&self.seal_key, &user.email)?;
        sqlx::query(
            "INSERT INTO account_sessions(id, account_hash, email, token_hash, csrf_token, kind, platform, device_name, issued_at_ms, last_seen_at_ms)
             VALUES(?, ?, ?, ?, NULL, 'mobile', ?, ?, ?, ?)",
        )
        .bind(&device_id)
        .bind(user.account.as_slice())
        .bind(&sealed_email)
        .bind(key.as_slice())
        .bind(platform.as_str())
        .bind(&device_name)
        .bind(issued_at_ms)
        .bind(issued_at_ms)
        .execute(&self.pool)
        .await?;

        let session = Arc::new(Session {
            key,
            device_id,
            device_name,
            kind: ClientKind::Mobile,
            platform,
            issued_at_ms,
            anon_expires: None,
            csrf: String::new(),
            user: Some(user),
            pending: tokio::sync::Mutex::new(None),
        });
        entries.insert(key, session.clone());
        Ok((session, token))
    }

    pub(crate) async fn logout(&self, session: &Session) -> Result<String, Reject> {
        let mut entries = self.owned(session).await?;
        if session.user.is_some() {
            sqlx::query("DELETE FROM account_sessions WHERE token_hash = ?")
                .bind(session.key.as_slice())
                .execute(&self.pool)
                .await?;
        }
        entries.remove(&session.key);
        Ok(self.cookie("", false))
    }

    // T3 Devices.listForUser projects only the authenticated owner's records.
    pub(crate) async fn devices(&self, session: &Session) -> Result<Vec<Device>, Reject> {
        let entries = self.owned(session).await?;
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
                kind: entry.kind.as_str(),
                platform: entry.platform.as_str(),
                current: entry.key == session.key,
                issued_at_ms: entry.issued_at_ms,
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

    pub(crate) async fn logout_device(&self, actor: &Session, id: &str) -> Result<(), Reject> {
        let mut entries = self.owned(actor).await?;
        let user = actor.user.as_ref().ok_or(Reject::UNAUTHORIZED)?;
        if id == actor.device_id {
            return Err(Reject(
                StatusCode::CONFLICT,
                "use logout for the current session",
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
            .ok_or(Reject(StatusCode::NOT_FOUND, "session not found"))?;
        // Neither login may be mid-mutation.
        let _actor = actor.pending.try_lock().map_err(|_| BUSY)?;
        let _target = target.pending.try_lock().map_err(|_| BUSY)?;
        sqlx::query("DELETE FROM account_sessions WHERE id = ? AND account_hash = ?")
            .bind(&target.device_id)
            .bind(user.account.as_slice())
            .execute(&self.pool)
            .await?;
        entries.remove(&target.key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environments::Directory;
    use tempfile::tempdir;

    fn principal() -> Principal {
        Principal {
            account: [7; 32],
            email: "owner@example.org".into(),
        }
    }

    #[tokio::test]
    async fn authenticated_sessions_persist_across_restarts_without_a_15_minute_expiry() {
        let dir = tempdir().unwrap();
        let (_, pool) = Directory::open(dir.path()).await.unwrap();
        let sessions = Sessions::open(dir.path(), pool.clone(), false)
            .await
            .unwrap();
        let (browser, _) = sessions
            .issue_browser(None, Some(principal()), &HeaderMap::new())
            .await
            .unwrap();
        let (mobile, mobile_token) = sessions
            .issue_mobile(principal(), ClientPlatform::Android, "Pixel 9".into())
            .await
            .unwrap();
        assert_eq!(sessions.devices(&browser).await.unwrap().len(), 2);
        drop(sessions);

        let restored = Sessions::open(dir.path(), pool, false).await.unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {mobile_token}").parse().unwrap(),
        );
        let found = restored.authorize_mobile(&headers).await.unwrap();
        assert_eq!(found.device_id, mobile.device_id);
        let listed = restored.devices(&found).await.unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].kind, "mobile");
        assert_eq!(listed[0].platform, "android");
    }

    #[tokio::test]
    async fn an_in_flight_mutation_blocks_remote_logout_until_either_side_is_free() {
        let dir = tempdir().unwrap();
        let (_, pool) = Directory::open(dir.path()).await.unwrap();
        let sessions = Sessions::open(dir.path(), pool, false).await.unwrap();
        let actor = sessions
            .issue_browser(None, Some(principal()), &HeaderMap::new())
            .await
            .unwrap()
            .0;
        let target = sessions
            .issue_browser(None, Some(principal()), &HeaderMap::new())
            .await
            .unwrap()
            .0;
        for active in [&actor, &target] {
            let _mutation = active.pending.try_lock().unwrap();
            assert_eq!(
                sessions
                    .logout_device(&actor, &target.device_id)
                    .await
                    .unwrap_err()
                    .0,
                StatusCode::CONFLICT
            );
            assert_eq!(sessions.devices(&actor).await.unwrap().len(), 2);
        }
        sessions
            .logout_device(&actor, &target.device_id)
            .await
            .unwrap();
        assert_eq!(sessions.devices(&actor).await.unwrap().len(), 1);
        assert!(sessions.devices(&target).await.is_err());
        assert!(sessions
            .logout_device(&target, &actor.device_id)
            .await
            .is_err());
        assert!(sessions
            .issue_browser(Some(&target), Some(principal()), &HeaderMap::new())
            .await
            .is_err());
    }
}
