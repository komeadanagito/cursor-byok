//! Manages browser account logins and reauthenticates the owner before unlinking a host.
pub(crate) mod devices;
mod requests;
mod session;

use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use axum::{
    extract::{rejection::JsonRejection, ConnectInfo, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    environments::{digest, secret, Binding, Hash},
    identity::{Credentials, Password, Principal, Verification},
    limits::Action,
    App, Reject,
};

pub(crate) use session::{Session, Sessions};

pub(crate) const BUSY: Reject = Reject(
    StatusCode::CONFLICT,
    "session changed or verification in progress",
);
pub(crate) const GONE: Reject = Reject(
    StatusCode::GONE,
    "verification challenge is missing, expired or for a different action",
);
pub(crate) const INVALID: Reject =
    Reject(StatusCode::BAD_REQUEST, "invalid account request fields");

pub(crate) struct Pending {
    pub alias: Hash,
    pub token: String,
    pub expires: Instant,
    pub target: Option<Binding>,
}

#[derive(Deserialize)]
struct PasswordInput {
    email: Option<String>,
    #[serde(flatten)]
    proof: Password,
}

#[derive(Deserialize)]
struct Otp {
    temp_token: String,
    totp_code: String,
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .merge(requests::routes())
        .route("/api/cloud/session", get(current))
        .route("/api/cloud/login", post(password))
        .route("/api/cloud/login/2fa", post(second_factor))
        .route("/api/cloud/logout", post(logout))
        .route("/api/cloud/devices/{id}/logout", post(devices::logout))
        .route("/api/cloud/environments/{id}/unlink", post(password))
        .route(
            "/api/cloud/environments/{id}/unlink/2fa",
            post(second_factor),
        )
}

async fn describe(
    app: &App,
    session: &Session,
    cookie: Option<String>,
) -> Result<Response, Reject> {
    let (user, environments) = if let Some(user) = &session.user {
        let list = app
            .directory
            .lock()
            .await
            .discover(app, &user.account)
            .await?;
        (json!({"email":user.email}), list)
    } else {
        (Value::Null, Vec::new())
    };
    // Discovery can wait on a database operation. Recheck ownership before returning it.
    let devices = app.sessions.devices(session).await?;
    let body = Json(json!({
        "user": user,
        "devices": devices,
        "environments": environments,
        "csrf_token": session.csrf,
    }));
    Ok(match cookie {
        Some(cookie) => ([(header::SET_COOKIE, cookie)], body).into_response(),
        None => body.into_response(),
    })
}

async fn current(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Response, Reject> {
    app.limits.check(peer.ip(), Action::Session)?;
    if let Some(session) = app.sessions.get(&headers).await {
        return describe(&app, &session, None).await;
    }
    let (session, cookie) = app.sessions.issue_browser(None, None, &headers).await?;
    describe(&app, &session, Some(cookie)).await
}

async fn finish(
    app: &App,
    session: &Session,
    user: Principal,
    target: Option<Binding>,
    headers: &HeaderMap,
) -> Result<Response, Reject> {
    app.sessions.ensure_current(session).await?;
    if let Some(target) = target {
        if !session
            .user
            .as_ref()
            .is_some_and(|old| old.account == user.account)
        {
            return Err(Reject::UNAUTHORIZED);
        }
        // An aborted browser request must not leave a removed host serving existing sockets.
        let relay = app.clone();
        let unlinked_id = target.id.clone();
        let account = user.account;
        tokio::spawn(async move {
            relay.directory.lock().await.unlink(target).await?;
            relay
                .agent_activity
                .clear_environment(&unlinked_id, account)
                .await;
            Ok::<_, Reject>(())
        })
        .await
        .map_err(|_| Reject(StatusCode::INTERNAL_SERVER_ERROR, "unlink task failed"))??;
    }
    let (next, cookie) = app
        .sessions
        .issue_browser(Some(session), Some(user), headers)
        .await?;
    describe(app, &next, Some(cookie)).await
}

async fn password(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    path: Option<Path<String>>,
    body: Result<Json<PasswordInput>, JsonRejection>,
) -> Result<Response, Reject> {
    let session = app.sessions.authorize(&headers).await?;
    let mut pending = session.pending.try_lock().map_err(|_| BUSY)?;
    app.sessions.ensure_current(&session).await?;
    app.limits.check(peer.ip(), Action::Login)?;
    let Json(input) = body.map_err(|_| INVALID)?;
    // The target comes from the owner's catalog, never from user IDs or emails in the request.
    let (email, target) = match (&session.user, path) {
        (None, None) => (input.email.ok_or(INVALID)?, None),
        (Some(user), Some(Path(id))) => {
            let binding = app.directory.lock().await.binding(user.account, id).await?;
            (user.email.clone(), Some(binding))
        }
        (None, Some(_)) => return Err(Reject::UNAUTHORIZED),
        (Some(_), None) => return Err(BUSY),
    };
    *pending = None;
    let proof = Credentials {
        email,
        proof: input.proof,
    };
    match app.identity.password(proof).await? {
        Verification::Complete(user) => finish(&app, &session, user, target, &headers).await,
        Verification::Pending { token, hint } => {
            app.sessions.ensure_current(&session).await?;
            let alias = secret();
            *pending = Some(Pending {
                alias: digest(&alias),
                token,
                expires: Instant::now() + Duration::from_secs(300),
                target,
            });
            Ok((
                StatusCode::ACCEPTED,
                Json(json!({
                    "requires_2fa":true, "temp_token":alias, "user_email_masked":hint
                })),
            )
                .into_response())
        }
    }
}

async fn second_factor(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    path: Option<Path<String>>,
    body: Result<Json<Otp>, JsonRejection>,
) -> Result<Response, Reject> {
    let session = app.sessions.authorize(&headers).await?;
    let mut pending = session.pending.try_lock().map_err(|_| BUSY)?;
    app.sessions.ensure_current(&session).await?;
    app.limits.check(peer.ip(), Action::SecondFactor)?;
    let Json(input) = body.map_err(|_| INVALID)?;
    let challenge = pending.as_ref().ok_or(GONE)?;
    let id = path.as_ref().map(|Path(value)| value.as_str());
    if challenge.alias != digest(&input.temp_token)
        || challenge.expires <= Instant::now()
        || challenge.target.as_ref().map(|target| target.id.as_str()) != id
    {
        return Err(GONE);
    }
    let user = app
        .identity
        .verify_otp(&challenge.token, &input.totp_code)
        .await?;
    let verified = pending.take().ok_or(GONE)?;
    finish(&app, &session, user, verified.target, &headers).await
}

async fn logout(State(app): State<App>, headers: HeaderMap) -> Result<Response, Reject> {
    let session = app.sessions.authorize(&headers).await?;
    let _mutation = session.pending.try_lock().map_err(|_| BUSY)?;
    let cookie = app.sessions.logout(&session).await?;
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}
