//! Serves QueryOne's self-hosted environment registry, browser gateway, and mobile push relay.
mod agent_activity;
mod browser;
mod cloud;
mod environments;
mod host_requests;
mod identity;
mod limits;
mod mobile;
mod tunnel;
mod wire;

use std::{error::Error, net::IpAddr, path::Path, sync::Arc};

use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    middleware::{from_fn_with_state, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::json;
use tokio::sync::Mutex;
use url::{Host, Url};

use agent_activity::apns::ApnsConfig;
pub use agent_activity::fcm::FcmServiceAccount;

type SetupError = Box<dyn Error + Send + Sync>;
type App = Arc<Relay>;

#[derive(Clone, Default)]
pub struct RelayPushOptions {
    pub fcm: Option<FcmOptions>,
    pub apns: Option<ApnsOptions>,
}

#[derive(Clone)]
pub struct FcmOptions {
    pub project_id: String,
    pub client_email: String,
    pub private_key: String,
    pub token_url_override: Option<String>,
    pub send_url_override: Option<String>,
}

#[derive(Clone)]
pub struct ApnsOptions {
    pub key_id: String,
    pub team_id: String,
    pub default_bundle_id: String,
    pub default_sandbox: bool,
    pub key_pem: String,
    pub host_override: Option<String>,
}

struct Relay {
    origin: String,
    authority: String,
    identity: identity::Identity,
    sessions: cloud::Sessions,
    mobile_challenges: mobile::MobileChallenges,
    agent_activity: agent_activity::AgentActivity,
    directory: Mutex<environments::Directory>,
    limits: limits::Limits,
}

impl Relay {
    fn machine_url(&self, id: &str) -> String {
        format!("{}/m/{id}", self.origin)
    }
}

#[derive(Debug)]
struct Reject(StatusCode, &'static str);

impl Reject {
    const UNAUTHORIZED: Self = Self(StatusCode::UNAUTHORIZED, "invalid or revoked credential");
    const FORBIDDEN: Self = Self(
        StatusCode::FORBIDDEN,
        "origin does not match the public relay",
    );
    const LIMITED: Self = Self(StatusCode::TOO_MANY_REQUESTS, "relay request limit reached");
    const UPSTREAM: Self = Self(StatusCode::BAD_GATEWAY, "invalid QueryOne login response");
    const OFFLINE: Self = Self(StatusCode::SERVICE_UNAVAILABLE, "environment unavailable");
}

impl IntoResponse for Reject {
    fn into_response(self) -> Response {
        let mut response = (self.0, Json(json!({"error":self.1}))).into_response();
        if self.0 == StatusCode::TOO_MANY_REQUESTS {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
        }
        response
    }
}

impl From<sqlx::Error> for Reject {
    fn from(error: sqlx::Error) -> Self {
        eprintln!("relay database operation failed: {error}");
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "relay database operation failed",
        )
    }
}

fn single(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn bearer(headers: &HeaderMap) -> Result<&str, Reject> {
    single(headers, header::AUTHORIZATION)
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| !value.is_empty() && !value.contains(char::is_whitespace))
        .ok_or(Reject::UNAUTHORIZED)
}

// T3 shared/relayUrl.ts. Plain HTTP is confined to local development.
fn trusted_origin(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    let loopback = match url.host()? {
        Host::Domain(name) => name == "localhost",
        Host::Ipv4(ip) => IpAddr::V4(ip).is_loopback(),
        Host::Ipv6(ip) => IpAddr::V6(ip).is_loopback(),
    };
    (matches!(url.scheme(), "https") || (url.scheme() == "http" && loopback))
        .then_some(url)
        .filter(|url| {
            url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && url.path() == "/"
        })
}

fn is_mobile_path(path: &str) -> bool {
    path.starts_with("/api/mobile/") || path.starts_with("/mobile/m/")
}

fn allowed_mobile_origin(origin: &str, public_origin: &str) -> bool {
    origin == public_origin
        || matches!(
            origin,
            "https://app.queryone.local"
                | "https://localhost"
                | "http://localhost"
                | "capacitor://localhost"
                | "ionic://localhost"
        )
}

fn apply_mobile_cors(headers: &mut HeaderMap, origin: Option<&str>) {
    if let Some(origin) = origin {
        if let Ok(value) = HeaderValue::from_str(origin) {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
            headers.insert(header::VARY, HeaderValue::from_static("origin"));
        }
    }
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("authorization, content-type"),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("86400"),
    );
}

