//! Turns remote control on and off and manages the phones paired with it.
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};

use crate::{
    remote::{DeviceLoginResult, PairingLink, RemoteStatus},
    store::RemoteHostRequest,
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

pub async fn web_tunnel_login(
    State(service): State<ControlService>,
    Json(input): Json<WebTunnelLoginInput>,
) -> Result<Json<WebTunnelLoginResponse>> {
    let result = service
        .remote()
        .web_tunnel_login(input.server_url, input.email, input.password)
        .await?;
    login_response(service, result).await
}

pub async fn web_tunnel_login_2fa(
    State(service): State<ControlService>,
    Json(input): Json<WebTunnelLogin2faInput>,
) -> Result<Json<WebTunnelLoginResponse>> {
    let result = service
        .remote()
        .web_tunnel_login_2fa(input.server_url, input.temp_token, input.totp_code)
        .await?;
    login_response(service, result).await
}

async fn login_response(
    service: ControlService,
    result: DeviceLoginResult,
) -> Result<Json<WebTunnelLoginResponse>> {
    let status = service.remote().status().await?;
    Ok(Json(match result {
        DeviceLoginResult::Bound => WebTunnelLoginResponse {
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

pub async fn lan_pair(State(service): State<ControlService>) -> Result<Json<PairingLink>> {
    Ok(Json(service.remote().lan_pairing_link().await?))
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

#[derive(Deserialize)]
pub struct ApprovalInput {
    allow: bool,
}

pub async fn decide_approval(
    State(service): State<ControlService>,
    Path(id): Path<String>,
    Json(input): Json<ApprovalInput>,
) -> Result<Json<RemoteStatus>> {
    service.remote().decide_approval(&id, input.allow).await?;
    status(State(service)).await
}

pub async fn revoke_pairing(
    State(service): State<ControlService>,
    Path(id): Path<String>,
) -> Result<Json<RemoteStatus>> {
    service.remote().revoke_pairing(&id).await?;
    status(State(service)).await
}

pub async fn retry_web_tunnel(State(service): State<ControlService>) -> Result<Json<RemoteStatus>> {
    service.remote().retry_web_tunnel().await?;
    status(State(service)).await
}

pub async fn reachability(State(service): State<ControlService>) -> Result<Json<RemoteStatus>> {
    service.remote().check_web_tunnel().await?;
    status(State(service)).await
}

pub async fn environments(State(service): State<ControlService>) -> Result<Json<impl Serialize>> {
    Ok(Json(service.remote().environments().await?))
}

#[derive(Deserialize)]
pub struct HostRequestInput {
    #[serde(default)]
    server_url: String,
    email: String,
}

#[derive(Deserialize)]
pub struct CancelHostRequest {
    request_id: String,
}

#[derive(Serialize)]
pub struct HostRequestResponse {
    request: Option<RemoteHostRequest>,
}

pub async fn host_request(
    State(service): State<ControlService>,
) -> Result<Json<HostRequestResponse>> {
    Ok(Json(HostRequestResponse {
        request: service.remote().host_request().await?,
    }))
}

pub async fn create_host_request(
    State(service): State<ControlService>,
    Json(input): Json<HostRequestInput>,
) -> Result<Json<HostRequestResponse>> {
    let request = service
        .remote()
        .create_host_request(input.server_url, input.email)
        .await?;
    Ok(Json(HostRequestResponse {
        request: Some(request),
    }))
}

pub async fn cancel_host_request(
    State(service): State<ControlService>,
    Query(query): Query<CancelHostRequest>,
) -> Result<Json<HostRequestResponse>> {
    Ok(Json(HostRequestResponse {
        request: service
            .remote()
            .cancel_host_request(&query.request_id)
            .await?,
    }))
}
