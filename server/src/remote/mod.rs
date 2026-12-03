//! Lets paired phones follow and steer Cursor's Agents Window, from the app or from a browser.
mod access;
mod app;
mod kept;
mod markdown;
mod models;
pub(crate) mod presence;
mod relay;
mod sessions;
mod ssh;
mod transcript;
mod tunnel;
mod web;
mod wire;

use std::sync::Arc;

use remote_link::{Host, Identity, Ticket};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::{
    cursor::{conversation::UpstreamRetries, transport::MessageModes},
    local_app::account,
    plugin::PluginRegistry,
    store::{RelaySettings, RemoteIdentity, Store, WebTunnelSettings, PUBLIC_WEB_TUNNEL_URL},
    Error, Result,
};

use access::Access;
pub use access::PairedDevice;
use models::Models;
use relay::Relay;
use sessions::Sessions;
use ssh::SshChats;
pub use tunnel::DeviceLoginResult;

#[derive(Clone)]
pub struct RemoteControl {
    inner: Arc<Inner>,
}

struct Inner {
    relay: Relay,
    sessions: Sessions,
    models: Models,
    store: Store,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    active: Option<Active>,
    /// Why browsers have no way in.
    error: Option<String>,
}

struct Active {
    host: Arc<Host>,
    phones: web::Phones,
    /// Where browsers find it, while the reverse tunnel is connected.
    url: Option<String>,
    access: Arc<Access>,
    stop: CancellationToken,
    /// Cancels only the web tunnel task (so re-binding restarts the tunnel without dropping the app host).
    tunnel_stop: Option<CancellationToken>,
}

