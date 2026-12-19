//! Manages the built-in Antigravity (ACP) channel without editing manual providers.
use super::ControlService;
use crate::{
    provider::acp::{Antigravity, Catalog, Connect, Customize},
    Error, Result,
};
use axum::{extract::State, http::StatusCode, Json};

fn antigravity(service: &ControlService) -> Result<&Antigravity> {
    service
        .antigravity
        .as_ref()
        .ok_or_else(|| Error::Config("Antigravity ACP pool is not configured".into()))
}

pub(super) async fn status(State(service): State<ControlService>) -> Result<Json<Option<Catalog>>> {
    Ok(Json(antigravity(&service)?.catalog().await?))
}

pub(super) async fn connect(
    State(service): State<ControlService>,
    Json(input): Json<Connect>,
) -> Result<StatusCode> {
    antigravity(&service)?.connect(input).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn disconnect(State(service): State<ControlService>) -> Result<StatusCode> {
    antigravity(&service)?.disconnect().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn select(
    State(service): State<ControlService>,
    Json(ids): Json<Vec<String>>,
) -> Result<StatusCode> {
    antigravity(&service)?.select(ids).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn customize(
    State(service): State<ControlService>,
    Json(input): Json<Customize>,
) -> Result<Json<Option<Catalog>>> {
    let channel = antigravity(&service)?;
    channel.customize(input).await?;
    Ok(Json(channel.catalog().await?))
}
