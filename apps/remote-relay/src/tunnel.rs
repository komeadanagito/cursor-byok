//! Owns a single authenticated host connection and its multiplexed HTTP and WebSocket streams.
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket},
        ConnectInfo, State, WebSocketUpgrade,
    },
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use parking_lot::Mutex;
use tokio::{
    sync::{mpsc, oneshot},
    time::{interval_at, timeout, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    agent_activity::{aggregate::Counts, AgentActivity, TunnelActivity},
    bearer,
    environments::Hash,
    identity::valid_name,
    limits::Action,
    wire::{HttpReply, Incoming, Out},
    App, Reject,
};

const HTTP_TIMEOUT: Duration = Duration::from_secs(12);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const HEARTBEAT: Duration = Duration::from_secs(20);
const MAX_STREAMS: usize = 64;
const BROWSER_CHANNEL_CAPACITY: usize = 256;

struct PublisherBinding {
    env_id: String,
    account: Hash,
    machine_name: String,
    publisher: AgentActivity,
}

pub(crate) struct Tunnel {
    pub(crate) stop: CancellationToken,
    revoked: AtomicBool,
    activity: Mutex<TunnelActivity>,
    binding: Mutex<Option<PublisherBinding>>,
    send: mpsc::Sender<Out>,
    requests: Mutex<HashMap<String, oneshot::Sender<HttpReply>>>,
    browsers: Mutex<HashMap<String, mpsc::Sender<String>>>,
}

// A cancelled HTTP future must release its slot even if the host never replies.
struct Slot<'a, T> {
    table: &'a Mutex<HashMap<String, T>>,
    id: String,
}

impl<'a, T> Slot<'a, T> {
    fn reserve(table: &'a Mutex<HashMap<String, T>>, value: T) -> Result<Self, Reject> {
        let mut active = table.lock();
        if active.len() >= MAX_STREAMS {
            return Err(Reject::LIMITED);
        }
        let id = Uuid::new_v4().simple().to_string();
        active.insert(id.clone(), value);
        Ok(Self { table, id })
    }
}

impl<T> Drop for Slot<'_, T> {
    fn drop(&mut self) {
        self.table.lock().remove(&self.id);
    }
}

impl Tunnel {
    pub(crate) fn activity(&self) -> Counts {
        self.activity.lock().counts()
    }

