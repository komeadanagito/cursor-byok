//! Verifies QueryOne identities for browser sessions and independent host credentials.
use std::{
    collections::HashMap,
    net::SocketAddr,
    time::{Duration, Instant},
};

use axum::{
    extract::{ConnectInfo, State},
    http::StatusCode,
    Json,
};
use parking_lot::Mutex;
use reqwest::redirect::Policy;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    environments::{digest, secret, Hash},
    limits::Action,
    App, Reject, SetupError,
};

const BAD_MACHINE: Reject = Reject(
    StatusCode::BAD_REQUEST,
    "client_key or machine_name is invalid",
);
const INVALID_LOGIN: Reject = Reject(StatusCode::BAD_REQUEST, "invalid QueryOne login fields");

pub(crate) struct Identity {
    origin: String,
    client: reqwest::Client,
    pending: Mutex<HashMap<Hash, Challenge>>,
}

struct Challenge {
    host: Hash,
    expires: Instant,
    upstream_token: String,
}

#[derive(Deserialize)]
pub(crate) struct Login {
    client_key: String,
    machine_name: String,
    #[serde(flatten)]
    credentials: Credentials,
}

#[derive(Deserialize)]
pub(crate) struct Credentials {
    pub email: String,
    #[serde(flatten)]
    pub proof: Password,
}

#[derive(Deserialize)]
pub(crate) struct Password {
    password: String,
    turnstile_token: Option<String>,
    tencent_captcha_ticket: Option<String>,
    tencent_captcha_randstr: Option<String>,
}

pub(crate) struct Principal {
    pub account: Hash,
    pub email: String,
}

pub(crate) enum Verification {
    Complete(Principal),
    Pending { token: String, hint: String },
}

#[derive(Deserialize)]
pub(crate) struct SecondFactor {
    client_key: String,
    machine_name: String,
    temp_token: String,
    totp_code: String,
}

#[derive(Deserialize)]
struct Envelope {
    code: i64,
    data: AuthData,
}

#[derive(Deserialize)]
struct AuthData {
    #[serde(default)]
    requires_2fa: bool,
    temp_token: Option<String>,
    user_email_masked: Option<String>,
    token_type: Option<String>,
    access_token: Option<String>,
    user: Option<User>,
}

#[derive(Deserialize)]
struct User {
    id: i64,
    email: String,
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 128 && !name.contains(char::is_control)
}

pub(crate) fn host_hash(key: &str, name: &str) -> Result<Hash, Reject> {
    if !valid_name(name) || key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(BAD_MACHINE);
    }
    Ok(digest(&key.to_ascii_lowercase()))
}

