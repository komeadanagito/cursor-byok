//! Registers mobile push tokens, iOS Live Activity push tokens, and activity snapshots.
use std::net::SocketAddr;

use axum::{
    extract::{rejection::JsonRejection, ConnectInfo, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    agent_activity::{DeviceRegistrationRequest, LiveActivityRegistrationRequest},
    cloud::INVALID,
    limits::Action,
    App, Reject,
};

#[derive(Deserialize, Default)]
pub(super) struct SnapshotQuery {
    #[serde(default)]
    hide_titles: bool,
}

pub(super) async fn register_device(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<DeviceRegistrationRequest>, JsonRejection>,
) -> Result<Json<Value>, Reject> {
    app.limits.check(peer.ip(), Action::MobilePush)?;
    let session = app.sessions.authorize_mobile(&headers).await?;
    let user = session.user.as_ref().ok_or(Reject::UNAUTHORIZED)?;
    let Json(req) = body.map_err(|_| INVALID)?;
    app.agent_activity
        .register_device(&session.device_id, user.account, req)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

pub(super) async fn unregister_device(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<StatusCode, Reject> {
    app.limits.check(peer.ip(), Action::MobilePush)?;
    let session = app.sessions.authorize_mobile(&headers).await?;
    app.agent_activity
        .unregister_device(&session.device_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn register_live_activity(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<LiveActivityRegistrationRequest>, JsonRejection>,
) -> Result<Json<Value>, Reject> {
    app.limits.check(peer.ip(), Action::MobilePush)?;
    let session = app.sessions.authorize_mobile(&headers).await?;
    let user = session.user.as_ref().ok_or(Reject::UNAUTHORIZED)?;
    let Json(req) = body.map_err(|_| INVALID)?;
    app.agent_activity
        .register_live_activity(&session.device_id, user.account, req)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

pub(super) async fn snapshot(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<SnapshotQuery>,
) -> Result<Json<Value>, Reject> {
    app.limits.check(peer.ip(), Action::Session)?;
    let session = app.sessions.authorize_mobile(&headers).await?;
    let user = session.user.as_ref().ok_or(Reject::UNAUTHORIZED)?;
    let aggregate = app
        .agent_activity
        .snapshot(user.account, query.hide_titles)
        .await?;
    Ok(Json(json!({ "aggregate": aggregate })))
}
