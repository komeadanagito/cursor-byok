//! Activates a signed host request only while it remains the current unexpired application.
pub(super) mod proof;
mod relay;

use std::{sync::Arc, time::Duration};

use chrono::Utc;
use tokio::time::Instant;

use crate::{
    remote::{effective_server_url, Inner, RemoteControl, State},
    store::{HostRequestStatus, RemoteHostRequest},
    Error, Result,
};
use proof::{Action, Signer};

const FAST_POLL: Duration = Duration::from_secs(10);
const SLOW_POLL: Duration = Duration::from_secs(60);
const FAST_WINDOW: Duration = Duration::from_secs(30 * 60);

impl HostRequestStatus {
    fn active(self) -> bool {
        matches!(self, Self::Pending | Self::Approved)
    }
}

fn mask_address(address: &str) -> Result<String> {
    let invalid =
        || Error::Config("web tunnel host request requires a valid recipient email".into());
    let (local, domain) = address.split_once('@').ok_or_else(invalid)?;
    let initial = local.chars().next().ok_or_else(invalid)?;
    if domain.is_empty()
        || domain.contains('@')
        || address.len() > 320
        || address.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid());
    }
    Ok(format!("{initial}***@{domain}"))
}

impl RemoteControl {
    pub(crate) async fn host_request(&self) -> Result<Option<RemoteHostRequest>> {
        let _state = self.inner.state.lock().await;
        self.inner.read_request().await
    }

    pub(crate) async fn create_host_request(
        &self,
        server_url: String,
        email: String,
    ) -> Result<RemoteHostRequest> {
        let server_url = effective_server_url(&server_url)?;
        let address = email.trim().to_lowercase();
        let email = mask_address(&address)?;
        // A relay may return the same id on a duplicate create. Serialize submissions
        // without holding the remote-control state lock across the HTTP request.
        let _submit = self.inner.host_submission.lock().await;
        let (generation, signer) = {
            let state = self.inner.state.lock().await;
            if self.inner.store.web_tunnel_settings().await?.is_bound() {
                return Err(Error::Config(
                    "sign out before requesting a different web tunnel binding".into(),
                ));
            }
            (
                state.binding_generation,
                Signer::new(&self.inner.identity().await?)?,
            )
        };
        let view = relay::request(&server_url, &signer, Action::Create(&address)).await?;
        let request = RemoteHostRequest {
            code: signer.code(&view.request_id),
            request_id: view.request_id,
            server_url,
            email,
            expires_at_ms: view.expires_at_ms,
            status: view.status,
        };
        let mut state = self.inner.state.lock().await;
        if state.binding_generation != generation {
            drop(state);
            if request.status.active() {
                relay::cancel(&request, &signer).await;
            }
            return Err(Error::Config(
                "web tunnel host request superseded by a newer account action".into(),
            ));
        }
        let previous = self.inner.read_request().await?;
        if let Some(open) = previous.as_ref().filter(|old| {
            old.status.active()
                && old.request_id == request.request_id
                && old.server_url == request.server_url
        }) {
            return Ok(open.clone());
        }
        if let Err(error) = self.inner.store.set_host_request(&request).await {
            drop(state);
            relay::cancel(&request, &signer).await;
            return Err(error);
        }
        state.challenge = None;
        state.binding_generation += 1;
        self.inner.start_enrollment(&mut state, &request);
        drop(state);
        if let Some(old) = previous.filter(|old| old.status.active()) {
            relay::cancel(&old, &signer).await;
        }
        Ok(request)
    }

    pub(crate) async fn cancel_host_request(&self, id: &str) -> Result<Option<RemoteHostRequest>> {
        let mut state = self.inner.state.lock().await;
        let Some(request) = self.inner.read_request().await? else {
            return Ok(None);
        };
        if request.request_id != id {
            return Err(Error::Config(
                "host request no longer matches the displayed approval".into(),
            ));
        }
        if !request.status.active() {
            return Ok(Some(request));
        }
        let cancelled = self.inner.cancel_local(&mut state, request).await?;
        drop(state);
        self.inner.withdraw(&cancelled).await;
        Ok(Some(cancelled))
    }
}

