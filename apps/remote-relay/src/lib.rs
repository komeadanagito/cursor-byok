//! Serves QueryOne's self-hosted environment registry and browser gateway.
mod activity;
mod browser;
mod cloud;
mod environments;
mod host_requests;
mod identity;
mod limits;
mod tunnel;
mod wire;

use std::{error::Error, net::IpAddr, path::Path, sync::Arc};

use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    middleware::{from_fn_with_state, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::json;
use tokio::sync::Mutex;
use url::{Host, Url};

type SetupError = Box<dyn Error + Send + Sync>;
type App = Arc<Relay>;

struct Relay {
    origin: String,
    authority: String,
    identity: identity::Identity,
    sessions: cloud::Sessions,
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

async fn boundary(State(app): State<App>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let same_host =
        single(headers, header::HOST).is_some_and(|host| host.eq_ignore_ascii_case(&app.authority));
    let same_origin = !headers.contains_key(header::ORIGIN)
        || single(headers, header::ORIGIN) == Some(&app.origin);
    let same_site = !headers.contains_key("sec-fetch-site")
        || matches!(
            headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()),
            Some("same-origin" | "none")
        )
        || !request.uri().path().contains("/api/")
            && !request.uri().path().starts_with("/v1/client/")
            && !request.uri().path().ends_with("/ws");
    let mut response = if same_host && same_origin && same_site {
        next.run(request).await
    } else {
        Reject::FORBIDDEN.into_response()
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(
            "default-src 'none'; base-uri 'none'; frame-ancestors 'none'; sandbox",
        ));
    response
}

pub async fn router(origin: &str, auth: &str, directory: &Path) -> Result<Router, SetupError> {
    let public = trusted_origin(origin)
        .ok_or("QUERYONE_RELAY_PUBLIC_URL must be an HTTPS origin or loopback HTTP origin")?;
    let auth = trusted_origin(auth)
        .ok_or("QUERYONE_RELAY_AUTH_URL must be an HTTPS origin or loopback HTTP origin")?;
    let app = Arc::new(Relay {
        origin: public.origin().ascii_serialization(),
        authority: public[url::Position::BeforeHost..url::Position::AfterPort].to_owned(),
        identity: identity::Identity::new(auth.origin().ascii_serialization())?,
        sessions: cloud::Sessions::new(public.scheme() == "https"),
        directory: Mutex::new(environments::Directory::open(directory).await?),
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
        .merge(host_requests::routes())
        .merge(queryone_remote_client::cloud())
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(from_fn_with_state(app.clone(), boundary))
        .with_state(app))
}
