//! Exchanges one-time, origin-bound proofs for host request views and an approved machine bearer.
use reqwest::{Response, StatusCode};
use serde::Deserialize;
use serde_json::json;

use super::{
    proof::{Action, Signer},
    HostRequestStatus, RemoteHostRequest,
};
use crate::{
    remote::tunnel::{
        http,
        origin::{valid_machine_id, validate_server_url},
        Login,
    },
    Error, Result,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelayView {
    request_id: String,
    status: String,
    expires_at: chrono::DateTime<chrono::Utc>,
    challenge: Option<String>,
}

pub(super) struct View {
    pub request_id: String,
    pub status: HostRequestStatus,
    pub expires_at_ms: i64,
    pub challenge: Option<String>,
}

fn invalid() -> Error {
    Error::Provider("web tunnel host request response does not match the active approval".into())
}

fn valid_id(id: &str) -> bool {
    id.starts_with("hr_") && id.len() > 3 && valid_machine_id(id)
}

async fn post(origin: &str, signer: &Signer, action: Action<'_>) -> Result<Response> {
    let base = validate_server_url(origin)?;
    let endpoint = format!("{base}v1/host-requests");
    let url = match action {
        Action::Create(_) => endpoint,
        Action::Poll(id) | Action::Cancel(id) | Action::Link { request_id: id, .. } => {
            if !valid_id(id) {
                return Err(invalid());
            }
            let operation = match action {
                Action::Poll(_) => "poll",
                Action::Cancel(_) => "cancel",
                _ => "link",
            };
            format!("{endpoint}/{id}/{operation}")
        }
    };
    let proof = signer.proof(&base.origin().ascii_serialization(), action)?;
    http::client(&base)?
        .post(url)
        .json(&json!({"proof":proof}))
        .send()
        .await
        .map_err(http::request_error)
}

pub(super) async fn request(origin: &str, signer: &Signer, action: Action<'_>) -> Result<View> {
    let expected = match action {
        Action::Poll(id) => Some(id),
        _ => None,
    };
    let response = post(origin, signer, action).await?;
    if let Some(id) = expected {
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(View {
                request_id: id.into(),
                status: HostRequestStatus::Expired,
                expires_at_ms: chrono::Utc::now().timestamp_millis(),
                challenge: None,
            });
        }
    }
    let view: RelayView = http::json(response).await?;
    if !valid_id(&view.request_id) || expected.is_some_and(|id| id != view.request_id) {
        return Err(invalid());
    }
    let now = chrono::Utc::now().timestamp_millis();
    let expires_at_ms = view.expires_at.timestamp_millis();
    let status = match view.status.as_str() {
        "pending" | "approved" if expires_at_ms <= now => HostRequestStatus::Expired,
        "pending" => HostRequestStatus::Pending,
        "approved" => HostRequestStatus::Approved,
        "cancelled" => HostRequestStatus::Cancelled,
        "rejected" => HostRequestStatus::Denied,
        "expired" => HostRequestStatus::Expired,
        // An already-spent proof cannot be redeemed by an unbound host after a crash.
        "linked" => HostRequestStatus::Failed,
        _ => return Err(invalid()),
    };
    Ok(View {
        request_id: view.request_id,
        status,
        expires_at_ms,
        challenge: view.challenge,
    })
}

pub(super) async fn link(
    request: &RemoteHostRequest,
    signer: &Signer,
    challenge: &str,
) -> Result<Login> {
    if !http::credential_is_valid(challenge) {
        return Err(invalid());
    }
    let action = Action::Link {
        request_id: &request.request_id,
        challenge,
    };
    let response = post(&request.server_url, signer, action).await?;
    match http::parse_login_response(response).await? {
        result @ Login::Bound { .. } => Ok(result),
        Login::Requires2fa { .. } => Err(invalid()),
    }
}

pub(super) async fn cancel(request: &RemoteHostRequest, signer: &Signer) {
    let cancel = post(
        &request.server_url,
        signer,
        Action::Cancel(&request.request_id),
    );
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), cancel).await;
}