impl Identity {
    pub(crate) fn new(origin: String) -> Result<Self, SetupError> {
        Ok(Self {
            origin,
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(12))
                .build()?,
            pending: Mutex::default(),
        })
    }

    pub(crate) fn issuer(&self) -> Hash {
        digest(&self.origin)
    }

    // A data directory may outlive its login service. Its bearers must not cross issuers.
    pub(crate) fn credential(&self, token: &str) -> Hash {
        digest(&format!("{}:bearer:{token}", self.origin))
    }

    async fn authenticate(&self, suffix: &str, body: Value) -> Result<AuthData, Reject> {
        let url = format!("{}/api/v1/auth/login{suffix}", self.origin);
        let mut reply = self
            .client
            .post(url)
            .json(&body)
            .send()
            .await
            .map_err(|_| Reject::UPSTREAM)?;
        if !reply.status().is_success() {
            return Err(match reply.status() {
                StatusCode::TOO_MANY_REQUESTS => Reject::LIMITED,
                s if s.is_client_error() => Reject::UNAUTHORIZED,
                _ => Reject::UPSTREAM,
            });
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = reply.chunk().await.map_err(|_| Reject::UPSTREAM)? {
            if bytes.len() + chunk.len() > 256 * 1024 {
                return Err(Reject::UPSTREAM);
            }
            bytes.extend_from_slice(&chunk);
        }
        let result: Envelope = serde_json::from_slice(&bytes).map_err(|_| Reject::UPSTREAM)?;
        if result.code != 0 {
            return Err(Reject::UNAUTHORIZED);
        }
        Ok(result.data)
    }

    fn principal(&self, data: AuthData) -> Result<Principal, Reject> {
        if data.requires_2fa
            || data.token_type.as_deref() != Some("Bearer")
            || data.access_token.is_none_or(|s| s.trim().is_empty())
        {
            return Err(Reject::UPSTREAM);
        }
        let user = data
            .user
            .filter(|user| user.id > 0 && !user.email.trim().is_empty())
            .ok_or(Reject::UPSTREAM)?;
        // Matching user numbers from two independent authorities must never share a catalog.
        Ok(Principal {
            account: digest(&format!("{}:{}", self.origin, user.id)),
            email: user.email,
        })
    }

    pub(crate) async fn password(&self, input: Credentials) -> Result<Verification, Reject> {
        let proof = input.proof;
        if input.email.trim().is_empty() || proof.password.is_empty() {
            return Err(INVALID_LOGIN);
        }
        let mut body = json!({"email": input.email.trim(), "password": proof.password});
        for (field, value) in [
            ("turnstile_token", proof.turnstile_token),
            ("tencent_captcha_ticket", proof.tencent_captcha_ticket),
            ("tencent_captcha_randstr", proof.tencent_captcha_randstr),
        ] {
            if let Some(value) = value {
                body[field] = Value::String(value);
            }
        }
        let data = self.authenticate("", body).await?;
        if data.requires_2fa {
            let token = data
                .temp_token
                .filter(|s| !s.trim().is_empty())
                .ok_or(Reject::UPSTREAM)?;
            return Ok(Verification::Pending {
                token,
                hint: data.user_email_masked.unwrap_or_default(),
            });
        }
        self.principal(data).map(Verification::Complete)
    }

    pub(crate) async fn verify_otp(&self, token: &str, code: &str) -> Result<Principal, Reject> {
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(INVALID_LOGIN);
        }
        let data = self
            .authenticate("/2fa", json!({"temp_token":token,"totp_code":code}))
            .await?;
        self.principal(data)
    }

    fn remember(&self, host: Hash, challenge: String) -> Result<String, Reject> {
        let now = Instant::now();
        let mut pending = self.pending.lock();
        pending.retain(|_, entry| entry.expires > now);
        if pending.len() >= 1024 {
            return Err(Reject::LIMITED);
        }
        let alias = secret();
        pending.insert(
            digest(&alias),
            Challenge {
                host,
                expires: now + Duration::from_secs(300),
                upstream_token: challenge,
            },
        );
        Ok(alias)
    }

    fn take(&self, host: Hash, alias: Hash) -> Result<Challenge, Reject> {
        let mut pending = self.pending.lock();
        if !pending
            .get(&alias)
            .is_some_and(|entry| entry.host == host && entry.expires > Instant::now())
        {
            return Err(Reject::UNAUTHORIZED);
        }
        pending.remove(&alias).ok_or(Reject::UNAUTHORIZED)
    }
}

async fn bind(app: &App, user: Principal, host: Hash, name: &str) -> Result<Json<Value>, Reject> {
    let token = secret();
    let id = app
        .directory
        .lock()
        .await
        .bind(
            user.account,
            host,
            name.trim(),
            app.identity.credential(&token),
        )
        .await?;
    Ok(Json(
        json!({"machine_id":id,"token":token,"email":user.email,"url":app.machine_url(&id)}),
    ))
}

pub(crate) async fn login(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(input): Json<Login>,
) -> Result<Json<Value>, Reject> {
    app.limits.check(peer.ip(), Action::Login)?;
    let host = host_hash(&input.client_key, &input.machine_name)?;
    match app.identity.password(input.credentials).await? {
        Verification::Complete(user) => bind(&app, user, host, &input.machine_name).await,
        Verification::Pending { token, hint } => {
            let alias = app.identity.remember(host, token)?;
            Ok(Json(json!({
                "requires_2fa": true, "temp_token": alias, "user_email_masked": hint
            })))
        }
    }
}

pub(crate) async fn second_factor(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(input): Json<SecondFactor>,
) -> Result<Json<Value>, Reject> {
    app.limits.check(peer.ip(), Action::SecondFactor)?;
    let host = host_hash(&input.client_key, &input.machine_name)?;
    let alias = digest(&input.temp_token);
    // Claim before awaiting the authority. A second in-flight verifier cannot bind twice.
    let challenge = app.identity.take(host, alias)?;
    let result = app
        .identity
        .verify_otp(&challenge.upstream_token, &input.totp_code)
        .await;
    match result {
        Ok(data) => bind(&app, data, host, &input.machine_name).await,
        Err(error) => {
            if challenge.expires > Instant::now() {
                app.identity.pending.lock().insert(alias, challenge);
            }
            Err(error)
        }
    }
}
