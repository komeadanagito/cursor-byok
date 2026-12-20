//! Serializes authorization changes with durable device updates and live session revocation.
mod grants;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    store::{RemoteDevice, RemoteHostRequest, Store, WebTunnelSettings},
    Result,
};

pub use grants::{Approval, Pairing};
use grants::{Grants, Issued, Ticket};

pub(super) struct Access {
    store: Store,
    state: Mutex<State>,
    stop: CancellationToken,
}

struct State {
    grants: Grants,
    devices: Vec<Device>,
    generation: CancellationToken,
}

struct Device {
    kept: RemoteDevice,
    session: Arc<CancellationToken>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PairedDevice {
    pub id: String,
    pub name: String,
    pub paired_at_ms: i64,
    pub online: bool,
}

impl From<RemoteDevice> for PairedDevice {
    fn from(device: RemoteDevice) -> Self {
        Self {
            id: device.id,
            name: device.name,
            paired_at_ms: device.paired_at_ms,
            online: false,
        }
    }
}

#[derive(Default)]
pub(super) struct Summary {
    pub pairing: Option<Pairing>,
    pub approvals: Vec<Approval>,
    pub devices: Vec<PairedDevice>,
}

pub(super) enum Claim {
    Waiting,
    Paired(String),
    Denied,
    Gone,
}

fn device_name(name: &str) -> String {
    name.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect()
}

fn install_id(device: Option<&str>) -> Option<String> {
    device
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map(str::to_owned)
}

impl Access {
    pub async fn open(store: Store, stop: CancellationToken) -> Result<Self> {
        let devices = store
            .remote_devices()
            .await?
            .into_iter()
            .map(|kept| Device {
                kept,
                session: Arc::new(stop.child_token()),
            })
            .collect();
        Ok(Self {
            state: Mutex::new(State {
                grants: Grants::default(),
                devices,
                generation: stop.child_token(),
            }),
            store,
            stop,
        })
    }

    pub async fn summary(&self) -> Summary {
        let mut state = self.state.lock().await;
        state.grants.prune();
        Summary {
            pairing: state.grants.pairing(),
            approvals: state
                .grants
                .requests
                .iter()
                .filter(|r| r.decision.is_none())
                .map(|r| r.approval.clone())
                .collect(),
            devices: state
                .devices
                .iter()
                .map(|device| PairedDevice {
                    // Each authenticated WebSocket holds one lease, including additional tabs.
                    online: Arc::strong_count(&device.session) > 1,
                    ..device.kept.clone().into()
                })
                .collect(),
        }
    }

    pub async fn new_pairing_code(&self) -> Issued {
        self.state.lock().await.grants.issue()
    }

    pub async fn revoke(&self, id: &str) -> bool {
        self.state.lock().await.grants.revoke(id)
    }

    pub async fn clear_pending(&self) {
        self.state.lock().await.grants = Grants::default();
    }

    pub(super) async fn generation(&self) -> CancellationToken {
        self.state.lock().await.generation.clone()
    }

    pub(super) async fn close(&self) {
        // Finish any in-flight durable pairing before another enable can reopen it.
        let mut state = self.state.lock().await;
        state.generation.cancel();
        self.stop.cancel();
        state.grants = Grants::default();
    }

    pub async fn bind(
        &self,
        settings: &WebTunnelSettings,
        approved: Option<&RemoteHostRequest>,
    ) -> Result<()> {
        let mut state = self.state.lock().await;
        if self.store.bind_web_tunnel(settings, approved).await? {
            // A new account must never inherit deferred work from the previous
            // one. Invalidate the generation before signalling individual devices.
            state.generation.cancel();
            state.generation = self.stop.child_token();
            for device in state.devices.drain(..) {
                device.session.cancel();
            }
        }
        state.grants = Grants::default();
        Ok(())
    }

    pub async fn request(&self, name: &str, device: Option<&str>) -> Option<Ticket> {
        let mut state = self.state.lock().await;
        if self.is_closed() {
            return None;
        }
        state.grants.request(device_name(name), install_id(device))
    }

