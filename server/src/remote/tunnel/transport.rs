//! Owns one authenticated relay socket and the HTTP requests and browser channels scoped to it.
use std::{collections::HashMap, time::Duration};

use crate::remote::activity::Row;
use axum::{
    body::Body,
    http::{HeaderName, HeaderValue, Method, Request, StatusCode},
    routing::get,
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::{
    net::TcpStream,
    sync::mpsc,
    task::{AbortHandle, Id, JoinSet},
    time::{self, Instant},
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{self, client::IntoClientRequest, protocol::WebSocketConfig, Message},
    MaybeTlsStream, WebSocketStream,
};
use tower::ServiceExt;

use super::{
    activity::Publisher,
    http::credential_is_valid,
    origin::{matches_machine, valid_machine_id, validate_server_url},
    reachability::HEALTH_PATH,
    retry::Failure,
    Cause,
};
use crate::{
    remote::{
        web::{self, Phones},
        wire::{TunnelWire, Wire},
    },
    store::WebTunnelSettings,
};

const MAX_RESPONSE_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_RELAY_FRAME_BYTES: usize = 2 * 1024 * 1024;
const MAX_IN_FLIGHT: usize = 256;
const IO_TIMEOUT: Duration = Duration::from_secs(15);
const HEARTBEAT: Duration = Duration::from_secs(20);
const LIVENESS_TIMEOUT: Duration = Duration::from_secs(60);
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum TunnelFrame {
    Ready {
        machine_id: String,
        url: String,
        #[serde(default)]
        agent_activity: bool,
    },
    AgentActivity {
        rows: Vec<Row>,
    },
    HttpReq {
        id: String,
        method: String,
        path: String,
        headers: Vec<(String, String)>,
        body_b64: String,
    },
    HttpRes {
        id: String,
        status: u16,
        headers: Vec<(String, String)>,
        body_b64: String,
    },
    WsOpen {
        id: String,
    },
    WsText {
        id: String,
        data: String,
    },
    WsClose {
        id: String,
    },
}

fn timeout() -> Failure {
    Failure::disconnected(Cause::Timeout, "web tunnel relay did not respond in time")
}

fn closed() -> Failure {
    Failure::disconnected(Cause::ConnectorNotRunning, "web tunnel closed by the relay")
}

fn connection_error(error: tungstenite::Error) -> Failure {
    match error {
        tungstenite::Error::Http(response) => {
            let mut marker = response
                .headers()
                .get_all("x-queryone-tunnel-revoked")
                .iter();
            if response.status() == StatusCode::UNAUTHORIZED
                && marker.next().is_some_and(|value| value == "1")
                && marker.next().is_none()
            {
                Failure::revoked()
            } else {
                Failure::http(response.status(), response.headers())
            }
        }
        tungstenite::Error::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => timeout(),
        tungstenite::Error::Io(error)
            if error.kind() == std::io::ErrorKind::NotFound
                || error.to_string().contains("failed to lookup address") =>
        {
            Failure::disconnected(Cause::DnsFailed, "cannot resolve web tunnel relay address")
        }
        _ => Failure::disconnected(Cause::EdgeUnreachable, "cannot connect to web tunnel relay"),
    }
}

fn decode(
    message: Option<Result<Message, tungstenite::Error>>,
) -> Result<Option<TunnelFrame>, Failure> {
    match message {
        Some(Ok(Message::Text(text))) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|_| Failure::failed("web tunnel relay sent an invalid frame")),
        Some(Ok(Message::Ping(_) | Message::Pong(_))) => Ok(None),
        Some(Ok(Message::Close(Some(frame)))) if u16::from(frame.code) == 4403 => {
            Err(Failure::revoked())
        }
        Some(Ok(Message::Close(Some(frame))))
            if matches!(u16::from(frame.code), 1008 | 4001 | 4401) =>
        {
            Err(Failure::rejected())
        }
        Some(Ok(Message::Close(_))) | None => Err(closed()),
        Some(Err(error)) => Err(connection_error(error)),
        _ => Err(Failure::failed(
            "web tunnel relay requires JSON text frames",
        )),
    }
}

pub(super) async fn connect(
    cfg: &WebTunnelSettings,
    name: &str,
) -> Result<(Socket, String, bool), Failure> {
    // TCP, WebSocket upgrade and relay registration all consume the same deadline.
    time::timeout(IO_TIMEOUT, register(cfg, name))
        .await
        .map_err(|_| timeout())?
}