#[derive(Clone, Debug, Serialize)]
pub struct WebTunnelStatus {
    pub server_url: String,
    pub email: String,
    pub machine_id: String,
    pub bound: bool,
    pub connected: bool,
    pub url: Option<String>,
    pub public_url: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct RemoteStatus {
    pub enabled: bool,
    pub web_tunnel: WebTunnelStatus,
    /// Cursor's Agents Window is connected.
    pub cursor: bool,
    pub devices: Vec<PairedDevice>,
    pub relay: RelaySettings,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PairingLink {
    pub app: Qr,
    /// While the web tunnel is connected. Whichever is used first spends the code of both.
    pub web: Option<Qr>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Qr {
    pub link: String,
    pub svg: String,
}

impl Qr {
    fn new(link: String) -> Result<Self> {
        let svg = qrcode::QrCode::with_error_correction_level(&link, qrcode::EcLevel::L)
            .map_err(|error| Error::Config(format!("pairing link as a QR code: {error}")))?
            .render::<qrcode::render::svg::Color>()
            .min_dimensions(240, 240)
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
                relay,
                models: Models::new(store.clone(), plugins),
                store,
                state: Mutex::default(),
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
        let relay = self.inner.store.relay_settings().await?;
        let web_cfg = self.inner.store.web_tunnel_settings().await?;
        let cursor = self.inner.relay.connected().borrow().is_some();
        let devices = self.inner.store.remote_devices().await?;
        let state = self.inner.state.lock().await;
        let url = state.active.as_ref().and_then(|active| active.url.clone());
        Ok(RemoteStatus {
            enabled: state.active.is_some(),
            web_tunnel: WebTunnelStatus {
                bound: web_cfg.is_bound(),
                connected: url.is_some(),
                server_url: web_cfg.server_url,
                email: web_cfg.email,
                machine_id: web_cfg.machine_id,
                url,
                public_url: PUBLIC_WEB_TUNNEL_URL,
            },
            cursor,
            devices: devices.into_iter().map(Into::into).collect(),
            relay,
            error: state.error.clone(),
        })
    }

    /// Counts from the next time remote control is turned on.
    pub async fn set_relay(&self, settings: RelaySettings) -> Result<()> {
        let settings = settings.trimmed();
        if let Some(relay) = relay_of(&settings) {
            relay.check().map_err(remote_error)?;
        }
        self.inner.store.set_relay_settings(&settings).await
    }

    /// Logs into the web tunnel relay with QueryOne credentials and binds this computer.
    pub async fn web_tunnel_login(
        &self,
        server_url: String,
        email: String,
        password: String,
    ) -> Result<DeviceLoginResult> {
        let server_url = effective_server_url(&server_url);
        let client_key = self.inner.client_key().await?;
        let name = computer_name();
        let result = tunnel::login(&server_url, &email, &password, &client_key, &name).await?;
        if let DeviceLoginResult::Bound {
            machine_id,
            token,
            email,
            ..
        } = &result
        {
            self.inner
                .save_and_start_web_tunnel(WebTunnelSettings {
                    server_url,
                    token: token.clone(),
                    email: email.clone(),
                    machine_id: machine_id.clone(),
                })
                .await?;
        }
        Ok(result)
    }

    /// Completes 2FA login for the web tunnel relay and binds this computer.
    pub async fn web_tunnel_login_2fa(
        &self,
        server_url: String,
        temp_token: String,
        totp_code: String,
    ) -> Result<DeviceLoginResult> {
        let server_url = effective_server_url(&server_url);
        let client_key = self.inner.client_key().await?;
        let name = computer_name();
        let result =
            tunnel::login_2fa(&server_url, &temp_token, &totp_code, &client_key, &name).await?;
        if let DeviceLoginResult::Bound {
            machine_id,
            token,
            email,
            ..
        } = &result
        {
            self.inner
                .save_and_start_web_tunnel(WebTunnelSettings {
                    server_url,
                    token: token.clone(),
                    email: email.clone(),
                    machine_id: machine_id.clone(),
                })
                .await?;
        }
        Ok(result)
    }

    /// Unbinds this computer from the web tunnel relay and disconnects any active tunnel.
    pub async fn web_tunnel_logout(&self) -> Result<()> {
        let current = self.inner.store.web_tunnel_settings().await?;
        if current.is_bound() {
            tunnel::logout(&current.server_url, &current.token).await;
        }
        self.inner
            .store
            .set_web_tunnel_settings(&WebTunnelSettings {
                server_url: if current.server_url.is_empty() {
                    PUBLIC_WEB_TUNNEL_URL.into()
                } else {
                    current.server_url
                },
                token: String::new(),
                email: String::new(),
                machine_id: String::new(),
            })
            .await?;
        let mut state = self.inner.state.lock().await;
        state.error = None;
        if let Some(active) = &mut state.active {
            if let Some(tstop) = active.tunnel_stop.take() {
                tstop.cancel();
            }
            active.url = None;
        }
        Ok(())
    }

    /// Lets phones in again if they were when the app last ran.
    pub async fn restore(&self) -> Result<()> {
        match self.inner.store.remote_enabled().await? {
            true => self.enable().await,
            false => Ok(()),
        }
    }

    pub async fn enable(&self) -> Result<()> {
        let mut state = self.inner.state.lock().await;
        if state.active.is_some() {
            return Ok(());
        }
        state.error = None;
        let relay = relay_of(&self.inner.store.relay_settings().await?);
        let web_cfg = self.inner.store.web_tunnel_settings().await?;
        let stop = CancellationToken::new();
        let access = Access::open(self.inner.store.clone(), stop.clone()).await?;
        let access = Arc::new(access);
        let host = Arc::new(self.inner.host(relay).await?);
        self.inner.store.set_remote_enabled(true).await?;
        let phones = web::Phones::new(
            access.clone(),
            self.inner.sessions.clone(),
            self.inner.models.clone(),
        );
        let tunnel_stop = if web_cfg.is_bound() {
            let tstop = stop.child_token();
            self.inner
                .spawn_web_tunnel(web_cfg, phones.clone(), tstop.clone());
            Some(tstop)
        } else {
            None
        };
        state.active = Some(Active {
            host: host.clone(),
            phones: phones.clone(),
            url: None,
            access,
            stop: stop.clone(),
            tunnel_stop,
        });
        drop(state);
        tokio::spawn({
            let (phones, stop) = (phones.clone(), stop.clone());
            async move {
                tokio::select! {
                    () = stop.cancelled() => {}
                    () = app::listen(&host, &phones) => {}
                    () = phones.follow() => {}
                }
                host.close().await;
            }
        });
        Ok(())
    }

    /// Phones stay paired, and come back once it is on again.
    pub async fn disable(&self) -> Result<()> {
        self.close().await;
        self.inner.store.set_remote_enabled(false).await
    }

    /// Until the app runs again.
    pub async fn close(&self) {
        let mut state = self.inner.state.lock().await;
        state.error = None;
        if let Some(active) = state.active.take() {
            active.stop.cancel();
        }
    }

    pub async fn pairing_link(&self) -> Result<PairingLink> {
        let state = self.inner.state.lock().await;
        let active = state
            .active
            .as_ref()
            .ok_or_else(|| Error::Config("remote control is off".into()))?;
        let code = active.access.new_pairing_code();
        // Browsers send the fragment to no server.
        let web = active.url.as_ref().map(|url| format!("{url}/#{code}"));
        let ticket: Ticket = active.host.ticket(code);
        Ok(PairingLink {
            app: Qr::new(ticket.link())?,
            web: web.map(Qr::new).transpose()?,
        })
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
    /// Stable per-computer key derived from RemoteIdentity so re-login rebinds the same machine_id.
    async fn client_key(&self) -> Result<String> {
        let identity = match self.store.remote_identity().await? {
            Some(existing) => existing,
            None => {
                let generated = Identity::generate();
                let stored = RemoteIdentity {
                    key: generated.key,
                    port: generated.port,
                };
                self.store.set_remote_identity(&stored).await?;
                stored
            }
        };
        Ok(hex::encode(Sha256::digest(identity.key)))
    }

    /// The same computer each time, to the phones that know it.
    async fn host(&self, relay: Option<remote_link::Relay>) -> Result<Host> {
        let known = self.store.remote_identity().await?;
        let mut identity = match known {
            Some(RemoteIdentity { key, port }) => Identity { key, port },
            None => Identity::generate(),
        };
        let host = Host::bind(relay, &identity).await.map_err(remote_error)?;
        if identity.port == 0 {
            identity.port = host.port().unwrap_or(0);
            let Identity { key, port } = identity;
            let identity = RemoteIdentity { key, port };
            self.store.set_remote_identity(&identity).await?;
        }
        Ok(host)
    }

    async fn save_and_start_web_tunnel(
        self: &Arc<Self>,
        settings: WebTunnelSettings,
    ) -> Result<()> {
        let settings = settings.trimmed();
        self.store.set_web_tunnel_settings(&settings).await?;
        let mut state = self.state.lock().await;
        state.error = None;
        if let Some(active) = &mut state.active {
            if let Some(old) = active.tunnel_stop.take() {
                old.cancel();
            }
            active.url = None;
            if settings.is_bound() {
                let tstop = active.stop.child_token();
                self.spawn_web_tunnel(settings, active.phones.clone(), tstop.clone());
                active.tunnel_stop = Some(tstop);
            }
        }
        Ok(())
    }

    fn spawn_web_tunnel(
        self: &Arc<Self>,
        cfg: WebTunnelSettings,
        phones: web::Phones,
        tstop: CancellationToken,
    ) {
        let inner = self.clone();
        let name = computer_name();
        tokio::spawn(async move {
            let inner_cb = inner.clone();
            let tstop_cb = tstop.clone();
            tunnel::run(
                cfg.server_url,
                cfg.token,
                name,
                phones,
                tstop,
                move |url, err| {
                    let inner = inner_cb.clone();
                    let tstop = tstop_cb.clone();
                    tokio::spawn(async move {
                        let mut state = inner.state.lock().await;
                        if tstop.is_cancelled() {
                            return;
                        }
                        state.error = err;
                        if let Some(active) = &mut state.active {
                            active.url = url;
                        }
                    });
                },
            )
            .await;
        });
    }
}

fn effective_server_url(input: &str) -> String {
    let trimmed = input.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        PUBLIC_WEB_TUNNEL_URL.to_string()
    } else {
        trimmed.to_string()
    }
}

fn computer_name() -> String {
    let name = gethostname::gethostname().to_string_lossy().into_owned();
    name.strip_suffix(".local").unwrap_or(&name).to_owned()
}

fn relay_of(settings: &RelaySettings) -> Option<remote_link::Relay> {
    (!settings.address.is_empty()).then(|| remote_link::Relay {
        address: settings.address.clone(),
        token: (!settings.token.is_empty()).then(|| settings.token.clone()),
    })
}

fn remote_error(error: remote_link::Error) -> Error {
    Error::Config(error.to_string())
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::Duration;

    use axum::{extract::WebSocketUpgrade, routing::get, Router};

    use super::*;

    async fn remote() -> RemoteControl {
        let directory = tempfile::tempdir().unwrap().keep();
        let url = format!("sqlite://{}", directory.join("state.db").display());
        let store = Store::connect(&url).await.unwrap();
        // No test waits on a relay across the internet.
        store.set_relay_settings(&no_relay()).await.unwrap();
        let relay = Relay::default();
        let sessions = Sessions::new(
            relay.clone(),
            MessageModes::default(),
            SshChats::new(store.clone(), None),
            UpstreamRetries::default(),
        );
        RemoteControl::build(store, None, relay, sessions)
    }

    fn no_relay() -> RelaySettings {
        RelaySettings {
            address: String::new(),
            token: String::new(),
        }
    }

    async fn start_mock_relay(close_after: Option<Duration>) -> String {
        let app = Router::new().route(
            "/tunnel/connect",
            get(move |ws: WebSocketUpgrade| async move {
                ws.on_upgrade(move |mut socket| async move {
                    let ready = serde_json::json!({
                        "type": "ready",
                        "machine_id": "m-test",
                        "url": "https://remote.example/m/m-test"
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
            }),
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
            if let Some(web) = remote.pairing_link().await.unwrap().web {
                return web;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the web tunnel did not connect");
    }

    #[tokio::test]
    async fn a_computer_that_never_chose_a_relay_uses_none_and_accepts_a_custom_one() {
        let directory = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", directory.path().join("state.db").display());
        let store = Store::connect(&url).await.unwrap();
        let first = store.relay_settings().await.unwrap();
        assert!(first.address.is_empty());
        assert!(first.token.is_empty());
        assert!(relay_of(&first).is_none());
        let custom = RelaySettings {
            address: "https://relay.example.com".into(),
            token: "secret".into(),
        };
        store.set_relay_settings(&custom).await.unwrap();
        let saved = store.relay_settings().await.unwrap();
        assert_eq!(saved, custom);
        assert!(relay_of(&saved).unwrap().check().is_ok());
        store.set_relay_settings(&no_relay()).await.unwrap();
        let cleared = store.relay_settings().await.unwrap();
        assert!(relay_of(&cleared).is_none());
    }

    #[tokio::test]
    async fn remote_control_is_off_until_turned_on_and_keeps_its_devices_when_turned_off() {
        let remote = remote().await;
        let server_url = start_mock_relay(None).await;
        remote
            .inner
            .store
            .set_web_tunnel_settings(&WebTunnelSettings {
                server_url,
                token: "tok".into(),
                email: "user@example.com".into(),
                machine_id: "m-test".into(),
            })
            .await
            .unwrap();
        assert!(!remote.status().await.unwrap().enabled);
        assert!(remote.pairing_link().await.is_err());
        remote.enable().await.unwrap();
        let web = web_link(&remote).await;
        assert!(web.link.starts_with("https://remote.example/m/m-test/#"));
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
    async fn a_phone_that_paired_once_finds_the_computer_after_it_restarted() {
        let before = remote().await;
        before.enable().await.unwrap();
        let first = before.pairing_link().await.unwrap().app.link;
        let first = remote_link::Ticket::parse(&first).unwrap();
        before.close().await;
        let sessions = before.inner.sessions.clone();
        let store = before.inner.store.clone();
        let after = RemoteControl::build(store, None, Relay::default(), sessions);
        after.restore().await.unwrap();
        assert!(after.status().await.unwrap().enabled);
        let second = after.pairing_link().await.unwrap().app.link;
        let second = remote_link::Ticket::parse(&second).unwrap();
        assert_eq!(first.key, second.key);
        after.disable().await.unwrap();
        after.restore().await.unwrap();
        assert!(!after.status().await.unwrap().enabled);
    }

    #[tokio::test]
    async fn the_app_needs_no_web_tunnel() {
        let remote = remote().await;
        remote.enable().await.unwrap();
        let pairing = remote.pairing_link().await.unwrap();
        assert!(pairing.web.is_none());
        assert!(!remote.status().await.unwrap().web_tunnel.bound);
        let ticket = remote_link::Ticket::parse(&pairing.app.link).unwrap();
        let phone = remote_link::Phone::bind(None).await.unwrap();
        let mut link = phone.dial(&ticket).await.unwrap();
        let hello = serde_json::json!({"code": ticket.code, "name": "phone"});
        link.send(&hello.to_string()).await.unwrap();
        assert!(link.receive().await.unwrap().contains("paired"));
        remote.disable().await.unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(10), async {
            while link.receive().await.is_some() {}
        });
        assert!(ended.await.is_ok());
    }

    #[tokio::test]
    async fn a_relay_is_kept_and_given_to_the_phone() {
        let remote = remote().await;
        let relay = RelaySettings {
            address: " http://127.0.0.1:9 ".into(),
            token: " secret ".into(),
        };
        remote.set_relay(relay).await.unwrap();
        let kept = remote.status().await.unwrap().relay;
        assert_eq!(
            (kept.address.as_str(), kept.token.as_str()),
            ("http://127.0.0.1:9", "secret")
        );
        assert!(remote
            .set_relay(RelaySettings {
                address: "nowhere".into(),
                token: String::new()
            })
            .await
            .is_err());
        assert_eq!(remote.status().await.unwrap().relay, kept);
        remote.set_relay(RelaySettings::default()).await.unwrap();
        assert_eq!(
            remote.status().await.unwrap().relay,
            RelaySettings::default()
        );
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
            .set_web_tunnel_settings(&WebTunnelSettings {
                server_url,
                token: "tok".into(),
                email: "user@example.com".into(),
                machine_id: "m-test".into(),
            })
            .await
            .unwrap();
        remote.enable().await.unwrap();
        web_link(&remote).await;
        for _ in 0..40 {
            let status = remote.status().await.unwrap();
            if status.error.is_some() {
                assert!(status.enabled);
                assert!(remote.pairing_link().await.unwrap().web.is_none());
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the closed tunnel went unnoticed");
    }
}
