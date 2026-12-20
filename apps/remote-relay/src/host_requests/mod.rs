//! Accepts T3 signed host enrollment requests without issuing a browser session.
mod proof;
mod store;

use std::net::SocketAddr;

use crate::{limits::Action, App, Reject};
use axum::{
    extract::{rejection::JsonRejection, ConnectInfo, Path, State},
    http::StatusCode,
    routing::post,
    Json, Router,
};
use serde::Deserialize;
use serde_json::Value;

pub(crate) use store::{decide, list, prune};

const INVALID: Reject = Reject(
    StatusCode::BAD_REQUEST,
    "invalid or replayed host request proof",
);
const CONFLICT: Reject = Reject(
    StatusCode::CONFLICT,
    "host request has already been decided or expired",
);
const NOT_FOUND: Reject = Reject(StatusCode::NOT_FOUND, "host request not found");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    proof: String,
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/v1/host-requests", post(enroll))
        .route("/v1/host-requests/{id}/{action}", post(enroll))
}

async fn enroll(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    path: Option<Path<(String, String)>>,
    body: Result<Json<Input>, JsonRejection>,
) -> Result<Json<Value>, Reject> {
    let action = if path.is_none() {
        Action::HostRequest
    } else {
        Action::HostPoll
    };
    app.limits.check(peer.ip(), action)?;
    let Json(input) = body.map_err(|_| INVALID)?;
    let request = path
        .as_ref()
        .map(|Path((id, action))| (id.as_str(), action.as_str()));
    let verified = proof::verify(&input.proof, &app.origin, request)?;
    if let proof::Operation::Create { address, .. } = &verified.operation {
        app.limits
            .check(peer.ip(), Action::Recipient(proof::address_hash(address)))?;
    }
    // A closing HTTP client cannot interrupt the database-to-live-socket ownership switch.
    tokio::spawn(async move {
        let mut directory = app.directory.lock().await;
        store::spend(&mut directory.db, &verified).await?;
        let response = match path {
            None => {
                let proof::Operation::Create { address, reported } = &verified.operation else {
                    return Err(INVALID);
                };
                store::create(
                    &mut directory.db,
                    app.identity.issuer(),
                    &verified,
                    address,
                    reported,
                )
                .await?
            }
            Some(Path((id, _))) => store::host_action(&app, &mut directory, &id, verified).await?,
        };
        Ok(Json(response))
    })
    .await
    .map_err(|_| {
        Reject(
            StatusCode::INTERNAL_SERVER_ERROR,
            "host request task failed",
        )
    })?
}
