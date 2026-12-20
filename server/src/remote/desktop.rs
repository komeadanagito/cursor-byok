//! Starts the local Agent workspace on a validated loopback WebSocket, independently of phones.
use super::{web, RemoteControl};
use axum::{
    extract::{Query, State, WebSocketUpgrade},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};

impl RemoteControl {
    pub(crate) fn desktop_router<S: Clone + Send + Sync + 'static>(&self) -> Router<S> {
        queryone_remote_client::assets(true)
            .route("/ws", get(connect))
            .route("/api/file", get(file))
            .with_state(self.clone())
    }
}

fn loopback_host(headers: &HeaderMap) -> Option<&str> {
    let mut hosts = headers.get_all(header::HOST).iter();
    let host = hosts.next()?.to_str().ok()?;
    (hosts.next().is_none()
        && host
            .parse::<std::net::SocketAddr>()
            .is_ok_and(|addr| addr.ip().is_loopback()))
    .then_some(host)
}

pub(super) fn desktop_origin(headers: &HeaderMap) -> bool {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    loopback_host(headers).is_some_and(|host| {
        origins
            .next()
            .is_some_and(|origin| origin == format!("http://{host}").as_str())
            && origins.next().is_none()
    })
}

async fn connect(
    State(remote): State<RemoteControl>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !desktop_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut state = remote.inner.state.lock().await;
    if state.closed {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    web::desktop_connection(upgrade, remote.inner.workspace(&mut state))
}

async fn file(
    State(remote): State<RemoteControl>,
    headers: HeaderMap,
    Query(query): Query<web::FileQuery>,
) -> Response {
    if loopback_host(&headers).is_none()
        || (headers.contains_key(header::ORIGIN) && !desktop_origin(&headers))
        || !headers
            .get("sec-fetch-site")
            .is_some_and(|value| value == "same-origin")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(workspace) = remote.inner.state.lock().await.workspace.clone() else {
        return StatusCode::CONFLICT.into_response();
    };
    let mut response = web::preview(workspace, query).await;
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        "sandbox; default-src 'none'".parse().unwrap(),
    );
    response
}