async fn boundary(State(app): State<App>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let path = request.uri().path().to_owned();
    let same_host =
        single(headers, header::HOST).is_some_and(|host| host.eq_ignore_ascii_case(&app.authority));

    if is_mobile_path(&path) {
        let origin = single(headers, header::ORIGIN).map(str::to_owned);
        let origin_ok = match (headers.contains_key(header::ORIGIN), origin.as_deref()) {
            (false, _) => true,
            (true, Some(value)) => allowed_mobile_origin(value, &app.origin),
            (true, None) => false,
        };
        let mut response = if !same_host || !origin_ok {
            Reject::FORBIDDEN.into_response()
        } else if request.method() == Method::OPTIONS {
            StatusCode::NO_CONTENT.into_response()
        } else {
            next.run(request).await
        };
        if same_host && origin_ok {
            apply_mobile_cors(response.headers_mut(), origin.as_deref());
        }
        let resp_headers = response.headers_mut();
        resp_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        resp_headers.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
        resp_headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        return response;
    }

    let same_origin = !headers.contains_key(header::ORIGIN)
        || single(headers, header::ORIGIN) == Some(&app.origin);
    let same_site = !headers.contains_key("sec-fetch-site")
        || matches!(
            headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()),
            Some("same-origin" | "none")
        )
        || !path.contains("/api/") && !path.starts_with("/v1/client/") && !path.ends_with("/ws");
    let mut response = if same_host && same_origin && same_site {
        next.run(request).await
    } else {
        Reject::FORBIDDEN.into_response()
    };
    let resp_headers = response.headers_mut();
    resp_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp_headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp_headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp_headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    resp_headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(
            "default-src 'none'; base-uri 'none'; frame-ancestors 'none'; sandbox",
        ));
    response
}

pub async fn router(origin: &str, auth: &str, directory: &Path) -> Result<Router, SetupError> {
    router_with_push(origin, auth, directory, RelayPushOptions::default()).await
}

pub async fn router_with_push(
    origin: &str,
    auth: &str,
    directory: &Path,
    push: RelayPushOptions,
) -> Result<Router, SetupError> {
    let public = trusted_origin(origin)
        .ok_or("QUERYONE_RELAY_PUBLIC_URL must be an HTTPS origin or loopback HTTP origin")?;
    let auth = trusted_origin(auth)
        .ok_or("QUERYONE_RELAY_AUTH_URL must be an HTTPS origin or loopback HTTP origin")?;
    let (dir, pool) = environments::Directory::open(directory).await?;
    let sessions =
        cloud::Sessions::open(directory, pool.clone(), public.scheme() == "https").await?;
    let push_cfg = agent_activity::PushConfig {
        fcm: push.fcm.as_ref().map(|f| FcmServiceAccount {
            project_id: f.project_id.clone(),
            client_email: f.client_email.clone(),
            private_key: f.private_key.clone(),
        }),
        fcm_token_url: push.fcm.as_ref().and_then(|f| f.token_url_override.clone()),
        fcm_send_url: push.fcm.as_ref().and_then(|f| f.send_url_override.clone()),
        apns: push.apns.map(|a| ApnsConfig {
            key_id: a.key_id,
            team_id: a.team_id,
            default_bundle_id: a.default_bundle_id,
            default_sandbox: a.default_sandbox,
            key_pem: a.key_pem,
            host_override: a.host_override,
        }),
    };
    let agent_activity = agent_activity::AgentActivity::start(pool, push_cfg)?;
    let app = Arc::new(Relay {
        origin: public.origin().ascii_serialization(),
        authority: public[url::Position::BeforeHost..url::Position::AfterPort].to_owned(),
        identity: identity::Identity::new(auth.origin().ascii_serialization())?,
        sessions,
        mobile_challenges: mobile::MobileChallenges::default(),
        agent_activity,
        directory: Mutex::new(dir),
        limits: limits::Limits::default(),
    });
    Ok(Router::new()
        .route("/health", get(|| async { Json(json!({"ok":true})) }))
        .route("/auth/device-login", post(identity::login))
        .route("/auth/device-login/2fa", post(identity::second_factor))
        .route("/auth/device-logout", post(environments::logout))
        .route("/api/environments", get(environments::list))
        .route("/tunnel/connect", get(tunnel::connect))
        .merge(browser::routes())
        .merge(cloud::routes())
        .merge(mobile::routes())
        .merge(host_requests::routes())
        .merge(queryone_remote_client::cloud())
        .layer(DefaultBodyLimit::max(32 * 1024))
        .layer(from_fn_with_state(app.clone(), boundary))
        .with_state(app))
}
