//! Projects persistent account logins (browser and mobile) without exposing credentials.

use std::net::SocketAddr;

use axum::{
    extract::{ConnectInfo, Path, State},
    http::{header, HeaderMap, StatusCode},
};
use serde::Serialize;

use crate::{limits::Action, single, App, Reject};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClientKind {
    Browser,
    Mobile,
}

impl ClientKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Mobile => "mobile",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "browser" => Some(Self::Browser),
            "mobile" => Some(Self::Mobile),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClientPlatform {
    Web,
    Android,
    Ios,
}

impl ClientPlatform {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Android => "android",
            Self::Ios => "ios",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "web" => Some(Self::Web),
            "android" => Some(Self::Android),
            "ios" => Some(Self::Ios),
            _ => None,
        }
    }
}

// T3 contracts/relay.ts RelayClientDeviceRecord exposes a device label and public ID.
// Account logins are independent from host pairing credentials.
#[derive(Serialize)]
pub(crate) struct Device {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub platform: &'static str,
    pub current: bool,
    pub issued_at_ms: i64,
}

// Never store user-controlled UA text, versions or model strings in a cross-device label.
pub(crate) fn label(headers: &HeaderMap) -> String {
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

pub(crate) fn sanitize_mobile_name(raw: Option<&str>, platform: ClientPlatform) -> String {
    let cleaned: String = raw
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(40)
        .collect();
    if !cleaned.is_empty() {
        return cleaned;
    }
    match platform {
        ClientPlatform::Android => "QueryOne · Android".to_owned(),
        ClientPlatform::Ios => "QueryOne · iOS".to_owned(),
        ClientPlatform::Web => "QueryOne · Mobile".to_owned(),
    }
}

pub(super) async fn logout(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, Reject> {
    let actor = app.sessions.authorize(&headers).await?;
    app.limits.check(peer.ip(), Action::Session)?;
    app.sessions.logout_device(&actor, &id).await?;
    // Expiring this response's cookie would sign out the requester instead of the target.
    Ok(StatusCode::NO_CONTENT)
}
