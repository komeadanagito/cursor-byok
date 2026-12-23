//! Shares one Agent workspace between the local desktop and independently authorized phones.
mod access;
mod activity;
mod agents;
mod checkpoint;
mod desktop;
mod git;
mod handoff;
mod images;
mod kept;
mod lan;
mod markdown;
mod models;
pub(crate) mod presence;
mod project_files;
mod relay;
mod sessions;
mod ssh;
mod transcript;
mod tunnel;
mod web;
mod wire;
mod worktree;

use std::sync::Arc;

use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    cursor::{conversation::UpstreamRetries, transport::MessageModes},
    local_app::account,
    plugin::PluginRegistry,
    store::{RemoteHostRequest, RemoteIdentity, Store, WebTunnelSettings, PUBLIC_WEB_TUNNEL_URL},
    Error, Result,
};

use access::Access;
pub use access::{Approval, PairedDevice, Pairing};
pub use agents::AgentAvailability;
use models::Models;
use relay::Relay;
use sessions::Sessions;
use ssh::SshChats;
pub use tunnel::{Environments, Phase as WebTunnelPhase, Reachability};

#[derive(Clone)]
pub struct RemoteControl {
    inner: Arc<Inner>,
}

struct Inner {
    relay: Relay,
    sessions: Sessions,
    agents: agents::AgentHub,
    models: Models,
    store: Store,
    state: Mutex<State>,
    host_submission: Mutex<()>,
}

#[derive(Default)]
struct State {
    workspace: Option<web::Workspace>,
    closed: bool,
    active: Option<Active>,
    // Network requests release this lock. Only the most recent account operation may commit.
    binding_generation: u64,
    polling_generation: Option<u64>,
    challenge: Option<Challenge>,
}

struct Challenge {
    handle: String,
    server_url: String,
    credential: Arc<Mutex<String>>,
    expires: std::time::Instant,
}

pub enum DeviceLoginResult {
    Bound,
    Requires2fa {
        temp_token: String,
        user_email_masked: String,
    },
}

struct Active {
    lan_url: Option<String>,
    phones: web::Phones,
    access: Arc<Access>,
    stop: CancellationToken,
    tunnel: Option<tunnel::Tunnel>,
}

impl Active {
    fn web_url(&self) -> Option<&str> {
        self.tunnel.as_ref()?.status.url.as_deref()
    }
}

