//! Projects account logins as browser devices without publishing any session credentials.

use std::net::SocketAddr;

use axum::{
    extract::{ConnectInfo, Path, State},
    http::{header, HeaderMap, StatusCode},
};
use serde::Serialize;

use crate::{limits::Action, single, App, Reject};

// T3 contracts/relay.ts RelayClientDeviceRecord exposes a device label and public ID.
// Browser logins have neither mobile push registrations nor host pairing credentials.
#[derive(Serialize)]
pub(super) struct Device {
    pub id: String,
    pub name: String,
    pub current: bool,
    pub issued_at_ms: u128,
    pub expires_at_ms: u128,
}

// Never store user-controlled UA text, versions or model strings in a cross-device label.
pub(super) fn label(headers: &HeaderMap) -> String {
    let agent = single(headers, header::USER_AGENT).unwrap_or_default();
    let browser = if ["Edg/", "EdgA/", "EdgiOS/"]
        .iter()
        .any(|key| agent.contains(key))
    {
        "Edge"
    } else if agent.contains("Firefox/") || agent.contains("FxiOS/") {
        "Firefox"
    } else if agent.contains("Chrome/") || agent.contains("CriOS/") {
        "Chrome"
    } else if agent.contains("Safari/") {
        "Safari"
    } else {
        "Browser"
    };
    let platform = if agent.contains("iPhone") || agent.contains("iPad") || agent.contains("iPod") {
        "iOS"
    } else if agent.contains("Android") {
        "Android"
    } else if agent.contains("Macintosh") {
        "macOS"
    } else if agent.contains("Windows") {
        "Windows"
    } else if agent.contains("Linux") {
        "Linux"
    } else {
        return browser.to_owned();
    };
    format!("{browser} · {platform}")
}

pub(super) async fn logout(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, Reject> {
    let actor = app.sessions.authorize(&headers)?;
    app.limits.check(peer.ip(), Action::Session)?;
    app.sessions.logout_device(&actor, &id)?;
    // Expiring this response's cookie would sign out the requester instead of the target.
    Ok(StatusCode::NO_CONTENT)
}
