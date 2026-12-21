//! Restricts host approvals to the browser principal whose verified address received the request.
use crate::{host_requests, limits::Action, App, Reject};
use axum::{
    extract::{rejection::JsonRejection, ConnectInfo, Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::Value;
use std::net::SocketAddr;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Decision {
    host_key_thumbprint: Option<String>,
}

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/v1/client/host-requests", get(list))
        .route("/v1/client/host-requests/{id}/{action}", post(decide))
}

async fn list(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<Value>, Reject> {
    app.limits.check(peer.ip(), Action::Session)?;
    let session = app
        .sessions
        .get(&headers)
        .await
        .ok_or(Reject::UNAUTHORIZED)?;
    let user = session.user.as_ref().ok_or(Reject::UNAUTHORIZED)?;
    let mut directory = app.directory.lock().await;
    app.sessions.ensure_current(&session).await?;
    host_requests::list(&mut directory.db, app.identity.issuer(), user)
        .await
        .map(Json)
}

async fn decide(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((id, action)): Path<(String, String)>,
    body: Result<Json<Decision>, JsonRejection>,
) -> Result<Json<Value>, Reject> {
    let session = app.sessions.authorize(&headers).await?;
    let _mutation = session.pending.try_lock().map_err(|_| super::BUSY)?;
    let user = session.user.as_ref().ok_or(Reject::UNAUTHORIZED)?;
    app.limits.check(peer.ip(), Action::HostDecision)?;
    let Json(decision) = body.map_err(|_| super::INVALID)?;
    let key = match action.as_str() {
        "approve" => Some(
            decision
                .host_key_thumbprint
                .as_deref()
                .ok_or(super::INVALID)?,
        ),
        "reject" => None,
        _ => {
            return Err(Reject(
                StatusCode::NOT_FOUND,
                "unknown host request decision",
            ))
        }
    };
    let mut directory = app.directory.lock().await;
    app.sessions.ensure_current(&session).await?;
    host_requests::decide(&mut directory.db, app.identity.issuer(), user, &id, key)
        .await
        .map(Json)
}
