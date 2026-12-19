//! Exposes the active Agent workspace only to the loopback management UI.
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
        web::assets(true)
            .route("/ws", get(connect))
            .route("/api/file", get(file))
            .with_state(self.clone())
    }
}

pub(super) fn desktop_origin(headers: &HeaderMap) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    host.parse::<std::net::SocketAddr>()
        .is_ok_and(|addr| addr.ip().is_loopback())
        && headers
            .get(header::ORIGIN)
            .is_some_and(|origin| origin == format!("http://{host}").as_str())
}

async fn connect(
    State(remote): State<RemoteControl>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !desktop_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let state = remote.inner.state.lock().await;
    let Some(active) = &state.active else {
        return StatusCode::CONFLICT.into_response();
    };
    web::desktop_connection(upgrade, active.phones.clone(), active.stop.clone())
}

async fn file(
    State(remote): State<RemoteControl>,
    headers: HeaderMap,
    Query(query): Query<web::FileQuery>,
) -> Response {
    if !headers
        .get("sec-fetch-site")
        .is_some_and(|value| value == "same-origin")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let phones = remote
        .inner
        .state
        .lock()
        .await
        .active
        .as_ref()
        .map(|active| active.phones.clone());
    let Some(phones) = phones else {
        return StatusCode::CONFLICT.into_response();
    };
    let mut response = web::preview(phones, query).await;
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        "sandbox; default-src 'none'".parse().unwrap(),
    );
    response
}
