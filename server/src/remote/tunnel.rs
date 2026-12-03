//! Connects outbound over WebSocket to a self-hosted web relay and multiplexes browser HTTP + WS sessions.
use std::{collections::HashMap, sync::Arc, time::Duration};

use axum::{
    body::Body,
    http::{HeaderName, HeaderValue, Method, Request},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use crate::{Error, Result};

use super::{
    web::{self, Phones},
    wire::{TunnelWire, Wire},
};

const MAX_RESPONSE_BODY_BYTES: usize = 4 * 1024 * 1024;
const HTTP_CLIENT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DeviceLoginResult {
    Bound {
        machine_id: String,
        token: String,
        email: String,
        url: String,
    },
    Requires2fa {
        temp_token: String,
        user_email_masked: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TunnelFrame {
    Ready {
        machine_id: String,
        url: String,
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

pub(super) fn validate_server_url(server_url: &str) -> Result<url::Url> {
    let parsed = url::Url::parse(server_url.trim())
        .map_err(|_| Error::Config(format!("invalid web tunnel server URL: {server_url}")))?;
    match parsed.scheme() {
        "https" | "http" => Ok(parsed),
        _ => Err(Error::Config(format!(
            "web tunnel server URL must start with https:// or http://: {server_url}"
        ))),
    }
}

pub(super) async fn login(
    server_url: &str,
    email: &str,
    password: &str,
    client_key: &str,
    machine_name: &str,
) -> Result<DeviceLoginResult> {
    let base = validate_server_url(server_url)?;
    let url = format!("{}/auth/device-login", base.as_str().trim_end_matches('/'));
    let client = http_client()?;
    let resp = client
        .post(&url)
        .json(&serde_json::json!({
            "email": email.trim(),
            "password": password,
            "client_key": client_key,
            "machine_name": machine_name,
        }))
        .send()
        .await
        .map_err(|e| Error::Provider(format!("web tunnel login failed: {e}")))?;
    parse_login_response(resp).await
}

pub(super) async fn login_2fa(
    server_url: &str,
    temp_token: &str,
    totp_code: &str,
    client_key: &str,
    machine_name: &str,
) -> Result<DeviceLoginResult> {
    let base = validate_server_url(server_url)?;
    let url = format!(
        "{}/auth/device-login/2fa",
        base.as_str().trim_end_matches('/')
    );
    let client = http_client()?;
    let resp = client
        .post(&url)
        .json(&serde_json::json!({
            "temp_token": temp_token.trim(),
            "totp_code": totp_code.trim(),
            "client_key": client_key,
            "machine_name": machine_name,
        }))
        .send()
        .await
        .map_err(|e| Error::Provider(format!("web tunnel 2FA login failed: {e}")))?;
    parse_login_response(resp).await
}

pub(super) async fn logout(server_url: &str, token: &str) {
    let Ok(base) = validate_server_url(server_url) else {
        return;
    };
    let Ok(client) = http_client() else {
        return;
    };
    let url = format!("{}/auth/device-logout", base.as_str().trim_end_matches('/'));
    let _ = client.post(&url).bearer_auth(token).send().await;
}

fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(HTTP_CLIENT_TIMEOUT)
        .build()
        .map_err(|e| Error::Config(format!("cannot build web tunnel HTTP client: {e}")))
}

async fn parse_login_response(resp: reqwest::Response) -> Result<DeviceLoginResult> {
    let status = resp.status();
    let value: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| Error::Provider(format!("invalid web tunnel login response: {e}")))?;
    if !status.is_success() {
        let msg = value
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("web tunnel login rejected");
        return Err(Error::Config(msg.to_string()));
    }
    if value
        .get("requires_2fa")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Ok(DeviceLoginResult::Requires2fa {
            temp_token: value
                .get("temp_token")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            user_email_masked: value
                .get("user_email_masked")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
        });
    }
    let machine_id = value
        .get("machine_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Provider("web tunnel login response missing machine_id".into()))?
        .to_string();
    let token = value
        .get("token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::Provider("web tunnel login response missing token".into()))?
        .to_string();
    let email = value
        .get("email")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let url = value
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    Ok(DeviceLoginResult::Bound {
        machine_id,
        token,
        email,
        url,
    })
}

/// Keeps an outbound WebSocket tunnel alive until `stop` is cancelled or credentials are rejected.
pub(super) async fn run<F>(
    server_url: String,
    token: String,
    machine_name: String,
    phones: Phones,
    stop: CancellationToken,
    mut on_state: F,
) where
    F: FnMut(Option<String>, Option<String>) + Send + 'static,
{
    let mut backoff = Duration::from_secs(2);
    loop {
        if stop.is_cancelled() {
            return;
        }
        match connect_once(
            &server_url,
            &token,
            &machine_name,
            &phones,
            &stop,
            &mut on_state,
        )
        .await
        {
            Ok(()) => return,
            Err(TunnelExit::Unauthorized) => {
                on_state(
                    None,
                    Some("web tunnel token was rejected; please sign in again".into()),
                );
                return;
            }
            Err(TunnelExit::Disconnected(reason)) => {
                if stop.is_cancelled() {
                    return;
                }
                tracing::warn!(%reason, "web tunnel disconnected; reconnecting");
                on_state(None, Some(reason));
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
}

enum TunnelExit {
    Unauthorized,
    Disconnected(String),
}

fn ws_connect_url(server_url: &str) -> std::result::Result<String, TunnelExit> {
    let mut parsed =
        validate_server_url(server_url).map_err(|e| TunnelExit::Disconnected(e.to_string()))?;
    let ws_scheme = match parsed.scheme() {
        "https" => "wss",
        _ => "ws",
    };
    let _ = parsed.set_scheme(ws_scheme);
    let base = parsed.as_str().trim_end_matches('/');
    Ok(format!("{base}/tunnel/connect"))
}

async fn connect_once<F>(
    server_url: &str,
    token: &str,
    machine_name: &str,
    phones: &Phones,
    stop: &CancellationToken,
    on_state: &mut F,
) -> std::result::Result<(), TunnelExit>
where
    F: FnMut(Option<String>, Option<String>),
{
    let ws_url = ws_connect_url(server_url)?;
    let mut request = ws_url
        .into_client_request()
        .map_err(|e| TunnelExit::Disconnected(format!("invalid tunnel URL: {e}")))?;
    request.headers_mut().insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|e| TunnelExit::Disconnected(format!("invalid tunnel token: {e}")))?,
    );
    if let Ok(encoded_name) = HeaderValue::from_str(&STANDARD.encode(machine_name.as_bytes())) {
        request.headers_mut().insert("x-machine-name", encoded_name);
    }

    let (ws_stream, _) = tokio::select! {
        () = stop.cancelled() => return Ok(()),
        res = connect_async(request) => match res {
            Ok(pair) => pair,
            Err(tokio_tungstenite::tungstenite::Error::Http(resp))
                if resp.status() == axum::http::StatusCode::UNAUTHORIZED =>
            {
                return Err(TunnelExit::Unauthorized);
            }
            Err(e) => return Err(TunnelExit::Disconnected(format!("cannot reach relay: {e}"))),
        }
    };

    let (mut sink, mut stream) = ws_stream.split();
    let (out_tx, mut out_rx) = mpsc::channel::<TunnelFrame>(256);
    let router = web::router(phones.clone());
    let ws_sessions: Arc<Mutex<HashMap<String, mpsc::Sender<String>>>> = Arc::default();

    let writer = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            let Ok(text) = serde_json::to_string(&frame) else {
                continue;
            };
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });

    let result = loop {
        let next = tokio::select! {
            () = stop.cancelled() => break Ok(()),
            msg = stream.next() => msg,
        };
        let Some(msg) = next else {
            break Err(TunnelExit::Disconnected("tunnel closed by relay".into()));
        };
        let msg = match msg {
            Ok(m) => m,
            Err(e) => break Err(TunnelExit::Disconnected(format!("tunnel read error: {e}"))),
        };
        match msg {
            Message::Text(text) => {
                let Ok(frame) = serde_json::from_str::<TunnelFrame>(&text) else {
                    continue;
                };
                match frame {
                    TunnelFrame::Ready { url, .. } => {
                        on_state(Some(url), None);
                    }
                    TunnelFrame::HttpReq {
                        id,
                        method,
                        path,
                        headers,
                        body_b64,
                    } => {
                        let router = router.clone();
                        let out_tx = out_tx.clone();
                        let tunnel_secret = phones.tunnel_secret().to_owned();
                        tokio::spawn(async move {
                            let res = dispatch_http(
                                router,
                                id,
                                method,
                                path,
                                headers,
                                body_b64,
                                &tunnel_secret,
                            )
                            .await;
                            let _ = out_tx.send(res).await;
                        });
                    }
                    TunnelFrame::WsOpen { id } => {
                        let (in_tx, in_rx) = mpsc::channel::<String>(64);
                        let (wire_out_tx, mut wire_out_rx) = mpsc::channel::<String>(64);
                        ws_sessions.lock().insert(id.clone(), in_tx);

                        let phones = phones.clone();
                        let out_tx_fwd = out_tx.clone();
                        let sessions_cleanup = ws_sessions.clone();
                        let id_fwd = id.clone();

                        tokio::spawn(async move {
                            while let Some(data) = wire_out_rx.recv().await {
                                if out_tx_fwd
                                    .send(TunnelFrame::WsText {
                                        id: id_fwd.clone(),
                                        data,
                                    })
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            sessions_cleanup.lock().remove(&id_fwd);
                            let _ = out_tx_fwd.send(TunnelFrame::WsClose { id: id_fwd }).await;
                        });

                        tokio::spawn(async move {
                            let wire = TunnelWire {
                                tx: wire_out_tx,
                                rx: in_rx,
                            };
                            web::serve(Wire::Tunnel(wire), phones, None).await;
                        });
                    }
                    TunnelFrame::WsText { id, data } => {
                        let sender = ws_sessions.lock().get(&id).cloned();
                        if let Some(sender) = sender {
                            let _ = sender.try_send(data);
                        }
                    }
                    TunnelFrame::WsClose { id } => {
                        ws_sessions.lock().remove(&id);
                    }
                    TunnelFrame::HttpRes { .. } => {}
                }
            }
            Message::Close(_) => {
                break Err(TunnelExit::Disconnected("tunnel closed by relay".into()));
            }
            _ => {}
        }
    };

    ws_sessions.lock().clear();
    writer.abort();
    result
}

async fn dispatch_http(
    router: axum::Router,
    id: String,
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body_b64: String,
    tunnel_secret: &str,
) -> TunnelFrame {
    let parsed_method = Method::from_bytes(method.as_bytes()).unwrap_or(Method::GET);
    let body = STANDARD.decode(&body_b64).unwrap_or_default();
    let mut builder = Request::builder().method(parsed_method).uri(&path);
    for (k, v) in headers {
        if k.eq_ignore_ascii_case(web::TUNNEL_AUTH_HEADER) {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) {
            builder = builder.header(name, val);
        }
    }
    if let Ok(secret_val) = HeaderValue::from_str(tunnel_secret) {
        builder = builder.header(web::TUNNEL_AUTH_HEADER, secret_val);
    }
    let Ok(request) = builder.body(Body::from(body)) else {
        return TunnelFrame::HttpRes {
            id,
            status: 400,
            headers: Vec::new(),
            body_b64: String::new(),
        };
    };
    let response = match router.oneshot(request).await {
        Ok(resp) => resp,
        Err(_) => {
            return TunnelFrame::HttpRes {
                id,
                status: 500,
                headers: Vec::new(),
                body_b64: String::new(),
            };
        }
    };
    let status = response.status().as_u16();
    let resp_headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    let bytes = axum::body::to_bytes(response.into_body(), MAX_RESPONSE_BODY_BYTES)
        .await
        .unwrap_or_default();
    TunnelFrame::HttpRes {
        id,
        status,
        headers: resp_headers,
        body_b64: STANDARD.encode(&bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::WebSocketUpgrade, routing::get, Router};

    use crate::{
        cursor::{conversation::UpstreamRetries, transport::MessageModes},
        remote::{access::Access, models::Models, relay::Relay, sessions::Sessions, ssh::SshChats},
        store::Store,
    };

    async fn test_phones() -> (Phones, Arc<Access>) {
        let dir = tempfile::tempdir().unwrap().keep();
        let url = format!("sqlite://{}", dir.join("state.db").display());
        let store = Store::connect(&url).await.unwrap();
        let stop = CancellationToken::new();
        let access = Arc::new(Access::open(store.clone(), stop).await.unwrap());
        let relay = Relay::default();
        let sessions = Sessions::new(
            relay,
            MessageModes::default(),
            SshChats::new(store.clone(), None),
            UpstreamRetries::default(),
        );
        let phones = Phones::new(
            access.clone(),
            sessions,
            crate::remote::agents::AgentHub::new(),
            Models::new(store, None),
        );
        (phones, access)
    }

    #[tokio::test]
    async fn tunnel_forwards_http_and_multiplexes_ws_sessions() {
        let (phones, _access) = test_phones().await;
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<(u16, String)>();
        let done_tx = Arc::new(Mutex::new(Some(done_tx)));

        let app = Router::new().route(
            "/tunnel/connect",
            get({
                let done_tx = done_tx.clone();
                move |headers: axum::http::HeaderMap, ws: WebSocketUpgrade| {
                    let done_tx = done_tx.clone();
                    async move {
                        assert_eq!(
                            headers.get("authorization").unwrap().to_str().unwrap(),
                            "Bearer test-token"
                        );
                        ws.on_upgrade(move |mut socket| async move {
                            // 1. Send Ready
                            let ready = serde_json::to_string(&TunnelFrame::Ready {
                                machine_id: "m123".into(),
                                url: "https://remote.example/m/m123".into(),
                            })
                            .unwrap();
                            socket
                                .send(axum::extract::ws::Message::Text(ready.into()))
                                .await
                                .unwrap();

                            // 2. Forward POST /api/pair with empty code (auto-trusted over authenticated tunnel)
                            let body = serde_json::json!({
                                "code": "",
                                "name": "test-phone",
                                "device": "dev-1"
                            })
                            .to_string();
                            let req = serde_json::to_string(&TunnelFrame::HttpReq {
                                id: "r1".into(),
                                method: "POST".into(),
                                path: "/api/pair".into(),
                                headers: vec![("content-type".into(), "application/json".into())],
                                body_b64: STANDARD.encode(body.as_bytes()),
                            })
                            .unwrap();
                            socket
                                .send(axum::extract::ws::Message::Text(req.into()))
                                .await
                                .unwrap();

                            let mut pair_status = 0;
                            let mut token = String::new();
                            while let Some(Ok(axum::extract::ws::Message::Text(t))) =
                                socket.next().await
                            {
                                if let Ok(TunnelFrame::HttpRes {
                                    status, body_b64, ..
                                }) = serde_json::from_str(&t)
                                {
                                    pair_status = status;
                                    let raw = STANDARD.decode(body_b64).unwrap();
                                    let val: serde_json::Value =
                                        serde_json::from_slice(&raw).unwrap();
                                    token = val["token"].as_str().unwrap().to_string();
                                    break;
                                }
                            }

                            // 3. Open WS stream and authenticate with token
                            let open =
                                serde_json::to_string(&TunnelFrame::WsOpen { id: "s1".into() })
                                    .unwrap();
                            socket
                                .send(axum::extract::ws::Message::Text(open.into()))
                                .await
                                .unwrap();
                            let hello = serde_json::to_string(&TunnelFrame::WsText {
                                id: "s1".into(),
                                data: serde_json::json!({"token": token}).to_string(),
                            })
                            .unwrap();
                            socket
                                .send(axum::extract::ws::Message::Text(hello.into()))
                                .await
                                .unwrap();

                            let mut first_ws = String::new();
                            while let Some(Ok(axum::extract::ws::Message::Text(t))) =
                                socket.next().await
                            {
                                if let Ok(TunnelFrame::WsText { data, .. }) =
                                    serde_json::from_str(&t)
                                {
                                    first_ws = data;
                                    break;
                                }
                            }

                            if let Some(tx) = done_tx.lock().take() {
                                let _ = tx.send((pair_status, first_ws));
                            }
                        })
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let stop = CancellationToken::new();
        let seen_url = Arc::new(Mutex::new(None::<String>));
        let seen_url_cb = seen_url.clone();
        let stop_task = stop.clone();
        tokio::spawn(async move {
            run(
                format!("http://{addr}"),
                "test-token".into(),
                "my-mac".into(),
                phones,
                stop_task,
                move |url, _| {
                    if url.is_some() {
                        *seen_url_cb.lock() = url;
                    }
                },
            )
            .await;
        });

        let (pair_status, first_ws) = tokio::time::timeout(Duration::from_secs(5), done_rx)
            .await
            .unwrap()
            .unwrap();
        stop.cancel();
        assert_eq!(pair_status, 200);
        assert!(first_ws.contains("\"type\":\"computer\""), "{first_ws}");
        assert_eq!(
            seen_url.lock().as_deref(),
            Some("https://remote.example/m/m123")
        );
    }

    #[tokio::test]
    async fn unauthorized_tunnel_reports_error_and_stops() {
        let (phones, _) = test_phones().await;
        let app = Router::new().route(
            "/tunnel/connect",
            get(|| async { axum::http::StatusCode::UNAUTHORIZED }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let stop = CancellationToken::new();
        let reported = Arc::new(Mutex::new(None::<String>));
        let reported_cb = reported.clone();
        run(
            format!("http://{addr}"),
            "bad-token".into(),
            "my-mac".into(),
            phones,
            stop,
            move |_, err| {
                *reported_cb.lock() = err;
            },
        )
        .await;

        assert!(reported
            .lock()
            .as_deref()
            .unwrap_or_default()
            .contains("rejected"));
    }
}
