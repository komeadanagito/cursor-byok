//! Serves cookie-free Bearer-authenticated account, approval, and SSE APIs for the mobile app.
mod registrations;

use std::{
    collections::HashMap,
    convert::Infallible,
    net::SocketAddr,
    time::{Duration, Instant},
};

use axum::{
    extract::{rejection::JsonRejection, ConnectInfo, Path, State},
    http::{HeaderMap, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{delete, get, post, put},
    Json, Router,
};
use futures_util::stream::{self, Stream};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    cloud::{
        devices::{sanitize_mobile_name, ClientPlatform},
        Pending, BUSY, GONE, INVALID,
    },
    environments::{digest, secret, Binding, Hash},
    host_requests,
    identity::{Credentials, Password, Principal, Verification},
    limits::Action,
    App, Reject,
};

struct LoginChallenge {
    token: String,
    platform: ClientPlatform,
    device_name: String,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct MobileChallenges {
    entries: Mutex<HashMap<Hash, LoginChallenge>>,
}

impl MobileChallenges {
    fn insert(
        &self,
        token: String,
        platform: ClientPlatform,
        device_name: String,
    ) -> Result<String, Reject> {
        let now = Instant::now();
        let mut entries = self.entries.lock();
        entries.retain(|_, item| item.expires > now);
        if entries.len() >= 1024 {
            return Err(Reject::LIMITED);
        }
        let alias = secret();
        entries.insert(
            digest(&alias),
            LoginChallenge {
                token,
                platform,
                device_name,
                expires: now + Duration::from_secs(300),
            },
        );
        Ok(alias)
    }

    fn take(&self, alias: &str) -> Result<LoginChallenge, Reject> {
        let key = digest(alias);
        let mut entries = self.entries.lock();
        let Some(challenge) = entries.remove(&key) else {
            return Err(GONE);
        };
        if challenge.expires <= Instant::now() {
            return Err(GONE);
        }
        Ok(challenge)
    }