impl Inner {
    async fn read_request(&self) -> Result<Option<RemoteHostRequest>> {
        let Some(mut request) = self.store.host_request().await? else {
            return Ok(None);
        };
        if request.status.active() && request.expires_at_ms <= Utc::now().timestamp_millis() {
            request.status = HostRequestStatus::Expired;
            self.store.set_host_request(&request).await?;
        }
        Ok(Some(request))
    }

    async fn cancel_local(
        &self,
        state: &mut State,
        mut request: RemoteHostRequest,
    ) -> Result<RemoteHostRequest> {
        request.status = HostRequestStatus::Cancelled;
        self.store.set_host_request(&request).await?;
        state.binding_generation += 1;
        Ok(request)
    }

    pub(in crate::remote) async fn supersede_request(
        &self,
        state: &mut State,
    ) -> Result<Option<RemoteHostRequest>> {
        match self.read_request().await? {
            Some(request) if request.status.active() => {
                self.cancel_local(state, request).await.map(Some)
            }
            _ => Ok(None),
        }
    }

    pub(in crate::remote) async fn withdraw(&self, request: &RemoteHostRequest) {
        let Ok(Some(identity)) = self.store.remote_identity().await else {
            return;
        };
        if let Ok(signer) = Signer::new(&identity) {
            relay::cancel(request, &signer).await;
        }
    }

    pub(in crate::remote) async fn resume_enrollment(self: &Arc<Self>) -> Result<()> {
        let mut state = self.state.lock().await;
        if let Some(request) = self.read_request().await? {
            if request.status.active() && !self.store.web_tunnel_settings().await?.is_bound() {
                self.start_enrollment(&mut state, &request);
            }
        }
        Ok(())
    }

    fn start_enrollment(self: &Arc<Self>, state: &mut State, request: &RemoteHostRequest) {
        let generation = state.binding_generation;
        if !request.status.active() || state.polling_generation == Some(generation) {
            return;
        }
        state.polling_generation = Some(generation);
        let inner = Arc::downgrade(self);
        let request_id = request.request_id.clone();
        tokio::spawn(async move {
            let started = Instant::now();
            loop {
                let Some(host) = inner.upgrade() else { return };
                match host.poll_request(generation, &request_id).await {
                    Ok(false) => return,
                    Ok(true) => {}
                    Err(_) => tracing::debug!("web tunnel host approval unavailable, retrying"),
                }
                drop(host);
                // HostEnrollment.runHostEnrollment backs off while an approver is away.
                let delay = if started.elapsed() < FAST_WINDOW {
                    FAST_POLL
                } else {
                    SLOW_POLL
                };
                tokio::time::sleep(delay).await;
            }
        });
    }

    async fn poll_request(self: &Arc<Self>, generation: u64, id: &str) -> Result<bool> {
        let (mut request, signer) = {
            let state = self.state.lock().await;
            if state.binding_generation != generation {
                return Ok(false);
            }
            let Some(mut request) = self
                .read_request()
                .await?
                .filter(|r| r.status.active() && r.request_id == id)
            else {
                return Ok(false);
            };
            let signer = self
                .store
                .remote_identity()
                .await?
                .as_ref()
                .map(Signer::new)
                .transpose()?;
            let Some(signer) = signer.filter(|key| key.code(id) == request.code) else {
                request.status = HostRequestStatus::Failed;
                self.store.set_host_request(&request).await?;
                return Ok(false);
            };
            (request, signer)
        };
        let view = relay::request(&request.server_url, &signer, Action::Poll(id)).await?;
        {
            let state = self.state.lock().await;
            if state.binding_generation != generation
                || self.read_request().await?.as_ref() != Some(&request)
            {
                return Ok(false);
            }
            let expires = view.expires_at_ms.min(request.expires_at_ms);
            if view.status != request.status || expires != request.expires_at_ms {
                request.status = view.status;
                request.expires_at_ms = expires;
                self.store.set_host_request(&request).await?;
            }
        }
        if !request.status.active() {
            return Ok(false);
        }
        if request.status != HostRequestStatus::Approved {
            return Ok(true);
        }
        let Some(challenge) = view.challenge else {
            return Ok(true);
        };
        let binding = relay::link(&request, &signer, &challenge).await?;
        // The same generation check guards password sign-in. SQLite then consumes this
        // exact request in the transaction installing the bearer and invalidating old devices.
        self.save_and_start_web_tunnel(
            generation,
            request.server_url.clone(),
            binding,
            Some(&request),
        )
        .await?;
        Ok(false)
    }
}
