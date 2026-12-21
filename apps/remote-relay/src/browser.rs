//! Serves the built-in web client and forwards approved browser and mobile app operations.
use axum::{
    extract::{
        ws::{CloseFrame, Message},
        ConnectInfo, Path, Query, State, WebSocketUpgrade,
    },
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{net::SocketAddr, sync::Arc};

use crate::{bearer, limits::Action, tunnel::Tunnel, wire::HttpReply, App, Reject};

const HEALTH_PATH: &str = "/.well-known/queryone/environment";
const BAD_REPLY: Reject = Reject(StatusCode::BAD_GATEWAY, "invalid response from environment");
const NOT_FOUND: Reject = Reject(StatusCode::NOT_FOUND, "unknown mobile resource");

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/m/{id}", get(root))
        .route("/m/{id}/", get(index))
        .route("/m/{id}/{*path}", get(asset))
        .route("/m/{id}/api/pair", post(browser_pair))
        .route("/m/{id}/api/file", get(file))
        .route("/m/{id}/ws", get(browser_socket))
        .route(&format!("/m/{{id}}{HEALTH_PATH}"), get(probe))
        // Cookie-free mobile app forwarding routes (protected by Bearer/QR secret, not browser Origin).
        .route("/mobile/m/{id}/api/pair", post(mobile_pair))
        .route("/mobile/m/{id}/api/file", get(file))
        .route("/mobile/m/{id}/ws", get(mobile_socket))
}

fn valid_id(id: &str) -> Result<(), Reject> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(NOT_FOUND);
    }
    Ok(())
}

async fn root(Path(id): Path<String>) -> Result<Redirect, Reject> {
    valid_id(&id)?;
    Ok(Redirect::temporary(&format!("/m/{id}/")))
}

async fn index(Path(id): Path<String>) -> Result<Response, Reject> {
    static_file(&id, "index.html")
}

async fn asset(Path((id, path)): Path<(String, String)>) -> Result<Response, Reject> {
    static_file(&id, &path)
}

fn static_file(id: &str, path: &str) -> Result<Response, Reject> {
    valid_id(id)?;
    // All environments share the browser's origin and storage. None may supply executable assets.
    let (_, mime, body) = queryone_remote_client::files()
        .find(|(file, _, _)| *file == path)
        .ok_or(NOT_FOUND)?;
    Ok(queryone_remote_client::asset(mime, body, false).into_response())
}

async fn live(app: &App, id: &str) -> Result<Arc<Tunnel>, Reject> {
    valid_id(id)?;
    app.directory
        .lock()
        .await
        .live
        .get(id)
        .cloned()
        .ok_or(Reject::OFFLINE)
}

fn forwarded(app: &App) -> Vec<(&'static str, String)> {
    vec![
        ("origin", app.origin.clone()),
        ("host", app.authority.clone()),
    ]
}

fn response(reply: &HttpReply, limit: usize) -> Result<(StatusCode, Vec<u8>), Reject> {
    let status = StatusCode::from_u16(reply.status).map_err(|_| BAD_REPLY)?;
    if !status.is_success() {
        return Err(if status.is_client_error() {
            Reject(status, "mobile request refused by environment")
        } else {
            BAD_REPLY
        });
    }
    if reply.body_b64.len() > limit.div_ceil(3) * 4 {
        return Err(BAD_REPLY);
    }
    let body = STANDARD.decode(&reply.body_b64).map_err(|_| BAD_REPLY)?;
    if body.len() > limit {
        return Err(BAD_REPLY);
    }
    Ok((status, body))
}