    pub(crate) fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
        self.stop.cancel();
    }

    pub(crate) async fn request(
        &self,
        method: &'static str,
        path: String,
        headers: Vec<(&'static str, String)>,
        body: &[u8],
    ) -> Result<HttpReply, Reject> {
        let (send, receive) = oneshot::channel();
        let slot = Slot::reserve(&self.requests, send)?;
        self.send
            .try_send(Out::HttpReq {
                id: slot.id.clone(),
                method,
                path,
                headers,
                body_b64: STANDARD.encode(body),
            })
            .map_err(|_| Reject::OFFLINE)?;
        tokio::select! {
            biased;
            () = self.stop.cancelled() => Err(Reject::OFFLINE),
            response = timeout(HTTP_TIMEOUT, receive) => response
                .map_err(|_| Reject(axum::http::StatusCode::GATEWAY_TIMEOUT, "environment request timed out"))?
                .map_err(|_| Reject::OFFLINE)
        }
    }

    fn browser_close(&self, busy: bool) -> Message {
        // A client must forget its grant only after an explicit, committed removal.
        // A host handover or a lost transport still permits the same phone to reconnect.
        let (code, reason) = if self.revoked.load(Ordering::Acquire) {
            (4403, "environment unlinked")
        } else if self.stop.is_cancelled() {
            (1012, "environment reconnecting")
        } else if busy {
            (1013, "environment busy")
        } else {
            return Message::Close(None);
        };
        Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        }))
    }

    fn open_browser_channel(
        &self,
    ) -> Result<(Slot<'_, mpsc::Sender<String>>, mpsc::Receiver<String>), Reject> {
        let (tx, from_host) = mpsc::channel(BROWSER_CHANNEL_CAPACITY);
        let slot = Slot::reserve(&self.browsers, tx)?;
        Ok((slot, from_host))
    }

    pub(crate) async fn browser(&self, mut socket: WebSocket) {
        let Ok((slot, mut from_host)) = self.open_browser_channel() else {
            let _ = write(&mut socket, self.browser_close(true)).await;
            return;
        };
        let id = slot.id.clone();
        // The tunnel may have been removed while the HTTP upgrade completed.
        if self.stop.is_cancelled() || self.send.try_send(Out::WsOpen { id: id.clone() }).is_err() {
            let _ = write(&mut socket, self.browser_close(true)).await;
            return;
        }
        let exchange = async {
            loop {
                tokio::select! {
                    data = from_host.recv() => {
                        let Some(text) = data else { break };
                        if !write(&mut socket, Message::Text(text.into())).await {
                            break;
                        }
                    }
                    message = socket.recv() => match message {
                        Some(Ok(Message::Text(data))) => {
                            let frame = Out::WsText { id: id.clone(), data: data.to_string() };
                            if self.send.try_send(frame).is_err() {
                                break;
                            }
                        }
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                        _ => break,
                    }
                }
            }
        };
        tokio::select! {
            biased;
            () = self.stop.cancelled() => {}
            () = exchange => {
                if self.browsers.lock().contains_key(&id) {
                    let _ = self.send.try_send(Out::WsClose { id });
                }
            }
        }
        let _ = write(&mut socket, self.browser_close(false)).await;
    }

    fn receive(&self, frame: Incoming) {
        match frame {
            Incoming::AgentActivity { rows } => {
                if let Some(valid_rows) = self.activity.lock().update(rows) {
                    if let Some(binding) = self.binding.lock().as_ref() {
                        binding.publisher.enqueue_tunnel_update(
                            binding.env_id.clone(),
                            binding.account,
                            binding.machine_name.clone(),
                            valid_rows,
                        );
                    }
                }
            }
            Incoming::HttpRes { id, reply } => {
                if let Some(pending) = self.requests.lock().remove(&id) {
                    let _ = pending.send(reply);
                }
            }
            Incoming::WsText { id, data } => {
                let mut browsers = self.browsers.lock();
                if browsers
                    .get(&id)
                    .is_some_and(|tx| tx.try_send(data).is_err())
                {
                    // One slow handset must not stall the other channels or skip transcript deltas.
                    browsers.remove(&id);
                    let _ = self.send.try_send(Out::WsClose { id });
                }
            }
            Incoming::WsClose { id } => {
                self.browsers.lock().remove(&id);
            }
        }
    }

    async fn serve(&self, socket: &mut WebSocket, frames: mpsc::Receiver<Out>) {
        // Revocation wins even when a ready stream of browser messages fills the queue.
        tokio::select! {
            biased;
            () = self.stop.cancelled() => {}
            () = self.exchange(socket, frames) => return,
        }
        let (code, reason) = if self.revoked.load(Ordering::Acquire) {
            (4403, "environment unlinked")
        } else {
            (4001, "tunnel superseded")
        };
        let frame = CloseFrame {
            code,
            reason: reason.into(),
        };
        let _ = write(socket, Message::Close(Some(frame))).await;
    }

    async fn exchange(&self, socket: &mut WebSocket, mut frames: mpsc::Receiver<Out>) {
        let mut last_contact = Instant::now();
        let mut ping = interval_at(last_contact + HEARTBEAT, HEARTBEAT);
        loop {
            let next = tokio::select! {
                _ = ping.tick() => {
                    if last_contact.elapsed() >= HEARTBEAT * 3 {
                        return;
                    }
                    Message::Ping(Default::default())
                }
                message = socket.recv() => {
                    last_contact = Instant::now();
                    match message {
                        Some(Ok(Message::Text(text))) => {
                            let Ok(frame) = serde_json::from_str(&text) else { return };
                            self.receive(frame);
                        }
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                        _ => return,
                    }
                    continue;
                }
                pending = frames.recv() => {
                    let Some(frame) = pending else { return };
                    let Ok(text) = serde_json::to_string(&frame) else { return };
                    Message::Text(text.into())
                }
            };
            if !write(socket, next).await {
                return;
            }
        }
    }
}