    fn restore(&self, alias: &str, challenge: LoginChallenge) {
        if challenge.expires > Instant::now() {
            self.entries.lock().insert(digest(alias), challenge);
        }
    }
}

#[derive(Deserialize)]
struct MobileLoginInput {
    email: String,
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    platform: Option<String>,
    #[serde(flatten)]
    proof: Password,
}

#[derive(Deserialize)]
struct MobileOtpInput {
    temp_token: String,
    totp_code: String,
}

#[derive(Deserialize)]
struct UnlinkPasswordInput {
    #[serde(flatten)]
    proof: Password,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostRequestDecision {
    host_key_thumbprint: Option<String>,
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/mobile/login", post(login))
        .route("/api/mobile/login/2fa", post(login_2fa))
        .route("/api/mobile/session", get(session))
        .route("/api/mobile/logout", post(logout))
        .route("/api/mobile/devices/{id}/logout", post(logout_device))
        .route("/api/mobile/environments/{id}/unlink", post(unlink))
        .route("/api/mobile/environments/{id}/unlink/2fa", post(unlink_2fa))
        .route("/api/mobile/host-requests", get(list_host_requests))
        .route(
            "/api/mobile/host-requests/{id}/{action}",
            post(decide_host_request),
        )
        .route(
            "/api/mobile/push/device",
            put(registrations::register_device),
        )
        .route(
            "/api/mobile/push/device",
            delete(registrations::unregister_device),
        )
        .route(
            "/api/mobile/push/live-activity",
            put(registrations::register_live_activity),
        )
        .route("/api/mobile/activity", get(registrations::snapshot))
        .route("/api/mobile/events", get(events))
}

fn parse_platform(raw: Option<&str>) -> ClientPlatform {
    match raw.map(str::trim) {
        Some("ios") => ClientPlatform::Ios,
        _ => ClientPlatform::Android,
    }
}

async fn session_body(app: &App, session: &crate::cloud::Session) -> Result<Value, Reject> {
    let user = session.user.as_ref().ok_or(Reject::UNAUTHORIZED)?;
    let environments = app
        .directory
        .lock()
        .await
        .discover(app, &user.account)
        .await?;
    let devices = app.sessions.devices(session).await?;
    Ok(json!({
        "session_id": session.device_id,
        "account_hash": hex::encode(user.account),
        "user": { "email": user.email },
        "environments": environments,
        "devices": devices,
    }))
}

async fn login(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    body: Result<Json<MobileLoginInput>, JsonRejection>,
) -> Result<Response, Reject> {
    app.limits.check(peer.ip(), Action::Login)?;
    let Json(input) = body.map_err(|_| INVALID)?;
    let platform = parse_platform(input.platform.as_deref());
    let device_name = sanitize_mobile_name(input.device_name.as_deref(), platform);
    let credentials = Credentials {
        email: input.email,
        proof: input.proof,
    };
    match app.identity.password(credentials).await? {
        Verification::Complete(user) => {
            let (session, token) = app
                .sessions
                .issue_mobile(user, platform, device_name)
                .await?;
            let mut payload = session_body(&app, &session).await?;
            payload["token"] = json!(token);
            Ok(Json(payload).into_response())
        }
        Verification::Pending { token, hint } => {
            let alias = app.mobile_challenges.insert(token, platform, device_name)?;
            Ok((
                StatusCode::ACCEPTED,
                Json(json!({
                    "requires_2fa": true,
                    "temp_token": alias,
                    "user_email_masked": hint,
                })),
            )
                .into_response())
        }
    }
}

async fn login_2fa(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    body: Result<Json<MobileOtpInput>, JsonRejection>,
) -> Result<Response, Reject> {
    app.limits.check(peer.ip(), Action::SecondFactor)?;
    let Json(input) = body.map_err(|_| INVALID)?;
    let challenge = app.mobile_challenges.take(&input.temp_token)?;
    match app
        .identity
        .verify_otp(&challenge.token, &input.totp_code)
        .await
    {
        Ok(user) => {
            let (session, token) = app
                .sessions
                .issue_mobile(user, challenge.platform, challenge.device_name)
                .await?;
            let mut payload = session_body(&app, &session).await?;
            payload["token"] = json!(token);
            Ok(Json(payload).into_response())
        }
        Err(err) => {
            app.mobile_challenges.restore(&input.temp_token, challenge);
            Err(err)
        }
    }
}

async fn session(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<Value>, Reject> {
    app.limits.check(peer.ip(), Action::Session)?;
    let session = app.sessions.authorize_mobile(&headers).await?;
    Ok(Json(session_body(&app, &session).await?))
}

async fn logout(State(app): State<App>, headers: HeaderMap) -> Result<StatusCode, Reject> {
    let session = app.sessions.authorize_mobile(&headers).await?;
    let _mutation = session.pending.try_lock().map_err(|_| BUSY)?;
    app.sessions.logout(&session).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn logout_device(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, Reject> {
    app.limits.check(peer.ip(), Action::Session)?;
    let actor = app.sessions.authorize_mobile(&headers).await?;
    app.sessions.logout_device(&actor, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn commit_unlink(
    app: &App,
    session: &crate::cloud::Session,
    user: Principal,
    target: Binding,
) -> Result<Response, Reject> {
    app.sessions.ensure_current(session).await?;
    if !session
        .user
        .as_ref()
        .is_some_and(|old| old.account == user.account)
    {
        return Err(Reject::UNAUTHORIZED);
    }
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
    Ok(Json(session_body(app, session).await?).into_response())
}

async fn unlink(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<UnlinkPasswordInput>, JsonRejection>,
) -> Result<Response, Reject> {
    let session = app.sessions.authorize_mobile(&headers).await?;
    let mut pending = session.pending.try_lock().map_err(|_| BUSY)?;
    app.sessions.ensure_current(&session).await?;
    app.limits.check(peer.ip(), Action::Login)?;
    let Json(input) = body.map_err(|_| INVALID)?;
    let user = session.user.as_ref().ok_or(Reject::UNAUTHORIZED)?;
    let binding = app.directory.lock().await.binding(user.account, id).await?;
    *pending = None;
    let proof = Credentials {
        email: user.email.clone(),
        proof: input.proof,
    };
    match app.identity.password(proof).await? {
        Verification::Complete(verified) => commit_unlink(&app, &session, verified, binding).await,
        Verification::Pending { token, hint } => {
            app.sessions.ensure_current(&session).await?;
            let alias = secret();
            *pending = Some(Pending {
                alias: digest(&alias),
                token,
                expires: Instant::now() + Duration::from_secs(300),
                target: Some(binding),
            });
            Ok((
                StatusCode::ACCEPTED,
                Json(json!({
                    "requires_2fa": true,
                    "temp_token": alias,
                    "user_email_masked": hint,
                })),
            )
                .into_response())
        }
    }
}

async fn unlink_2fa(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<MobileOtpInput>, JsonRejection>,
) -> Result<Response, Reject> {
    let session = app.sessions.authorize_mobile(&headers).await?;
    let mut pending = session.pending.try_lock().map_err(|_| BUSY)?;
    app.sessions.ensure_current(&session).await?;
    app.limits.check(peer.ip(), Action::SecondFactor)?;
    let Json(input) = body.map_err(|_| INVALID)?;
    let challenge = pending.as_ref().ok_or(GONE)?;
    if challenge.alias != digest(&input.temp_token)
        || challenge.expires <= Instant::now()
        || challenge.target.as_ref().map(|t| t.id.as_str()) != Some(id.as_str())
    {
        return Err(GONE);
    }
    let user = app
        .identity
        .verify_otp(&challenge.token, &input.totp_code)
        .await?;
    let verified = pending.take().ok_or(GONE)?;
    let target = verified.target.ok_or(GONE)?;
    commit_unlink(&app, &session, user, target).await
}

async fn list_host_requests(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<Value>, Reject> {
    app.limits.check(peer.ip(), Action::Session)?;
    let session = app.sessions.authorize_mobile(&headers).await?;
    let user = session.user.as_ref().ok_or(Reject::UNAUTHORIZED)?;
    let mut directory = app.directory.lock().await;
    app.sessions.ensure_current(&session).await?;
    host_requests::list(&mut directory.db, app.identity.issuer(), user)
        .await
        .map(Json)
}

async fn decide_host_request(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((id, action)): Path<(String, String)>,
    body: Result<Json<HostRequestDecision>, JsonRejection>,
) -> Result<Json<Value>, Reject> {
    let session = app.sessions.authorize_mobile(&headers).await?;
    let _mutation = session.pending.try_lock().map_err(|_| BUSY)?;
    let user = session.user.as_ref().ok_or(Reject::UNAUTHORIZED)?;
    app.limits.check(peer.ip(), Action::HostDecision)?;
    let Json(decision) = body.map_err(|_| INVALID)?;
    let key = match action.as_str() {
        "approve" => Some(decision.host_key_thumbprint.as_deref().ok_or(INVALID)?),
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

/// Lightweight SSE stream carrying T3-shaped Android activity payloads for no-GMS keep-alive.
async fn events(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, Reject> {
    app.limits.check(peer.ip(), Action::MobileEvents)?;
    let session = app.sessions.authorize_mobile(&headers).await?;
    let user = session.user.as_ref().ok_or(Reject::UNAUTHORIZED)?;
    let account = user.account;
    let rx = app.agent_activity.subscribe(account);
    let stream = stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(evt) => {
                    let data = serde_json::to_string(&evt.data).unwrap_or_else(|_| "{}".into());
                    let event = Event::default().event("agent_activity").data(data);
                    return Some((Ok(event), rx));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(25))))
}
