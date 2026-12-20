//! Supervises the outbound web tunnel and publishes only the current binding's ordered state.
mod activity;
mod enrollment;
mod http;
mod origin;
mod reachability;
mod retry;
#[cfg(test)]
mod tests;
mod transport;

use std::sync::{Arc, Weak};

use serde::Serialize;
use tokio::{sync::mpsc, time::Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{computer_name, web::Phones, Inner};
use crate::store::WebTunnelSettings;

pub use http::Environments;
pub(super) use http::{environments, login, login_2fa, logout, Login};
pub(super) use origin::validate_server_url;
use reachability::Probe;
pub use reachability::{Cause, Reachability};

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Unbound,
    Disabled,
    Connecting,
    Connected,
    Retrying,
    Rejected,
    Failed,
}

#[derive(Clone)]
pub(super) struct Snapshot {
    pub phase: Phase,
    pub attempt: u32,
    pub retry_at_ms: Option<i64>,
    pub url: Option<String>,
    pub error: Option<&'static str>,
    pub reachability: Reachability,
    pub checks: Option<mpsc::Sender<Probe>>,
}

impl Snapshot {
    pub fn inactive(bound: bool) -> Self {
        let (phase, cause) = if bound {
            (Phase::Disabled, Cause::ConnectorNotRunning)
        } else {
            (Phase::Unbound, Cause::NotLinked)
        };
        Self {
            phase,
            attempt: 0,
            retry_at_ms: None,
            url: None,
            error: None,
            reachability: Reachability::offline(cause),
            checks: None,
        }
    }

    fn connecting(attempt: u32) -> Self {
        Self {
            phase: Phase::Connecting,
            attempt,
            reachability: Reachability::checking(),
            ..Self::inactive(true)
        }
    }
}

pub(super) struct Tunnel {
    pub status: Snapshot,
    stop: CancellationToken,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Tunnel {
    pub fn start(
        inner: &Arc<Inner>,
        cfg: WebTunnelSettings,
        phones: Phones,
        parent: &CancellationToken,
    ) -> Option<Self> {
        if !cfg.is_bound() {
            return None;
        }
        let stop = parent.child_token();
        let tunnel = Self {
            status: Snapshot::connecting(1),
            stop: stop.clone(),
        };
        let supervisor = Supervisor {
            inner: Arc::downgrade(inner),
            stop,
        };
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = supervisor.stop.cancelled() => {}
                _ = supervisor.run(cfg, phones) => {}
            }
        });
        Some(tunnel)
    }
}

struct Supervisor {
    inner: Weak<Inner>,
    stop: CancellationToken,
}

impl Supervisor {
    async fn publish(&self, status: Snapshot) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let mut state = inner.state.lock().await;
        // Rebinding drops the old tunnel under this same lock. A late callback, even a
        // successful probe, must never publish into its replacement or invalidate its QR.
        if self.stop.is_cancelled() {
            return;
        }
        let Some(active) = &mut state.active else {
            return;
        };
        let Some(tunnel) = &mut active.tunnel else {
            return;
        };
        if tunnel.status.phase == Phase::Connected && status.phase != Phase::Connected {
            active.access.clear_pending().await;
        }
        tunnel.status = status;
    }

    async fn unlink(&self, cfg: &WebTunnelSettings) -> crate::Result<()> {
        let Some(inner) = self.inner.upgrade() else {
            return Ok(());
        };
        let mut state = inner.state.lock().await;
        if self.stop.is_cancelled() || inner.store.web_tunnel_settings().await? != *cfg {
            return Ok(());
        }
        // The relay revoked this binding only. A new sign-in may be in flight.
        inner.clear_binding(&mut state, cfg).await
    }

    async fn run(&self, cfg: WebTunnelSettings, phones: Phones) {
        let name = computer_name();
        let mut attempt: u32 = 1;
        loop {
            let (failure, uptime) = match transport::connect(&cfg, &name).await {
                Err(error) => (error, None),
                Ok((socket, url, activity)) => {
                    let start = Instant::now();
                    let (sender, checks) = mpsc::channel(8);
                    let status = Snapshot {
                        phase: Phase::Connected,
                        url: Some(url.clone()),
                        checks: Some(sender),
                        ..Snapshot::connecting(attempt)
                    };
                    self.publish(status.clone()).await;
                    let result = tokio::select! {
                        result = transport::serve(socket, phones.clone(), cfg.machine_id.clone(), activity) => result,
                        _ = reachability::monitor(status, checks, &url, &cfg.machine_id, self) => return,
                    };
                    let Err(error) = result else { return };
                    (error, Some(start.elapsed()))
                }
            };
            let failure = if failure.revoke_binding {
                if self.unlink(&cfg).await.is_ok() {
                    return;
                }
                retry::Failure::failed(
                    "cannot clear the revoked web tunnel binding from local storage",
                )
            } else {
                failure
            };
            let next = retry::next_attempt(attempt, uptime);
            let wait = if failure.phase == Phase::Retrying {
                let random = Uuid::new_v4().as_u128() as u32 as f64 / u32::MAX as f64;
                Some(retry::delay(
                    if next == 1 { 1 } else { attempt },
                    random,
                    failure.retry_after,
                ))
            } else {
                None
            };
            let now = chrono::Utc::now().timestamp_millis();
            self.publish(Snapshot {
                phase: failure.phase,
                retry_at_ms: wait.map(|duration| now + duration.as_millis() as i64),
                error: Some(failure.message),
                reachability: Reachability::offline(failure.cause),
                ..Snapshot::connecting(attempt)
            })
            .await;
            let Some(delay) = wait else { return };
            tokio::time::sleep(delay).await;
            attempt = next;
            self.publish(Snapshot::connecting(attempt)).await;
        }
    }
}