impl State {
    async fn stop_phones(&mut self) {
        if let Some(active) = &self.active {
            active.access.close().await;
            active.phones.discard_expired();
            self.active = None;
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct WebTunnelStatus {
    pub server_url: String,
    pub email: String,
    pub machine_id: String,
    pub bound: bool,
    pub connected: bool,
    pub url: Option<String>,
    pub phase: WebTunnelPhase,
    pub attempt: u32,
    pub retry_at_ms: Option<i64>,
    pub reachability: Reachability,
    pub public_url: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct RemoteStatus {
    pub lan_url: Option<String>,
    pub enabled: bool,
    pub web_tunnel: WebTunnelStatus,
    /// Cursor's Agents Window is connected.
    pub cursor: bool,
    /// Availability of local CLI agents (Claude Code, Codex, Antigravity).
    pub agents: Vec<AgentAvailability>,
    pub devices: Vec<PairedDevice>,
    pub approvals: Vec<Approval>,
    pub pairing: Option<Pairing>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PairingLink {
    #[serde(flatten)]
    pub grant: Pairing,
    pub web: Qr,
}

#[derive(Clone, Debug, Serialize)]
pub struct Qr {
    pub link: String,
    pub svg: String,
}

impl Qr {
    fn new(link: String) -> Result<Self> {
        let svg = qrcode::QrCode::with_error_correction_level(&link, qrcode::EcLevel::M)
            .map_err(|error| Error::Config(format!("pairing link as a QR code: {error}")))?
            .render::<qrcode::render::svg::Color>()
            .min_dimensions(320, 320)
            .quiet_zone(true)
            .dark_color(qrcode::render::svg::Color("#000000"))
            .light_color(qrcode::render::svg::Color("#ffffff"))
            .build();
        Ok(Self { link, svg })
    }
}

impl RemoteControl {
    pub fn new(
        store: Store,
        plugins: PluginRegistry,
        modes: MessageModes,
        retries: UpstreamRetries,
    ) -> Self {
        let ssh = SshChats::new(store.clone(), account::state_db_path().ok());
        let relay = Relay::default();
        let sessions = Sessions::new(relay.clone(), modes, ssh, retries);
        Self::build(store, Some(plugins), relay, sessions)
    }

    fn build(
        store: Store,
        plugins: Option<PluginRegistry>,
        relay: Relay,
        sessions: Sessions,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                sessions,
                agents: agents::AgentHub::with_store(store.clone()),
                relay,
                models: Models::new(store.clone(), plugins),
                store,
                state: Mutex::default(),
                host_submission: Mutex::default(),
            }),
        }
    }

    /// What Cursor calls instead of its own remote control service, whether or
    /// not phones are let in: Cursor told even once that this computer is not
    /// registered stays away for half an hour, or until a window is reopened.
    pub fn presence_router(&self) -> axum::Router {
        presence::router(self.inner.relay.clone())
    }

    pub async fn status(&self) -> Result<RemoteStatus> {
        let state = self.inner.state.lock().await;
        let web_cfg = self.inner.store.web_tunnel_settings().await?;
        let cursor = self.inner.relay.connected().borrow().is_some();
        let agents = self.inner.agents.availability().await;
        let tunnel = state
            .active
            .as_ref()
            .and_then(|active| active.tunnel.as_ref())
            .map(|tunnel| tunnel.status.clone())
            .unwrap_or_else(|| tunnel::Snapshot::inactive(web_cfg.is_bound()));
        let access = match &state.active {
            Some(active) => active.access.summary().await,
            None => access::Summary {
                devices: self
                    .inner
                    .store
                    .remote_devices()
                    .await?
                    .into_iter()
                    .map(Into::into)
                    .collect(),
                ..Default::default()
            },
        };
        Ok(RemoteStatus {
            lan_url: state.active.as_ref().and_then(|a| a.lan_url.clone()),
            enabled: state.active.is_some(),
            web_tunnel: WebTunnelStatus {
                bound: web_cfg.is_bound(),
                connected: tunnel.url.is_some(),
                phase: tunnel.phase,
                attempt: tunnel.attempt,
                retry_at_ms: tunnel.retry_at_ms,
                reachability: tunnel.reachability,
                server_url: effective_server_url(&web_cfg.server_url).unwrap_or_default(),
                email: web_cfg.email,
                machine_id: web_cfg.machine_id,
                url: tunnel.url,
                public_url: PUBLIC_WEB_TUNNEL_URL,
            },
            cursor,
            agents,
            devices: access.devices,
            pairing: access.pairing,
            approvals: access.approvals,
            error: tunnel.error.map(str::to_owned),
        })
    }

    /// Logs into the web tunnel relay with QueryOne credentials and binds this computer.
    pub async fn web_tunnel_login(
        &self,
        server_url: String,
        email: String,
        password: String,
    ) -> Result<DeviceLoginResult> {
        let server_url = effective_server_url(&server_url)?;
        let (generation, key, previous) = {
            let mut state = self.inner.state.lock().await;
            let previous = self.inner.supersede_request(&mut state).await?;
            state.challenge = None;
            state.binding_generation += 1;
            (
                state.binding_generation,
                self.inner.client_key().await?,
                previous,
            )
        };
        if let Some(request) = previous {
            self.inner.withdraw(&request).await;
        }
        let result = tunnel::login(&server_url, &email, &password, &key, &computer_name()).await?;
        self.inner
            .save_and_start_web_tunnel(generation, server_url, result, None)
            .await
    }

    pub async fn web_tunnel_login_2fa(
        &self,
        server_url: String,
        temp_token: String,
        totp_code: String,
    ) -> Result<DeviceLoginResult> {
        let server_url = effective_server_url(&server_url)?;
        let (generation, key, credential) = {
            let mut state = self.inner.state.lock().await;
            // A second submit must not invalidate an in-flight verification. The permit
            // is released on cancellation or a rejected code, so the same handle can retry.
            let credential = state
                .challenge
                .as_ref()
                .filter(|challenge| {
                    challenge.handle == temp_token && challenge.server_url == server_url
                        && challenge.expires > std::time::Instant::now()
                })
                .and_then(|challenge| challenge.credential.clone().try_lock_owned().ok())
                .ok_or_else(|| Error::Config(
                    "web tunnel verification challenge is missing, expired, busy or belongs to a different server".into()
                ))?;
            state.binding_generation += 1;
            (
                state.binding_generation,
                self.inner.client_key().await?,
                credential,
            )
        };
        let result =
            tunnel::login_2fa(&server_url, &credential, &totp_code, &key, &computer_name()).await?;
        self.inner
            .save_and_start_web_tunnel(generation, server_url, result, None)
            .await
    }

    pub async fn web_tunnel_logout(&self) -> Result<()> {
        let (current, previous) = {
            let mut state = self.inner.state.lock().await;
            let previous = self.inner.supersede_request(&mut state).await?;
            state.binding_generation += 1;
            state.challenge = None;
            let current = self.inner.store.web_tunnel_settings().await?;
            self.inner.clear_binding(&mut state, &current).await?;
            (current, previous)
        };
        if let Some(request) = previous {
            self.inner.withdraw(&request).await;
        }
        // Local sign-out must take effect even if the relay is unavailable.
        if current.is_bound() {
            tunnel::logout(&current.server_url, &current.token).await;
        }
        Ok(())
    }

    pub async fn retry_web_tunnel(&self) -> Result<()> {
        let mut state = self.inner.state.lock().await;
        let active = state
            .active
            .as_mut()
            .ok_or_else(|| Error::Config("remote control is off".into()))?;
        let settings = self.inner.store.web_tunnel_settings().await?;
        if !settings.is_bound() {
            return Err(Error::Config(
                "web tunnel retry requires a bound account".into(),
            ));
        }
        active.tunnel = None;
        active.access.clear_pending().await;
        active.tunnel =
            tunnel::Tunnel::start(&self.inner, settings, active.phones.clone(), &active.stop);
        Ok(())
    }

    pub async fn check_web_tunnel(&self) -> Result<()> {
        let checks = {
            let state = self.inner.state.lock().await;
            state
                .active
                .as_ref()
                .and_then(|active| active.tunnel.as_ref())
                .and_then(|tunnel| tunnel.status.checks.clone())
        };
        if let Some(checks) = checks {
            let (done, wait) = tokio::sync::oneshot::channel();
            // A replaced tunnel drops the probe. Its result is no longer relevant to the caller.
            if checks.send(done).await.is_ok() {
                let _ = wait.await;
            }
        }
        Ok(())
    }

    pub async fn environments(&self) -> Result<Environments> {
        let (generation, settings) = {
            let state = self.inner.state.lock().await;
            (
                state.binding_generation,
                self.inner.store.web_tunnel_settings().await?,
            )
        };
        let result = tunnel::environments(&settings).await?;
        let state = self.inner.state.lock().await;
        if state.binding_generation != generation
            || self.inner.store.web_tunnel_settings().await? != settings
        {
            return Err(Error::Config(
                "web tunnel account changed during environment discovery".into(),
            ));
        }
        Ok(result)
    }

    /// Lets phones in again if they were when the app last ran.
    pub async fn restore(&self) -> Result<()> {
        {
            // A later disable must not be overwritten by a stale startup read.
            let mut state = self.inner.state.lock().await;
            state.closed = false;
            if self.inner.store.remote_enabled().await? {
                self.enable_phones(&mut state).await?;
            }
        }
        self.inner.resume_enrollment().await
    }

    pub async fn enable(&self) -> Result<()> {
        let mut state = self.inner.state.lock().await;
        self.enable_phones(&mut state).await
    }

    async fn enable_phones(&self, state: &mut State) -> Result<()> {
        if state.closed {
            return Err(Error::Config("Agent workspace is shutting down".into()));
        }
        if state.active.is_some() {
            return Ok(());
        }
        let web_cfg = self.inner.store.web_tunnel_settings().await?;
        let stop = CancellationToken::new();
        let access = Access::open(self.inner.store.clone(), stop.clone()).await?;
        let access = Arc::new(access);
        self.inner.store.set_remote_enabled(true).await?;
        let phones = web::Phones::new(access.clone(), self.inner.workspace(state));
        let tunnel = tunnel::Tunnel::start(&self.inner, web_cfg, phones.clone(), &stop);
        state.active = Some(Active {
            lan_url: None,
            phones,
            access,
            stop,
            tunnel,
        });
        Ok(())
    }

    /// Phones stay paired, and come back once it is on again.
    pub async fn disable(&self) -> Result<()> {
        let mut state = self.inner.state.lock().await;
        state.stop_phones().await;
        self.inner.store.set_remote_enabled(false).await
    }

    /// Until the app runs again.
    pub async fn close(&self) {
        {
            let mut state = self.inner.state.lock().await;
            state.closed = true;
            if let Some(workspace) = state.workspace.take() {
                workspace.stop.cancel();
            }
            state.stop_phones().await;
        }
        self.inner.agents.shutdown().await;
    }

    pub async fn lan_pairing_link(&self) -> Result<PairingLink> {
        self.start_lan(lan::address()?).await
    }

    async fn start_lan(&self, ip: std::net::Ipv4Addr) -> Result<PairingLink> {
        let mut state = self.inner.state.lock().await;
        let active = state
            .active
            .as_mut()
            .ok_or_else(|| Error::Config("remote control is off".into()))?;
        if active.lan_url.is_none() {
            let listener = tokio::net::TcpListener::bind((ip, 0)).await?;
            let addr = listener.local_addr()?;
            let app = web::router(active.phones.clone());
            let stop = active.stop.clone();
            tokio::spawn(async move {
                if let Err(error) = axum::serve(listener, app)
                    .with_graceful_shutdown(stop.cancelled_owned())
                    .await
                {
                    tracing::warn!(%error,"LAN phone listener stopped");
                }
            });
            active.lan_url = Some(format!("http://{addr}"));
        }
        Self::issue_pairing(active, active.lan_url.as_deref().unwrap()).await
    }

    pub async fn pairing_link(&self) -> Result<PairingLink> {
        let state = self.inner.state.lock().await;
        let active = state
            .active
            .as_ref()
            .ok_or_else(|| Error::Config("remote control is off".into()))?;
        let url = active
            .web_url()
            .ok_or_else(|| Error::Config("pairing requires a connected web tunnel".into()))?;
        Self::issue_pairing(active, url).await
    }

    async fn issue_pairing(active: &Active, url: &str) -> Result<PairingLink> {
        let issued = active.access.new_pairing_code().await;
        // Browsers keep the pairing credential out of HTTP requests and server logs.
        let web = Qr::new(format!("{url}/#{}", issued.code))?;
        Ok(PairingLink {
            grant: issued.pairing,
            web,
        })
    }

    pub async fn revoke_pairing(&self, id: &str) -> Result<()> {
        let state = self.inner.state.lock().await;
        if let Some(active) = &state.active {
            if active.access.revoke(id).await {
                return Ok(());
            }
        }
        Err(Error::Config(
            "pairing link was used, expired or replaced".into(),
        ))
    }

    pub async fn decide_approval(&self, id: &str, allow: bool) -> Result<()> {
        let state = self.inner.state.lock().await;
        if let Some(active) = &state.active {
            if active.access.decide(id, allow).await {
                return Ok(());
            }
        }
        Err(Error::Config("device request is no longer pending".into()))
    }

    pub async fn remove_device(&self, id: &str) -> Result<()> {
        let state = self.inner.state.lock().await;
        let removed = match &state.active {
            Some(active) => active.access.remove(id).await?,
            None => {
                let stop = CancellationToken::new();
                let access = Access::open(self.inner.store.clone(), stop).await?;
                access.remove(id).await?
            }
        };
        match removed {
            true => Ok(()),
            false => Err(Error::Config(format!("paired device not found: {id}"))),
        }
    }
}

impl Inner {
    // T3 CloudLink.startManagedTunnelIfOriginConfirmed treats local service and
    // network ingress as independent lifetimes. Only actual consumers start discovery.
    fn workspace(&self, state: &mut State) -> web::Workspace {
        state
            .workspace
            .get_or_insert_with(|| {
                let workspace = web::Workspace::new(
                    self.sessions.clone(),
                    self.agents.clone(),
                    self.models.clone(),
                );
                tokio::spawn(workspace.clone().follow());
                workspace
            })
            .clone()
    }

    async fn clear_binding(&self, state: &mut State, current: &WebTunnelSettings) -> Result<()> {
        let settings = WebTunnelSettings {
            server_url: effective_server_url(&current.server_url)
                .unwrap_or_else(|_| PUBLIC_WEB_TUNNEL_URL.into()),
            ..Default::default()
        };
        self.persist_binding(state, &settings, None).await?;
        if let Some(active) = &mut state.active {
            active.tunnel = None;
        }
        Ok(())
    }

    async fn persist_binding(
        &self,
        state: &State,
        settings: &WebTunnelSettings,
        approved: Option<&RemoteHostRequest>,
    ) -> Result<()> {
        if let Some(active) = &state.active {
            active.access.bind(settings, approved).await?;
            active.phones.discard_expired();
            Ok(())
        } else {
            self.store
                .bind_web_tunnel(settings, approved)
                .await
                .map(|_| ())
        }
    }

    async fn identity(&self) -> Result<RemoteIdentity> {
        let identity = match self.store.remote_identity().await? {
            Some(existing) => existing,
            None => {
                let mut key = [0_u8; 32];
                key[..16].copy_from_slice(Uuid::new_v4().as_bytes());
                key[16..].copy_from_slice(Uuid::new_v4().as_bytes());
                let stored = RemoteIdentity { key, port: 0 };
                self.store.set_remote_identity(&stored).await?;
                stored
            }
        };
        Ok(identity)
    }

    /// Reusing the host identity keeps a machine's ID stable across sign-in methods.
    async fn client_key(&self) -> Result<String> {
        Ok(hex::encode(Sha256::digest(self.identity().await?.key)))
    }

    async fn save_and_start_web_tunnel(
        self: &Arc<Self>,
        generation: u64,
        server_url: String,
        result: tunnel::Login,
        approval: Option<&RemoteHostRequest>,
    ) -> Result<DeviceLoginResult> {
        let mut state = self.state.lock().await;
        if generation != state.binding_generation {
            // As in T3 CloudLink.unlink, local invalidation wins before remote cleanup.
            if let tunnel::Login::Bound { token, .. } = result {
                let binding = self.store.web_tunnel_settings().await?;
                drop(state);
                if binding.server_url != server_url || binding.token != token {
                    tunnel::logout(&server_url, &token).await;
                }
            }
            return Err(Error::Config(
                "web tunnel sign-in was superseded by a newer account action".into(),
            ));
        }
        match result {
            tunnel::Login::Requires2fa {
                temp_token,
                user_email_masked,
            } => {
                // Only an opaque local handle crosses the management boundary.
                let handle = Uuid::new_v4().to_string();
                state.challenge = Some(Challenge {
                    server_url,
                    handle: handle.clone(),
                    credential: Arc::new(Mutex::new(temp_token)),
                    expires: std::time::Instant::now() + std::time::Duration::from_secs(300),
                });
                Ok(DeviceLoginResult::Requires2fa {
                    temp_token: handle,
                    user_email_masked,
                })
            }
            tunnel::Login::Bound {
                machine_id,
                token,
                email,
            } => {
                let settings = WebTunnelSettings {
                    server_url,
                    machine_id,
                    token,
                    email,
                }
                .trimmed();
                if let Err(error) = self.persist_binding(&state, &settings, approval).await {
                    drop(state);
                    if approval.is_some() {
                        tunnel::logout(&settings.server_url, &settings.token).await;
                    }
                    return Err(error);
                }
                state.challenge = None;
                state.binding_generation += 1;
                if let Some(active) = &mut state.active {
                    active.tunnel = None;
                    active.tunnel =
                        tunnel::Tunnel::start(self, settings, active.phones.clone(), &active.stop);
                }
                Ok(DeviceLoginResult::Bound)
            }
        }
    }
}

fn effective_server_url(input: &str) -> Result<String> {
    let raw = if input.trim().is_empty() {
        PUBLIC_WEB_TUNNEL_URL
    } else {
        input
    };
    Ok(tunnel::validate_server_url(raw)?
        .origin()
        .ascii_serialization())
}

fn computer_name() -> String {
    let name = gethostname::gethostname().to_string_lossy().into_owned();
    name.strip_suffix(".local").unwrap_or(&name).to_owned()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::{extract::WebSocketUpgrade, routing::get, Router};

    use super::*;

    pub(super) async fn remote() -> RemoteControl {
        let directory = tempfile::tempdir().unwrap().keep();
        let url = format!("sqlite://{}", directory.join("state.db").display());
        let store = Store::connect(&url).await.unwrap();
        let relay = Relay::default();
        let sessions = Sessions::new(
            relay.clone(),
            MessageModes::default(),
            SshChats::new(store.clone(), None),
            UpstreamRetries::default(),
        );
        RemoteControl::build(store, None, relay, sessions)
    }

    #[tokio::test]
    async fn lan_pairing_without_cloud_stops_with_phones() {
        let remote = remote().await;
        let ip = std::net::Ipv4Addr::LOCALHOST;
        assert!(remote.start_lan(ip).await.is_err());
        remote.enable().await.unwrap();
        let link = remote.start_lan(ip).await.unwrap().web.link;
        let (url, code) = link.split_once("/#").unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let response = client
            .post(format!("{url}/api/pair"))
            .json(&serde_json::json!({"code":code,"name":"phone"}))
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success());
        assert!(!client
            .get(format!("{url}/__byok-api__/api/remote"))
            .send()
            .await
            .unwrap()
            .status()
            .is_success());
        remote.disable().await.unwrap();
        assert!(remote.status().await.unwrap().lan_url.is_none());
        assert!(client.get(url).send().await.is_err());
    }

    async fn start_mock_relay(close_after: Option<Duration>) -> String {
        let app = Router::new().route(
            "/tunnel/connect",
            get(
                move |ws: WebSocketUpgrade, headers: axum::http::HeaderMap| async move {
                    let host = headers["host"].to_str().unwrap().to_owned();
                    ws.on_upgrade(move |mut socket| async move {
                        let ready = serde_json::json!({
                            "type": "ready",
                            "machine_id": "m-test",
                            "url": format!("http://{host}/m/m-test")
                        })
                        .to_string();
                        let _ = socket
                            .send(axum::extract::ws::Message::Text(ready.into()))
                            .await;
                        if let Some(d) = close_after {
                            tokio::time::sleep(d).await;
                        } else {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                        }
                    })
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    async fn web_link(remote: &RemoteControl) -> Qr {
        for _ in 0..40 {
            if remote.status().await.unwrap().web_tunnel.connected {
                return remote.pairing_link().await.unwrap().web;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the web tunnel did not connect");
    }

    #[tokio::test]
    async fn remote_control_is_off_until_turned_on_and_keeps_its_devices_when_turned_off() {
        let remote = remote().await;
        let server_url = start_mock_relay(None).await;
        remote
            .inner
            .store
            .bind_web_tunnel(
                &WebTunnelSettings {
                    server_url: server_url.clone(),
                    token: "tok".into(),
                    email: "user@example.com".into(),
                    machine_id: "m-test".into(),
                },
                None,
            )
            .await
            .unwrap();
        assert!(!remote.status().await.unwrap().enabled);
        assert!(remote.pairing_link().await.is_err());
        remote.enable().await.unwrap();
        let web = web_link(&remote).await;
        assert!(web.link.starts_with(&format!("{server_url}/m/m-test/#")));
        assert!(web.svg.contains("<svg"));
        let code = web.link.split('#').nth(1).unwrap().to_string();
        {
            let state = remote.inner.state.lock().await;
            let access = &state.active.as_ref().unwrap().access;
            access.pair(&code, "phone", None).await.unwrap().unwrap();
        }
        assert_eq!(remote.status().await.unwrap().devices.len(), 1);
        remote.disable().await.unwrap();
        let devices = remote.status().await.unwrap().devices;
        assert_eq!(devices.len(), 1);
        remote.remove_device(&devices[0].id).await.unwrap();
        assert!(remote.status().await.unwrap().devices.is_empty());
        assert!(remote.remove_device(&devices[0].id).await.is_err());
    }

    #[tokio::test]
    async fn client_key_stays_stable_across_restarts() {
        let before = remote().await;
        let first = before.inner.client_key().await.unwrap();
        let sessions = before.inner.sessions.clone();
        let store = before.inner.store.clone();
        let after = RemoteControl::build(store, None, Relay::default(), sessions);
        let second = after.inner.client_key().await.unwrap();
        assert_eq!(first, second);
        assert_eq!(first.len(), 64);
    }

    #[tokio::test]
    async fn cursor_is_answered_and_stays_connected_whether_or_not_phones_are_let_in() {
        let remote = remote().await;
        let ask = || async {
            let request = axum::http::Request::post(format!(
                "{}GetRemoteControlV2UserSettings",
                presence::PATH
            ))
            .body(axum::body::Body::empty())
            .unwrap();
            tower::ServiceExt::oneshot(remote.presence_router(), request)
                .await
                .unwrap()
                .status()
        };
        assert_eq!(ask().await, axum::http::StatusCode::OK);
        let _cursor = relay::testing::FakeCursor::connect(&remote.inner.relay);
        assert!(remote.status().await.unwrap().cursor);
        remote.enable().await.unwrap();
        remote.disable().await.unwrap();
        assert_eq!(ask().await, axum::http::StatusCode::OK);
        assert!(remote.status().await.unwrap().cursor);
    }

    #[tokio::test]
    async fn a_tunnel_that_closes_clears_browser_link_and_reports_error() {
        let remote = remote().await;
        let server_url = start_mock_relay(Some(Duration::from_millis(200))).await;
        remote
            .inner
            .store
            .bind_web_tunnel(
                &WebTunnelSettings {
                    server_url,
                    token: "tok".into(),
                    email: "user@example.com".into(),
                    machine_id: "m-test".into(),
                },
                None,
            )
            .await
            .unwrap();
        remote.enable().await.unwrap();
        web_link(&remote).await;
        for _ in 0..40 {
            let status = remote.status().await.unwrap();
            if status.error.is_some() {
                assert!(status.enabled);
                assert!(remote.pairing_link().await.is_err());
                assert!(status.pairing.is_none());
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the closed tunnel went unnoticed");
    }

    #[tokio::test]
    async fn status_reports_all_local_cli_agents() {
        let remote = remote().await;
        let status = remote.status().await.unwrap();
        let ids: Vec<&str> = status.agents.iter().map(|agent| agent.id).collect();
        assert_eq!(ids, vec!["claude_code", "codex", "antigravity"]);
    }

    #[tokio::test]
    async fn desktop_agent_creates_projects_and_scratch_drafts_without_starting_a_bound_tunnel() {
        use futures_util::{SinkExt, StreamExt};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

        let tunnel_hits = Arc::new(AtomicUsize::new(0));
        let hits = tunnel_hits.clone();
        let mock_relay = Router::new().route(
            "/tunnel/connect",
            get(move || {
                let hits = hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::SERVICE_UNAVAILABLE
                }
            }),
        );
        let relay_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay_url = format!("http://{}", relay_listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(relay_listener, mock_relay).await;
        });

        let remote = remote().await;
        remote
            .inner
            .store
            .bind_web_tunnel(
                &WebTunnelSettings {
                    server_url: relay_url,
                    token: "bound-token".into(),
                    email: "user@example.com".into(),
                    machine_id: "m-disabled".into(),
                },
                None,
            )
            .await
            .unwrap();
        let desktop_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let desktop_addr = desktop_listener.local_addr().unwrap();
        let router = remote.desktop_router::<()>();
        tokio::spawn(async move {
            let _ = axum::serve(desktop_listener, router).await;
        });

        let mut request = format!("ws://{desktop_addr}/ws")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("origin", format!("http://{desktop_addr}").parse().unwrap());
        let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();

        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_string_lossy().into_owned();
        let send_json = |value: serde_json::Value| Message::Text(value.to_string().into());
        async fn read_until<S>(
            socket: &mut S,
            pred: fn(&serde_json::Value) -> bool,
        ) -> serde_json::Value
        where
            S: StreamExt<
                    Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>,
                > + Unpin,
        {
            tokio::time::timeout(Duration::from_secs(3), async {
                while let Some(Ok(message)) = socket.next().await {
                    let Message::Text(text) = message else {
                        continue;
                    };
                    let frame: serde_json::Value = serde_json::from_str(&text).unwrap();
                    if pred(&frame) {
                        return frame;
                    }
                }
                panic!("desktop websocket closed before expected frame");
            })
            .await
            .unwrap()
        }

        read_until(&mut socket, |frame| frame["type"] == "overview").await;
        socket
            .send(send_json(
                serde_json::json!({"command":{"type":"add_project","path":project_path}}),
            ))
            .await
            .unwrap();
        let added = read_until(&mut socket, |frame| frame["type"] == "done").await;
        assert_eq!(
            added["workspace"],
            project.path().to_string_lossy().as_ref()
        );

        socket
            .send(send_json(
                serde_json::json!({"command":{"type":"start_scratch"}}),
            ))
            .await
            .unwrap();
        let scratch = read_until(&mut socket, |frame| frame["type"] == "done").await;
        let scratch_path = scratch["workspace"].as_str().unwrap().to_owned();
        assert!(std::path::Path::new(&scratch_path).is_dir());

        socket
            .send(send_json(
                serde_json::json!({"draft":{"workspace":scratch_path,"agent":"codex"}}),
            ))
            .await
            .unwrap();
        let draft = read_until(&mut socket, |frame| frame["type"] == "chat").await;
        assert_eq!(draft["agent"], "codex");
        assert_eq!(draft["draft"], scratch_path);

        tokio::time::sleep(Duration::from_millis(200)).await;
        let status = remote.status().await.unwrap();
        assert!(!status.enabled);
        assert!(status.web_tunnel.bound);
        assert!(!status.web_tunnel.connected);
        assert_eq!(status.web_tunnel.phase, WebTunnelPhase::Disabled);
        assert_eq!(
            tunnel_hits.load(Ordering::SeqCst),
            0,
            "disabled phone remote must never dial the outbound relay tunnel"
        );
        remote.close().await;
    }
}