async fn probe(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Reject> {
    let tunnel = live(&app, &id).await?;
    app.limits.check(peer.ip(), Action::Probe(id.clone()))?;
    let result = tunnel
        .request("GET", HEALTH_PATH.to_owned(), forwarded(&app), &[])
        .await?;
    let (status, body) = response(&result, 4096)?;
    let descriptor: Value = serde_json::from_slice(&body).map_err(|_| BAD_REPLY)?;
    if status != StatusCode::OK || descriptor["id"] != id {
        return Err(BAD_REPLY);
    }
    Ok(Json(json!({"id":id})))
}

async fn browser_pair(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), Reject> {
    if !headers.contains_key(header::ORIGIN) {
        return Err(Reject::FORBIDDEN);
    }
    forward_pair(app, peer, id, body).await
}

async fn mobile_pair(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), Reject> {
    // Requesting desktop approval without a scanned QR secret requires an authenticated owner session.
    let needs_account = matches!(body.get("code"), Some(Value::String(code)) if code.trim().is_empty())
        && body.get("claim").is_none();
    if needs_account {
        valid_id(&id)?;
        let session = app.sessions.authorize_mobile(&headers).await?;
        let user = session.user.as_ref().ok_or(Reject::UNAUTHORIZED)?;
        let owner = app.directory.lock().await.owner_of(&id).await?;
        if owner.map(|(acct, _)| acct) != Some(user.account) {
            return Err(Reject(StatusCode::NOT_FOUND, "environment link not found"));
        }
    }
    forward_pair(app, peer, id, body).await
}

async fn forward_pair(
    app: App,
    peer: SocketAddr,
    id: String,
    body: Value,
) -> Result<(StatusCode, Json<Value>), Reject> {
    let tunnel = live(&app, &id).await?;
    let invalid = Reject(
        StatusCode::BAD_REQUEST,
        "expected pairing code or approval claim",
    );
    let action = match (body.get("code"), body.get("claim")) {
        (Some(Value::String(code)), None) if body["name"].is_string() => {
            if code.trim().is_empty() {
                Action::RequestApproval(id)
            } else {
                Action::Pair(id)
            }
        }
        (None, Some(Value::String(claim))) if !claim.trim().is_empty() => Action::Claim(id),
        _ => return Err(invalid),
    };
    app.limits.check(peer.ip(), action)?;
    let mut pass = forwarded(&app);
    pass.push(("content-type", "application/json".to_owned()));
    let result = tunnel
        .request(
            "POST",
            "/api/pair".to_owned(),
            pass,
            &body.to_string().into_bytes(),
        )
        .await?;
    let (status, bytes) = response(&result, 16 * 1024)?;
    let payload: Value = serde_json::from_slice(&bytes).map_err(|_| BAD_REPLY)?;
    if !matches!(status, StatusCode::OK | StatusCode::ACCEPTED) || !payload.is_object() {
        return Err(BAD_REPLY);
    }
    Ok((status, Json(payload)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    path: String,
}

async fn file(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<Preview>,
) -> Result<Response, Reject> {
    let token = bearer(&headers)?;
    let tunnel = live(&app, &id).await?;
    app.limits.check(peer.ip(), Action::File(id))?;
    let mut pass = forwarded(&app);
    pass.push(("authorization", format!("Bearer {token}")));
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("path", &query.path)
        .finish();
    let path = format!("/api/file?{query}");
    let result = tunnel.request("GET", path, pass, &[]).await?;
    let (_, body) = response(&result, 256 * 1024)?;
    // Never propagate Set-Cookie, Location, CSP or active document MIME types from a host.
    let mime = result
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.as_str())
        .filter(|mime| {
            matches!(
                *mime,
                "image/png"
                    | "image/jpeg"
                    | "image/gif"
                    | "image/webp"
                    | "image/svg+xml"
                    | "application/pdf"
                    | "text/plain; charset=utf-8"
            )
        })
        .unwrap_or("application/octet-stream");
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CONTENT_DISPOSITION, "attachment"),
        ],
        body,
    )
        .into_response())
}

async fn browser_socket(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, Reject> {
    if !headers.contains_key(header::ORIGIN) {
        return Err(Reject::FORBIDDEN);
    }
    open_socket(app, peer, id, upgrade).await
}

async fn mobile_socket(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, Reject> {
    open_socket(app, peer, id, upgrade).await
}

async fn open_socket(
    app: App,
    peer: SocketAddr,
    id: String,
    upgrade: WebSocketUpgrade,
) -> Result<Response, Reject> {
    valid_id(&id)?;
    let upgrade = upgrade.max_message_size(256 * 1024);
    let mut registry = app.directory.lock().await;
    if let Some(tunnel) = registry.live.get(&id).cloned() {
        app.limits.check(peer.ip(), Action::Browser(id))?;
        return Ok(upgrade.on_upgrade(move |socket| async move { tunnel.browser(socket).await }));
    }

    // Unknown IDs share one budget per peer. Never authorize, read a token or open a host
    // stream here. Clients only receive the terminal code for a committed revocation.
    app.limits.check(peer.ip(), Action::OfflineBrowser)?;
    if !registry.browser_revoked(&id).await? {
        return Err(Reject::OFFLINE);
    }
    Ok(upgrade.on_upgrade(|mut socket| async move {
        let close = CloseFrame {
            code: 4403,
            reason: "environment unlinked".into(),
        };
        let _ = socket.send(Message::Close(Some(close))).await;
    }))
}