async fn write(socket: &mut WebSocket, message: Message) -> bool {
    matches!(
        timeout(WRITE_TIMEOUT, socket.send(message)).await,
        Ok(Ok(()))
    )
}

pub(crate) async fn connect(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, Reject> {
    app.limits.check(peer.ip(), Action::Host)?;
    let token = app.identity.credential(bearer(&headers)?);
    {
        let mut registry = app.directory.lock().await;
        if let Err(error) = registry.identify(token).await {
            if error.0 == StatusCode::UNAUTHORIZED && registry.removed(token).await? {
                let mut response = error.into_response();
                response
                    .headers_mut()
                    .insert("x-queryone-tunnel-revoked", HeaderValue::from_static("1"));
                return Ok(response);
            }
            return Err(error);
        }
    }
    let name = headers
        .get("x-machine-name")
        .and_then(|value| STANDARD.decode(value.as_bytes()).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|name| valid_name(name));
    Ok(upgrade
        .max_message_size(8 * 1024 * 1024)
        .on_upgrade(move |socket| run(app, token, name, socket)))
}

async fn run(app: App, token: Hash, name: Option<String>, mut socket: WebSocket) {
    let (send, frames) = mpsc::channel(128);
    let tunnel = Arc::new(Tunnel {
        stop: CancellationToken::new(),
        revoked: AtomicBool::new(false),
        activity: Mutex::default(),
        binding: Mutex::new(None),
        send,
        requests: Mutex::default(),
        browsers: Mutex::default(),
    });
    // Recheck after upgrade. Logout may have committed while the handshake was running.
    let attached = app
        .directory
        .lock()
        .await
        .attach(token, name.as_deref(), tunnel.clone())
        .await;
    let Ok((id, account, machine_name)) = attached else {
        let removed = app
            .directory
            .lock()
            .await
            .removed(token)
            .await
            .unwrap_or(false);
        let _ = write(
            &mut socket,
            Message::Close(Some(CloseFrame {
                code: if removed { 4403 } else { 4401 },
                reason: "credential revoked".into(),
            })),
        )
        .await;
        return;
    };
    *tunnel.binding.lock() = Some(PublisherBinding {
        env_id: id.clone(),
        account,
        machine_name,
        publisher: app.agent_activity.clone(),
    });
    let ready = Out::Ready {
        agent_activity: true,
        machine_id: id.clone(),
        url: app.machine_url(&id),
    };
    if let Ok(text) = serde_json::to_string(&ready) {
        if write(&mut socket, Message::Text(text.into())).await {
            tunnel.serve(&mut socket, frames).await;
        }
    }
    tunnel.stop.cancel();
    let cleared = {
        let mut registry = app.directory.lock().await;
        // T3 allocation generations: a stale close cannot clear a replacement's live entry.
        if registry
            .live
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, &tunnel))
        {
            registry.live.remove(&id);
            true
        } else {
            false
        }
    };
    if cleared {
        app.agent_activity.clear_environment(&id, account).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_browser_absorbs_streaming_burst_without_disconnecting() {
        let (send, mut out) = mpsc::channel(128);
        let tunnel = Tunnel {
            stop: CancellationToken::new(),
            revoked: AtomicBool::new(false),
            activity: Mutex::default(),
            binding: Mutex::new(None),
            send,
            requests: Mutex::default(),
            browsers: Mutex::default(),
        };
        let (slot, mut from_host) = tunnel.open_browser_channel().unwrap();
        let id = slot.id.clone();
        const BURST: usize = 128;
        for i in 0..BURST {
            tunnel.receive(Incoming::WsText {
                id: id.clone(),
                data: format!("{{\"seq\":{i}}}"),
            });
        }
        assert!(
            out.try_recv().is_err(),
            "streaming burst must not trigger WsClose on a slow browser"
        );
        assert!(tunnel.browsers.lock().contains_key(&id));
        for i in 0..BURST {
            assert_eq!(from_host.try_recv().unwrap(), format!("{{\"seq\":{i}}}"));
        }
    }
}
