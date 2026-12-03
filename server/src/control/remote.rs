//! Turns remote control on and off and manages the phones paired with it.
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};

use crate::{
    remote::{DeviceLoginResult, PairingLink, RemoteStatus},
    store::RelaySettings,
    Result,
};

use super::ControlService;

#[derive(Deserialize)]
pub struct EnableInput {
    enabled: bool,
}

#[derive(Deserialize)]
pub struct WebTunnelLoginInput {
    #[serde(default)]
    server_url: String,
    email: String,
    password: String,
}

#[derive(Deserialize)]
pub struct WebTunnelLogin2faInput {
    #[serde(default)]
    server_url: String,
    temp_token: String,
    totp_code: String,
}

#[derive(Serialize)]
pub struct WebTunnelLoginResponse {
    pub requires_2fa: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_email_masked: Option<String>,
    pub status: RemoteStatus,
}

pub async fn status(State(service): State<ControlService>) -> Result<Json<RemoteStatus>> {
    Ok(Json(service.remote().status().await?))
}

pub async fn set_relay(
    State(service): State<ControlService>,
    Json(relay): Json<RelaySettings>,
) -> Result<Json<RemoteStatus>> {
    service.remote().set_relay(relay).await?;
    Ok(Json(service.remote().status().await?))
}

pub async fn web_tunnel_login(
    State(service): State<ControlService>,
    Json(input): Json<WebTunnelLoginInput>,
) -> Result<Json<WebTunnelLoginResponse>> {
    let result = service
        .remote()
        .web_tunnel_login(input.server_url, input.email, input.password)
        .await?;
    let status = service.remote().status().await?;
    Ok(Json(match result {
        DeviceLoginResult::Bound { .. } => WebTunnelLoginResponse {
            requires_2fa: false,
            temp_token: None,
            user_email_masked: None,
            status,
        },
        DeviceLoginResult::Requires2fa {
            temp_token,
            user_email_masked,
        } => WebTunnelLoginResponse {
            requires_2fa: true,
            temp_token: Some(temp_token),
            user_email_masked: Some(user_email_masked),
            status,
        },
    }))
}

pub async fn web_tunnel_login_2fa(
    State(service): State<ControlService>,
    Json(input): Json<WebTunnelLogin2faInput>,
) -> Result<Json<WebTunnelLoginResponse>> {
    let result = service
        .remote()
        .web_tunnel_login_2fa(input.server_url, input.temp_token, input.totp_code)
        .await?;
    let status = service.remote().status().await?;
    Ok(Json(match result {
        DeviceLoginResult::Bound { .. } => WebTunnelLoginResponse {
            requires_2fa: false,
            temp_token: None,
            user_email_masked: None,
            status,
        },
        DeviceLoginResult::Requires2fa {
            temp_token,
            user_email_masked,
        } => WebTunnelLoginResponse {
            requires_2fa: true,
            temp_token: Some(temp_token),
            user_email_masked: Some(user_email_masked),
            status,
        },
    }))
}

pub async fn web_tunnel_logout(
    State(service): State<ControlService>,
) -> Result<Json<RemoteStatus>> {
    service.remote().web_tunnel_logout().await?;
    Ok(Json(service.remote().status().await?))
}

pub async fn set_enabled(
    State(service): State<ControlService>,
    Json(input): Json<EnableInput>,
) -> Result<Json<RemoteStatus>> {
    if input.enabled {
        service.remote().enable().await?;
    } else {
        service.remote().disable().await?;
    }
    Ok(Json(service.remote().status().await?))
}

pub async fn pair(State(service): State<ControlService>) -> Result<Json<PairingLink>> {
    Ok(Json(service.remote().pairing_link().await?))
}

pub async fn remove_device(
    State(service): State<ControlService>,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    service.remote().remove_device(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}
