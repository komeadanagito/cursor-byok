//! Classifies relay failures and schedules reconnects without replaying rejected credentials.
use std::time::Duration;

use axum::http::{header, HeaderMap, StatusCode};

use super::{Cause, Phase};

#[derive(Debug)]
pub(super) struct Failure {
    pub revoke_binding: bool,
    pub phase: Phase,
    pub cause: Cause,
    pub message: &'static str,
    pub retry_after: Option<Duration>,
}

impl Failure {
    pub fn failed(message: &'static str) -> Self {
        Self {
            revoke_binding: false,
            phase: Phase::Failed,
            cause: Cause::UnexpectedResponse,
            message,
            retry_after: None,
        }
    }

    pub fn rejected() -> Self {
        Self {
            revoke_binding: false,
            phase: Phase::Rejected,
            cause: Cause::Unauthorized,
            message: "web tunnel credentials were rejected, please sign in again",
            retry_after: None,
        }
    }

    pub fn revoked() -> Self {
        Self {
            revoke_binding: true,
            ..Self::rejected()
        }
    }

    pub fn disconnected(cause: Cause, message: &'static str) -> Self {
        Self {
            revoke_binding: false,
            phase: Phase::Retrying,
            cause,
            message,
            retry_after: None,
        }
    }

    // QueryOne accepts a bound bearer only. An expired T3 link proof is never sent here.
    pub fn http(status: StatusCode, headers: &HeaderMap) -> Self {
        match status.as_u16() {
            401 | 403 => Self::rejected(),
            408 | 429 | 500..=599 => {
                let (cause, message) = match status.as_u16() {
                    408 | 504 => (Cause::Timeout, "web tunnel relay request timed out"),
                    429 => (
                        Cause::EdgeUnreachable,
                        "web tunnel relay rate limit reached",
                    ),
                    _ => (Cause::EdgeUnreachable, "web tunnel relay is unavailable"),
                };
                let retry_after = headers
                    .get(header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| parse_retry_after(v, chrono::Utc::now().timestamp_millis()));
                Self {
                    retry_after,
                    ..Self::disconnected(cause, message)
                }
            }
            _ => Self::failed("web tunnel relay refused the request"),
        }
    }
}

// T3 cloud/relayResponse.ts accepts both RFC 9110 forms and caps delays at 15 minutes.
pub(super) fn parse_retry_after(raw: &str, now_ms: i64) -> Option<Duration> {
    let raw = raw.trim();
    let millis = if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) {
        raw.parse::<i64>().unwrap_or(i64::MAX).saturating_mul(1000)
    } else {
        chrono::DateTime::parse_from_rfc2822(raw)
            .ok()?
            .timestamp_millis()
            .saturating_sub(now_ms)
    };
    (millis > 0).then(|| Duration::from_millis(millis.min(900_000) as u64))
}

// T3 connection/supervisor.ts retryDelayMs, with managedTunnelStartup.ts's relay lower bound.
pub(super) fn delay(attempt: u32, random: f64, retry_after: Option<Duration>) -> Duration {
    let ceiling = (1_000u64 << attempt.min(9)).min(300_000);
    let jittered = (ceiling as f64 / 2.0 * (1.0 + random)).round();
    Duration::from_millis(jittered as u64).max(retry_after.unwrap_or_default())
}

pub(super) fn next_attempt(attempt: u32, connected: Option<Duration>) -> u32 {
    if connected.is_some_and(|uptime| uptime >= Duration::from_secs(30)) {
        1
    } else {
        attempt.saturating_add(1)
    }
}