    pub async fn decide(&self, id: &str, allow: bool) -> bool {
        self.state.lock().await.grants.decide(id, allow)
    }

    pub async fn claim(&self, claim: &str, cancel: bool) -> Result<Claim> {
        let mut state = self.state.lock().await;
        let Some(index) = state.grants.claimant(claim) else {
            return Ok(Claim::Gone);
        };
        if cancel || self.is_closed() {
            state.grants.requests.remove(index);
            return Ok(Claim::Gone);
        }
        let pending = &state.grants.requests[index];
        let reply = match pending.decision {
            None => return Ok(Claim::Waiting),
            Some(false) => Claim::Denied,
            Some(true) => {
                let name = pending.approval.name.clone();
                let device = pending.device.clone();
                Claim::Paired(
                    self.issue_device_token(&mut state.devices, name, device)
                        .await?,
                )
            }
        };
        let completed = state.grants.requests.remove(index);
        if matches!(reply, Claim::Paired(_)) {
            state.grants.forget(completed.device.as_deref());
        }
        Ok(reply)
    }

    pub async fn pair(
        &self,
        code: &str,
        name: &str,
        device: Option<&str>,
    ) -> Result<Option<String>> {
        let mut state = self.state.lock().await;
        state.grants.prune();
        if self.is_closed() || !state.grants.accepts(code) {
            return Ok(None);
        }
        let device = install_id(device);
        let token = self
            .issue_device_token(&mut state.devices, device_name(name), device.clone())
            .await?;
        state.grants.forget(device.as_deref());
        if let Some(current) = state.grants.pairing() {
            state.grants.revoke(&current.id);
        }
        Ok(Some(token))
    }

    async fn issue_device_token(
        &self,
        devices: &mut Vec<Device>,
        name: String,
        device_id: Option<String>,
    ) -> Result<String> {
        let token = secret();
        let known = device_id.as_ref().and_then(|id| {
            devices
                .iter()
                .position(|d| d.kept.device_id.as_ref() == Some(id))
        });
        let device = Device {
            kept: RemoteDevice {
                id: known
                    .map(|i| devices[i].kept.id.clone())
                    .unwrap_or_else(|| Uuid::new_v4().to_string()),
                name,
                paired_at_ms: chrono::Utc::now().timestamp_millis(),
                token_hash: hash(&token),
                device_id,
            },
            session: Arc::new(self.stop.child_token()),
        };
        // A failed write must not log out the previous phone or consume the grant.
        let mut next = kept(devices);
        if let Some(index) = known {
            next[index] = device.kept.clone();
        } else {
            next.push(device.kept.clone());
        }
        self.store.set_remote_devices(&next).await?;
        if let Some(index) = known {
            std::mem::replace(&mut devices[index], device)
                .session
                .cancel();
        } else {
            devices.push(device);
        }
        Ok(token)
    }

    pub async fn session(&self, token: &str) -> Option<Arc<CancellationToken>> {
        let token_hash = hash(token);
        let state = self.state.lock().await;
        state
            .devices
            .iter()
            .find(|d| d.kept.token_hash == token_hash && !d.session.is_cancelled())
            .map(|d| d.session.clone())
    }

    pub async fn remove(&self, id: &str) -> Result<bool> {
        let mut state = self.state.lock().await;
        let Some(index) = state.devices.iter().position(|d| d.kept.id == id) else {
            return Ok(false);
        };
        let mut next = kept(&state.devices);
        next.remove(index);
        self.store.set_remote_devices(&next).await?;
        let device = state.devices.remove(index);
        state.grants.forget(device.kept.device_id.as_deref());
        device.session.cancel();
        Ok(true)
    }

    pub fn is_closed(&self) -> bool {
        self.stop.is_cancelled()
    }

    #[cfg(test)]
    async fn expire_pairing(&self) {
        self.state.lock().await.grants.expire();
    }
}

fn kept(devices: &[Device]) -> Vec<RemoteDevice> {
    devices.iter().map(|device| device.kept.clone()).collect()
}

fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn hash(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}