async fn register(cfg: &WebTunnelSettings, name: &str) -> Result<(Socket, String, bool), Failure> {
    let origin = validate_server_url(&cfg.server_url)
        .map_err(|_| Failure::failed("invalid web tunnel relay origin"))?;
    if !valid_machine_id(&cfg.machine_id) || !credential_is_valid(&cfg.token) {
        return Err(Failure::rejected());
    }
    let mut url = origin.clone();
    url.set_scheme(if origin.scheme() == "https" {
        "wss"
    } else {
        "ws"
    })
    .map_err(|_| Failure::failed("web tunnel relay requires an HTTP origin"))?;
    url.set_path("/tunnel/connect");
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| Failure::failed("invalid web tunnel upgrade request"))?;
    let mut bearer =
        HeaderValue::from_str(&format!("Bearer {}", cfg.token)).map_err(|_| Failure::rejected())?;
    bearer.set_sensitive(true);
    request.headers_mut().insert("authorization", bearer);
    if let Ok(value) = HeaderValue::from_str(&STANDARD.encode(name.as_bytes())) {
        request.headers_mut().insert("x-machine-name", value);
    }
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_RELAY_FRAME_BYTES))
        .max_frame_size(Some(MAX_RELAY_FRAME_BYTES));
    let (mut socket, _) = connect_async_with_config(request, Some(config), false)
        .await
        .map_err(connection_error)?;
    loop {
        match decode(socket.next().await)? {
            None => continue,
            Some(TunnelFrame::Ready {
                machine_id,
                url,
                agent_activity,
            }) if machine_id == cfg.machine_id && matches_machine(&origin, &machine_id, &url) => {
                return Ok((socket, url, agent_activity))
            }
            _ => {
                return Err(Failure::failed(
                    "web tunnel relay did not confirm the bound machine and origin",
                ))
            }
        }
    }
}

struct Browser {
    input: mpsc::Sender<String>,
    task: AbortHandle,
}

type Outgoing = mpsc::Sender<(Id, TunnelFrame)>;

async fn browser(id: String, phones: Phones, rx: mpsc::Receiver<String>, output: Outgoing) {
    let (tx, mut replies) = mpsc::channel(64);
    let serve = web::serve(Wire::Tunnel(TunnelWire { tx, rx }), phones, None);
    let forward = async {
        while let Some(data) = replies.recv().await {
            let reply = TunnelFrame::WsText {
                id: id.clone(),
                data,
            };
            if output.send((tokio::task::id(), reply)).await.is_err() {
                return;
            }
        }
        let _ = output
            .send((tokio::task::id(), TunnelFrame::WsClose { id }))
            .await;
    };
    tokio::join!(serve, forward);
}

async fn write(socket: &mut Socket, message: Message) -> Result<(), Failure> {
    time::timeout(IO_TIMEOUT, socket.send(message))
        .await
        .map_err(|_| timeout())?
        .map_err(connection_error)
}

