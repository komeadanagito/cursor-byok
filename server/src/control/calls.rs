//! Implements provider call inspection endpoints.
use axum::{
    extract::{Path, Query, State},
    http::header,
    response::IntoResponse,
    Json,
};
use serde::Deserialize;

use crate::{Error, Result};

use super::ControlService;

#[derive(Deserialize)]
pub struct CallQuery {
    #[serde(default = "default_limit")]
    pub(super) limit: i64,
    #[serde(default)]
    pub(super) offset: i64,
    pub(super) from_ms: Option<i64>,
    pub(super) to_ms: Option<i64>,
    #[serde(default = "all_statuses")]
    pub(super) status: String,
    pub(super) model: Option<String>,
    pub(super) error_kind: Option<String>,
    pub(super) q: Option<String>,
}

impl CallQuery {
    fn validate(&self) -> Result<()> {
        if !matches!(
            self.status.as_str(),
            "all" | "success" | "error" | "interrupted" | "cancelled" | "running" | "failed"
        ) {
            return Err(Error::Config("invalid call status filter".into()));
        }
        if !matches!(self.limit, 1..=500) || self.offset < 0 {
            return Err(Error::Config(
                "call pagination requires a limit of 1–500 and a non-negative offset".into(),
            ));
        }
        if self
            .from_ms
            .zip(self.to_ms)
            .is_some_and(|(from, to)| from > to)
        {
            return Err(Error::Config("from_ms must not exceed to_ms".into()));
        }
        Ok(())
    }
}

pub async fn list(
    State(service): State<ControlService>,
    Query(query): Query<CallQuery>,
) -> Result<impl IntoResponse> {
    query.validate()?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(service.calls(&query).await?),
    ))
}

pub async fn detail(
    State(service): State<ControlService>,
    Path(call_id): Path<String>,
) -> Result<impl IntoResponse> {
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(service.call(&call_id).await?),
    ))
}

pub async fn diagnostic(
    State(service): State<ControlService>,
    Path(call_id): Path<String>,
) -> Result<impl IntoResponse> {
    let body = serde_json::to_string_pretty(&service.call(&call_id).await?)?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"byok-call-diagnostic.json\"",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    ))
}

fn all_statuses() -> String {
    "all".into()
}

fn default_limit() -> i64 {
    100
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request, routing::get, Router};
    use tower::ServiceExt;

    #[tokio::test]
    async fn diagnostic_download_keeps_request_and_events_but_not_credentials() {
        use crate::{
            model::{ModelInvocation, NewLlmCall, ProviderType},
            plugin::{PluginRegistry, PluginRuntime},
            provider::{Provider, ProviderStream},
            store::{ExternalApiSettings, Store},
        };
        use std::sync::Arc;
        use tokio_util::sync::CancellationToken;

        struct NoProvider;
        impl Provider for NoProvider {
            fn stream(&self, _: ModelInvocation, _: CancellationToken) -> ProviderStream {
                panic!("reading a call must not start inference")
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();
        store
            .set_external_api_settings(ExternalApiSettings {
                enabled: true,
                api_key: "fixture-api-key".into(),
            })
            .await
            .unwrap();
        let call_id = "diagnostic-fixture";
        store
            .start_llm_call(&NewLlmCall {
                call_id: call_id.into(),
                run_id: "test-run".into(),
                conversation_id: "test-session".into(),
                provider_call_index: 0,
                model_hash: "test-model".into(),
                provider_type: ProviderType::OpenAiResponses,
                request_type: ProviderType::OpenAiResponses,
                provider_url: "https://example.invalid".into(),
                request_url:
                    "https://user:pass@example.invalid/v1/responses?token=fixture-url-token".into(),
                model_id: "test-model".into(),
                display_name: "Test Model".into(),
                reasoning_effort: None,
                fast: false,
                message_count: 1,
                tool_count: 0,
                detailed: true,
            })
            .await
            .unwrap();
        store.record_llm_request(call_id,
            &serde_json::json!({"x-private-token": "fixture-header", "accept": "application/json"}),
            &serde_json::json!({"input": "fixture-api-key", "nested": {"apiKey": "fixture-body-key"}}),
            true,
        ).await.unwrap();
        store
            .record_llm_chunk(call_id, 0, 10, b"event: first\ndata: fixture-", true)
            .await
            .unwrap();
        store
            .record_llm_chunk(call_id, 1, 20, b"header\n", true)
            .await
            .unwrap();
        store
            .finish_llm_call(
                call_id,
                "error",
                None,
                30,
                Some("provider"),
                Some("response rejected fixture-api-key sk-obsolete-key"),
            )
            .await
            .unwrap();
        let runtime = PluginRuntime::managed().unwrap();
        let version = "0.1.0";
        let plugins =
            PluginRegistry::managed(store.clone(), runtime.clone(), version.into()).unwrap();
        let clients = crate::network::NetworkClients::new(store.clone());
        let remote = crate::remote::RemoteControl::new(
            store.clone(),
            plugins.clone(),
            Default::default(),
            Default::default(),
        );
        let service = ControlService::new(
            store,
            Arc::new(NoProvider),
            runtime,
            plugins,
            clients,
            remote,
            version.into(),
        )
        .unwrap();
        let response = super::super::api_router(service)
            .oneshot(
                Request::get(format!("/__byok-api__/api/llm-calls/{call_id}/diagnostic"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment;"));
        assert_eq!(response.headers()["cache-control"], "no-store");
        let bytes = axum::body::to_bytes(response.into_body(), 65_536)
            .await
            .unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        for secret in [
            "fixture-api-key",
            "fixture-header",
            "fixture-url-token",
            "fixture-body-key",
            "sk-obsolete-key",
            "user:pass",
        ] {
            assert!(
                !text.contains(secret),
                "diagnostic leaked a stored credential"
            );
        }
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["call"]["stream_event_count"], 2);
        assert_eq!(body["request"]["headers"]["accept"], "application/json");
        assert_eq!(
            body["response_chunks"][0]["data"],
            "event: first\ndata: [redacted]"
        );
        assert_eq!(body["response_chunks"][1]["received_offset_ms"], 20);
    }

    #[tokio::test]
    async fn individual_outcomes_and_invalid_time_ranges_are_distinguished() {
        let app =
            Router::new().route(
                "/",
                get(|Query(query): Query<CallQuery>| async move {
                    query.validate().map(|_| query.status)
                }),
            );
        for (query, expected) in [
            ("status=all", 200),
            ("status=success", 200),
            ("status=error", 200),
            ("status=interrupted", 200),
            ("status=cancelled", 200),
            ("status=running", 200),
            ("status=failed", 200),
            ("status=typo", 400),
            ("from_ms=2&to_ms=1", 400),
            ("offset=-1", 400),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::get(format!("/?{query}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), expected, "{query}");
        }
    }
}
