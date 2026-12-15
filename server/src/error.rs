//! Defines the server-wide error type and error conversions.
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("configuration error: {0}")]
    Config(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("provider error: {0}")]
    Provider(String),
    #[error("provider refusal: {0}")]
    ProviderRefusal(String),
    #[error("store error: {0}")]
    Store(String),
    #[error("run was cancelled")]
    Cancelled,
    #[error("run not found: {0}")]
    RunNotFound(String),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("database migration error: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    #[error(
        "database migration stage '{stage}' timed out after {timeout_seconds} seconds; close other Cursor BYOK processes and try again"
    )]
    MigrationTimeout { stage: String, timeout_seconds: u64 },
    #[error("http error: {}", format_http_error(.0))]
    Http(#[from] reqwest::Error),
    #[error("protobuf decode error: {0}")]
    Decode(#[from] prost::DecodeError),
    #[error("protobuf encode error: {0}")]
    Encode(#[from] prost::EncodeError),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

fn format_http_error(error: &reqwest::Error) -> String {
    use std::error::Error as _;

    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        use crate::cursor::protocol::{connect::cursor_error_detail, proto::aiserver::v1 as ai};

        let status = match self {
            Self::Config(_) | Self::Protocol(_) | Self::Decode(_) | Self::Json(_) => {
                StatusCode::BAD_REQUEST
            }
            Self::RunNotFound(_) => StatusCode::NOT_FOUND,
            Self::Provider(_) | Self::ProviderRefusal(_) | Self::Http(_) => StatusCode::BAD_GATEWAY,
            Self::Cancelled => StatusCode::CONFLICT,
            Self::Store(_)
            | Self::Database(_)
            | Self::Migration(_)
            | Self::MigrationTimeout { .. }
            | Self::Encode(_)
            | Self::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        // 所有回给 UI 的错误统一落日志,否则失败原因只出现在前端提示里。
        tracing::warn!(%status, error = %self, "request failed");
        let message = self.to_string();
        let code = match status {
            StatusCode::BAD_REQUEST => "invalid_argument",
            StatusCode::NOT_FOUND => "not_found",
            StatusCode::CONFLICT => "aborted",
            StatusCode::BAD_GATEWAY => "unavailable",
            _ => "internal",
        };
        let detail = match &self {
            Self::Cancelled => None,
            Self::Config(_) => Some(cursor_error_detail(
                ai::error_details::Error::CustomMessage,
                "Configuration Error",
                message.clone(),
                false,
                true,
            )),
            Self::Protocol(_) | Self::Decode(_) | Self::Json(_) => Some(cursor_error_detail(
                ai::error_details::Error::CustomMessage,
                "Protocol Error",
                message.clone(),
                false,
                true,
            )),
            Self::RunNotFound(_) => Some(cursor_error_detail(
                ai::error_details::Error::CustomMessage,
                "Not Found",
                message.clone(),
                false,
                true,
            )),
            Self::Provider(_) | Self::ProviderRefusal(_) | Self::Http(_) => {
                let refused = matches!(self, Self::ProviderRefusal(_));
                Some(cursor_error_detail(
                    ai::error_details::Error::ProviderError,
                    "Provider Error",
                    message.clone(),
                    !refused,
                    refused,
                ))
            }
            _ => Some(cursor_error_detail(
                ai::error_details::Error::Internal,
                "Internal Error",
                message.clone(),
                false,
                true,
            )),
        };
        let body = match detail {
            Some(detail) => serde_json::json!({
                "code": code,
                "message": message,
                "details": [detail],
            }),
            None => serde_json::json!({ "code": code, "message": message }),
        };
        (status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn http_error_includes_underlying_source_chain() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);

        let err = reqwest::Client::new()
            .get(format!("http://{addr}/test"))
            .send()
            .await
            .unwrap_err();
        let formatted = Error::Http(err).to_string();

        assert!(formatted.starts_with("http error: "), "{formatted}");
        assert!(
            formatted.contains("tcp connect error")
                || formatted.contains("refused")
                || formatted.contains("connect"),
            "expected root cause in formatted http error, got: {formatted}"
        );
    }

    #[tokio::test]
    async fn http_error_response_includes_cursor_error_details_for_non_cancelled_errors() {
        use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
        use prost::Message;

        use crate::cursor::protocol::proto::aiserver::v1 as ai;

        let response =
            Error::Protocol("first BidiAppend message must select a model".into()).into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), 16_384)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["code"], "invalid_argument");
        let details = json["details"]
            .as_array()
            .expect("non-cancelled HTTP error must include Connect details");
        assert_eq!(details.len(), 1);
        assert_eq!(details[0]["type"], "aiserver.v1.ErrorDetails");
        let raw = STANDARD_NO_PAD
            .decode(details[0]["value"].as_str().unwrap())
            .unwrap();
        let decoded = ai::ErrorDetails::decode(raw.as_slice()).unwrap();
        let custom = decoded.details.expect("custom error details");
        assert!(!custom.title.is_empty());
        assert!(custom
            .detail
            .contains("first BidiAppend message must select a model"));
        assert_eq!(custom.is_retryable, Some(false));
        assert_eq!(custom.should_show_immediate_error, Some(true));

        let cancelled = Error::Cancelled.into_response();
        let cancelled_body = axum::body::to_bytes(cancelled.into_body(), 16_384)
            .await
            .unwrap();
        let cancelled_json: serde_json::Value = serde_json::from_slice(&cancelled_body).unwrap();
        assert!(cancelled_json.get("details").is_none());
    }
}