pub(super) async fn serve(
    mut socket: Socket,
    phones: Phones,
    machine_id: String,
    agent_activity: bool,
) -> Result<(), Failure> {
    let router = web::router(phones.clone()).route(
        HEALTH_PATH,
        get(move || async move {
            (
                [(axum::http::header::CACHE_CONTROL, "no-store")],
                Json(serde_json::json!({"id":machine_id})),
            )
        }),
    );
    let mut browsers = HashMap::<String, Browser>::new();
    // Dropping the set cancels every request and browser, including a stalled writer.
    let mut tasks = JoinSet::new();
    let (output, mut replies) = mpsc::channel::<(Id, TunnelFrame)>(256);
    let mut publisher = Publisher::default();
    let mut sample_at = Instant::now();
    let mut last_write = Instant::now();
    let mut last_read = last_write;
    let mut last_ping = last_write;
    loop {
        // T3 socketHeartbeat.ts defers pings during traffic and sends just one after wakeup.
        // Probe a silent downstream too, even if upstream data has kept the socket busy.
        let ping_at = last_write.min(last_ping.max(last_read)) + HEARTBEAT;
        let reply = tokio::select! {
            _ = time::sleep_until(last_read + LIVENESS_TIMEOUT) => return Err(timeout()),
            _ = time::sleep_until(sample_at), if agent_activity => {
                sample_at = Instant::now()+Duration::from_secs(1);
                let Some(rows) = publisher.sample(&phones) else {continue};
                TunnelFrame::AgentActivity {rows}
            }
            _ = time::sleep_until(ping_at) => {
                write(&mut socket, Message::Ping(Default::default())).await?;
                last_ping = Instant::now();
                last_write = last_ping;
                continue;
            }
            Some(done) = tasks.join_next(), if !tasks.is_empty() => {
                if done.is_err_and(|e| e.is_panic()) {
                    return Err(Failure::disconnected(Cause::ConnectorNotReady, "web tunnel request task failed"));
                }
                continue;
            }
            Some((source, frame)) = replies.recv() => {
                // The relay can reuse a channel id before the previous writer has drained.
                if let TunnelFrame::WsText { id, .. } | TunnelFrame::WsClose { id } = &frame {
                    if !browsers.get(id).is_some_and(|browser| browser.task.id() == source) {
                        continue;
                    }
                    if matches!(frame,TunnelFrame::WsClose{..}) {
                        browsers.remove(id);
                    }
                }
                frame
            }
            packet = socket.next() => {
                last_read = Instant::now();
                let Some(frame) = decode(packet)? else { continue };
                match frame {
                    TunnelFrame::Ready { .. } | TunnelFrame::HttpRes { .. } | TunnelFrame::AgentActivity { .. } => {
                        return Err(Failure::failed("unexpected web tunnel relay frame after registration"));
                    }
                    TunnelFrame::HttpReq { id, method, path, headers, body_b64 } => {
                        if tasks.len() >= MAX_IN_FLIGHT {
                            empty_response(id,StatusCode::SERVICE_UNAVAILABLE)
                        } else {
                            let router = router.clone();
                            let output = output.clone();
                            let secret = phones.tunnel_secret().to_owned();
                            tasks.spawn(async move {
                                let frame = dispatch_http(router, id, method, path, headers, body_b64, &secret).await;
                                let _ = output.send((tokio::task::id(),frame)).await;
                            });
                            continue;
                        }
                    }
                    TunnelFrame::WsOpen { id } => {
                        if let Some(old) = browsers.remove(&id) {
                            old.task.abort();
                        }
                        if tasks.len() >= MAX_IN_FLIGHT {
                            TunnelFrame::WsClose { id }
                        } else {
                            let (input,rx) = mpsc::channel(64);
                            let task = tasks.spawn(browser(id.clone(),phones.clone(),rx,output.clone()));
                            browsers.insert(id, Browser{ input, task });
                            continue;
                        }
                    }
                    TunnelFrame::WsText { id, data } => {
                        if let Some(browser) = browsers.get(&id) {
                            if browser.input.try_send(data).is_ok() { continue; }
                        }
                        // Queue overflow must disconnect this browser, not lose a command.
                        if let Some(browser) = browsers.remove(&id) { browser.task.abort(); }
                        TunnelFrame::WsClose { id }
                    }
                    TunnelFrame::WsClose { id } => {
                        if let Some(browser) = browsers.remove(&id) { browser.task.abort(); }
                        continue;
                    }
                }
            }
        };
        let text = serde_json::to_string(&reply)
            .map_err(|_| Failure::failed("cannot encode web tunnel response"))?;
        write(&mut socket, Message::Text(text.into())).await?;
        last_write = Instant::now();
    }
}

fn empty_response(id: String, status: StatusCode) -> TunnelFrame {
    TunnelFrame::HttpRes {
        id,
        status: status.as_u16(),
        headers: vec![],
        body_b64: String::new(),
    }
}

pub(super) async fn dispatch_http(
    router: Router,
    id: String,
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body_b64: String,
    tunnel_secret: &str,
) -> TunnelFrame {
    let (Ok(method), Ok(body)) = (
        Method::from_bytes(method.as_bytes()),
        STANDARD.decode(&body_b64),
    ) else {
        return empty_response(id, StatusCode::BAD_REQUEST);
    };
    // Extending the local browser router must never expose new operations to the relay.
    let allowed = match method {
        Method::GET => path == HEALTH_PATH || path == "/api/file" || path.starts_with("/api/file?"),
        Method::POST => path == "/api/pair",
        _ => false,
    };
    if !allowed || path.contains('#') {
        return empty_response(id, StatusCode::BAD_REQUEST);
    }
    let mut builder = Request::builder().method(method).uri(&path);
    for (k, v) in headers {
        if k.eq_ignore_ascii_case(web::TUNNEL_AUTH_HEADER) {
            continue;
        }
        let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) else {
            return empty_response(id, StatusCode::BAD_REQUEST);
        };
        builder = builder.header(name, val);
    }
    let Ok(request) = builder
        .header(web::TUNNEL_AUTH_HEADER, tunnel_secret)
        .body(Body::from(body))
    else {
        return empty_response(id, StatusCode::BAD_REQUEST);
    };
    let Ok(Ok(response)) = time::timeout(IO_TIMEOUT, router.oneshot(request)).await else {
        return empty_response(id, StatusCode::GATEWAY_TIMEOUT);
    };
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    let Ok(bytes) = axum::body::to_bytes(response.into_body(), MAX_RESPONSE_BODY_BYTES).await
    else {
        return empty_response(id, StatusCode::BAD_GATEWAY);
    };
    TunnelFrame::HttpRes {
        id,
        status,
        headers,
        body_b64: STANDARD.encode(&bytes),
    }
}
