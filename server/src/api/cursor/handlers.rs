//! Implements Cursor HTTP endpoints outside the Agent Run stream.
use axum::{
    body::{to_bytes, Body, Bytes},
    extract::{DefaultBodyLimit, Extension, State},
    http::{header, HeaderMap, HeaderValue, Request, Response, StatusCode},
    routing::{any, get, post},
    Router,
};
use tower_http::decompression::RequestDecompressionLayer;

use crate::{
    api::cursor::{
        bidi,
        proxy::{self, CursorProxy},
        run_sse,
    },
    cursor::{
        protocol::{
            connect,
            proto::{agent::v1 as agent, aiserver::v1 as ai},
        },
        services::{
            account, analytics, commit_message, compatibility, entitlement::FreeEntitlementCache,
            knowledge, model_catalog, server_config, tab,
        },
        transport::{TransportParent, TransportRegistry},
    },
    remote::RemoteControl,
    Result,
};

// Large multi-file conversations upload a multi-megabyte gzipped first
// BidiAppend concurrently with RunSSE; 15s avoids premature 504 timeouts.
const RUN_SSE_ROUTE_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

#[derive(Clone, Copy)]
struct RunSseRouteWait(std::time::Duration);

pub fn router(
    registry: TransportRegistry,
    clients: crate::network::NetworkClients,
    remote: &RemoteControl,
) -> Result<Router> {
    let proxy = CursorProxy::cursor(clients);
    let knowledge = knowledge::KnowledgeService::managed()?;
    Ok(router_with_proxy(registry, proxy, knowledge).merge(remote.presence_router()))
}

fn router_with_proxy(
    registry: TransportRegistry,
    proxy: CursorProxy,
    knowledge_service: knowledge::KnowledgeService,
) -> Router {
    router_with_proxy_and_route_wait(registry, proxy, knowledge_service, RUN_SSE_ROUTE_WAIT)
}

fn router_with_proxy_and_route_wait(
    registry: TransportRegistry,
    proxy: CursorProxy,
    knowledge_service: knowledge::KnowledgeService,
    route_wait: std::time::Duration,
) -> Router {
    let web_cache = registry.web_cache().router();
    let free_entitlements = FreeEntitlementCache::default();
    Router::new()
        .route("/__byok-api__/healthz", get(health))
        .route("/agent/v1/run", any(refuse_agent_websocket))
        .route("/ws-reachability-probe", any(refuse_agent_websocket))
        .route("/agent.v1.AgentService/RunSSE", post(run_sse_handler))
        .route("/aiserver.v1.BidiService/BidiAppend", post(bidi_handler))
        .route(
            "/aiserver.v1.AiService/AvailableDocs",
            post(compatibility::available_docs),
        )
        .route(
            "/aiserver.v1.DashboardService/GetEffectiveUserPlugins",
            post(compatibility::effective_user_plugins),
        )
        .route(
            "/aiserver.v1.DashboardService/GetUserPrivacyMode",
            post(compatibility::user_privacy_mode),
        )
        .route(
            "/agent.v1.AgentService/UpdateConversationMetadata",
            post(compatibility::update_conversation_metadata),
        )
        .route(
            "/aiserver.v1.AiService/GetServerConfig",
            post(server_config::get),
        )
        .route(
            "/aiserver.v1.ServerConfigService/GetServerConfig",
            post(server_config::get),
        )
        .route(
            "/aiserver.v1.AiService/AvailableModels",
            post(model_catalog::available_models),
        )
        .route(
            "/agent.v1.AgentService/GetUsableModels",
            post(model_catalog::usable_models),
        )
        .route(
            "/aiserver.v1.AiService/GetUsableModels",
            post(model_catalog::usable_models),
        )
        .route(
            "/aiserver.v1.AiService/WriteGitCommitMessage",
            post(commit_message::write_git_commit_message),
        )
        .route(
            "/aiserver.v1.NetworkService/IsConnected",
            post(is_connected),
        )
        .route(
            "/agent.v1.AgentService/GetDefaultModelForCli",
            post(model_catalog::default_model_for_cli),
        )
        .route(
            "/aiserver.v1.AiService/GetDefaultModelForCli",
            post(model_catalog::default_model_for_cli),
        )
        .route(
            "/aiserver.v1.AiService/GetDefaultModel",
            post(model_catalog::default_model),
        )
        .route(
            "/aiserver.v1.AiService/GetDefaultModelNudgeData",
            post(model_catalog::default_model_nudge),
        )
        .route(
            "/aiserver.v1.AuthService/GetEmail",
            post(account::get_email),
        )
        .route(
            "/aiserver.v1.AuthService/GetUserMeta",
            post(account::get_user_meta),
        )
        .route("/aiserver.v1.DashboardService/GetMe", post(account::get_me))
        .route(
            "/aiserver.v1.DashboardService/GetTeams",
            post(account::get_teams),
        )
        .route(
            "/aiserver.v1.DashboardService/GetUserProfile",
            post(account::get_user_profile),
        )
        .route(
            "/aiserver.v1.DashboardService/GetCurrentPeriodUsage",
            post(account::current_period_usage),
        )
        .route(
            "/aiserver.v1.DashboardService/GetUsageLimitStatusAndActiveGrants",
            post(account::usage_limit_status),
        )
        .route(
            "/aiserver.v1.DashboardService/GetPlanInfo",
            post(account::plan_info),
        )
        .route(
            "/aiserver.v1.AiService/KnowledgeBaseAdd",
            post(knowledge::add),
        )
        .route(
            "/aiserver.v1.AiService/KnowledgeBaseList",
            post(knowledge::list),
        )
        .route(
            "/aiserver.v1.AiService/KnowledgeBaseUpdate",
            post(knowledge::update),
        )
        .route(
            "/aiserver.v1.AiService/KnowledgeBaseRemove",
            post(knowledge::remove),
        )
        .route(
            analytics::BOOTSTRAP_STATSIG_PATH,
            post(analytics::bootstrap_statsig),
        )
        .route("/auth/full_stripe_profile", get(account::stripe_profile))
        .route("/auth/stripe_profile", get(account::stripe_profile))
        .merge(tab::router())
        .route_layer(DefaultBodyLimit::disable())
        .route_layer(RequestDecompressionLayer::new())
        .fallback(proxy::forward)
        .method_not_allowed_fallback(proxy::forward)
        .layer(Extension(proxy))
        .layer(Extension(knowledge_service))
        .layer(Extension(free_entitlements))
        .layer(Extension(RunSseRouteWait(route_wait)))
        .with_state(registry)
        .merge(web_cache)
}

async fn health() -> StatusCode {
    StatusCode::NO_CONTENT
}

/// Cursor 3.32+ upgrades HTTP/1.1 Agent runs to `/agent/v1/run` WebSocket and
/// immediately falls back to `RunSSE` + `BidiAppend` when the upgrade receives
/// HTTP 426 (`HTTP_UPGRADE_REQUIRED`).
async fn refuse_agent_websocket() -> StatusCode {
    StatusCode::UPGRADE_REQUIRED
}

/// `NetworkService/IsConnected` probe. Cursor's always-local extension checks
/// connectivity roughly 10s after any slow request starts; a 404/error here is
/// treated as "network disconnected" and aborts in-flight work (e.g. commit
/// message generation) even while the model is still streaming. Always answer
/// connected with an empty `IsConnectedResponse` so local BYOK generation is
/// never cancelled by this probe.
async fn is_connected() -> Result<Response<Body>> {
    let payload = connect::encode_message(&ai::IsConnectedResponse {})?;
    let mut response = Response::new(Body::from(payload));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/proto"),
    );
    Ok(response)
}

async fn run_sse_handler(
    State(registry): State<TransportRegistry>,
    Extension(proxy): Extension<CursorProxy>,
    Extension(route_wait): Extension<RunSseRouteWait>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    let (parts, body) = buffered(request).await?;
    let request: agent::BidiRequestId = connect::decode_unary(&body)?;
    let Ok(route) =
        tokio::time::timeout(route_wait.0, registry.wait_route(&request.request_id)).await
    else {
        let message =
            "Cursor RunSSE did not receive its first BidiAppend. Retry or resume the conversation.";
        let detail = connect::cursor_error_detail(
            ai::error_details::Error::CustomMessage,
            "Request Timeout",
            message,
            true,
            true,
        );
        let payload = serde_json::to_vec(&serde_json::json!({
            "code": connect::ConnectCode::DeadlineExceeded.as_str(),
            "message": message,
            "details": [detail],
        }))?;
        let mut response = Response::new(Body::from(payload));
        *response.status_mut() = StatusCode::GATEWAY_TIMEOUT;
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        return Ok(response);
    };
    let trace = registry.trace(&request.request_id);
    trace.resume();
    trace.request(
        "run_sse_request",
        body.clone(),
        serde_json::json!({"request_id": request.request_id}),
    );
    match route {
        crate::cursor::transport::TransportRoute::Local => {
            run_sse::stream(&registry, &request.request_id).await
        }
        crate::cursor::transport::TransportRoute::Upstream(generation) => {
            let response = proxy::forward(
                Extension(proxy),
                Request::from_parts(parts, Body::from(body)),
            )
            .await?;
            Ok(run_sse::upstream(
                registry,
                request.request_id,
                generation,
                response,
                Some(trace),
            )
            .await)
        }
    }
}

async fn bidi_handler(
    State(registry): State<TransportRegistry>,
    Extension(proxy): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    let (parts, body) = buffered(request).await?;
    let request: ai::BidiAppendRequest = connect::decode_unary(&body)?;
    let mut decoded = bidi::decode(&request)?;
    registry.message_modes().fill(&mut decoded.message);
    let first_model = decoded.model_id().map(str::to_owned);
    let conversation_id = decoded.conversation_id().map(str::to_owned);
    let trace_metadata = decoded.trace_metadata();
    let trace = registry.trace(&decoded.request_id);
    let local = if let Some(model_id) = decoded.model_id() {
        // 插件模型 ID 只在本地有意义,永远不转发到 Cursor 官方上游。
        if model_id.starts_with(crate::plugin::ADAPTER_ID_PREFIX)
            || crate::cursor::compile::is_local_config_model_id(model_id)
        {
            tracing::info!(
                request_id = decoded.request_id,
                model_id,
                "routing Cursor Run to BYOK provider"
            );
            true
        } else {
            tracing::info!(
                request_id = decoded.request_id,
                model_id,
                "routing Cursor Run to Cursor upstream"
            );
            false
        }
    } else if registry.local(&decoded.request_id).await.is_some() {
        true
    } else if registry.upstream(&decoded.request_id).await {
        false
    } else {
        trace.resume();
        trace.request(
            "bidi_request",
            body.clone(),
            trace_outcome(trace_metadata, false, "missing_transport", None),
        );
        return Err(crate::Error::Protocol(
            "first BidiAppend message must select a model".into(),
        ));
    };
    if first_model.is_some() {
        trace.begin(
            conversation_id.as_deref(),
            if local {
                "local_byok"
            } else {
                "cursor_official"
            },
            first_model.as_deref(),
        );
    } else {
        trace.resume();
    }
    if !local {
        if let Some(model_id) = first_model.as_deref() {
            registry.mark_upstream(&decoded.request_id).await;
            let (user_text, message_count) = extract_official_user_context(&decoded.message);
            let conv_id = conversation_id
                .clone()
                .unwrap_or_else(|| decoded.request_id.clone());
            let meta = crate::cursor::transport::UpstreamCallMeta {
                conversation_id: conv_id,
                model_id: model_id.to_owned(),
                user_text,
                message_count,
                started_at: std::time::Instant::now(),
                created_at_ms: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0),
            };
            registry
                .record_upstream_meta(&decoded.request_id, meta.clone())
                .await;
            run_sse::record_upstream_start(registry.store().clone(), &decoded.request_id, &meta);
        }
        trace.request(
            "bidi_request",
            body.clone(),
            trace_outcome(trace_metadata, true, "upstream", None),
        );
        return proxy::forward(
            Extension(proxy),
            Request::from_parts(parts, Body::from(body)),
        )
        .await;
    }
    let parent = match parent_headers(&parts.headers) {
        Ok(parent) => parent,
        Err(error) => {
            trace.request(
                "bidi_request",
                body,
                trace_outcome(
                    trace_metadata,
                    false,
                    "invalid_parent",
                    Some(error.to_string()),
                ),
            );
            return Err(error);
        }
    };
    let reader = match decoded.message.message.as_ref() {
        Some(agent::agent_client_message::Message::RunRequest(run)) => {
            let max_mode = run
                .requested_model
                .as_ref()
                .map(|model| model.max_mode)
                .or_else(|| run.model_details.as_ref().and_then(|model| model.max_mode))
                .unwrap_or(false);
            crate::cursor::services::describe_image::CursorImageReader::from_session(
                proxy,
                &parts.headers,
                max_mode,
            )
        }
        _ => None,
    };
    match bidi::append(&registry, decoded, parent, reader).await {
        Ok(_) => trace.request(
            "bidi_request",
            body,
            trace_outcome(trace_metadata, true, "local", None),
        ),
        Err(error) => {
            trace.request(
                "bidi_request",
                body,
                trace_outcome(
                    trace_metadata,
                    false,
                    "command_rejected",
                    Some(error.to_string()),
                ),
            );
            return Err(error);
        }
    }
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/proto"),
    );
    Ok(response)
}

fn extract_official_user_context(message: &agent::AgentClientMessage) -> (String, i64) {
    let Some(agent::agent_client_message::Message::RunRequest(request)) = message.message.as_ref()
    else {
        return (String::new(), 0);
    };
    let Some(agent::conversation_action::Action::UserMessageAction(action)) = request
        .action
        .as_ref()
        .and_then(|action| action.action.as_ref())
    else {
        return (String::new(), 1);
    };
    let text = action
        .user_message
        .as_ref()
        .map(|u| u.text.clone())
        .unwrap_or_default();
    let history_len = action
        .conversation_history
        .as_ref()
        .map_or(0, |h| h.messages.len()) as i64;
    (text, history_len.saturating_add(1))
}

fn trace_outcome(
    mut metadata: serde_json::Value,
    accepted: bool,
    route_outcome: &str,
    error: Option<String>,
) -> serde_json::Value {
    if let Some(metadata) = metadata.as_object_mut() {
        metadata.insert("accepted".into(), accepted.into());
        metadata.insert("route_outcome".into(), route_outcome.into());
        if let Some(error) = error {
            metadata.insert("error".into(), error.into());
        }
    }
    metadata
}

async fn buffered(request: Request<Body>) -> Result<(axum::http::request::Parts, Bytes)> {
    let (parts, body) = request.into_parts();
    let body = to_bytes(body, usize::MAX)
        .await
        .map_err(|error| crate::Error::Protocol(format!("cannot read request body: {error}")))?;
    Ok((parts, body))
}

fn parent_headers(headers: &HeaderMap) -> Result<Option<TransportParent>> {
    let request_id = header_text(headers, "x-parent-request-id")?;
    let tool_call_id = header_text(headers, "x-parent-agent-tool-call-id")?;
    let parent = match (request_id, tool_call_id) {
        (None, None) => None,
        (request_id, tool_call_id) => {
            if request_id.is_none() || tool_call_id.is_none() {
                // Cursor emits these headers independently. A partial link is
                // still the subagent identity, so it must be kept rather than
                // dropping the whole parent link.
                tracing::warn!(
                    parent_request_id = request_id.is_some(),
                    parent_agent_tool_call_id = tool_call_id.is_some(),
                    "Cursor subagent request is missing one of the parent headers"
                );
            }
            Some(TransportParent {
                request_id: request_id.map(str::to_owned),
                tool_call_id: tool_call_id.map(str::to_owned),
            })
        }
    };
    Ok(parent)
}

fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>> {
    headers
        .get(name)
        .map(|value| value.to_str())
        .transpose()
        .map_err(|error| crate::Error::Protocol(format!("invalid {name} header: {error}")))
}

#[cfg(test)]
mod routing_tests {
    use super::*;
    use crate::{
        model::ModelInvocation,
        provider::{Provider, ProviderStream},
    };
    use prost::Message;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use tokio_util::sync::CancellationToken;
    use tower::ServiceExt;

    struct NoProvider;
    impl Provider for NoProvider {
        fn stream(&self, _: ModelInvocation, _: CancellationToken) -> ProviderStream {
            panic!("an unavailable model must not start inference")
        }
    }

    #[tokio::test]
    async fn run_sse_with_a_missing_first_append_has_a_deadline() {
        let temp = tempfile::tempdir().unwrap();
        let store = crate::store::Store::connect(&format!(
            "sqlite://{}",
            temp.path().join("state.db").display()
        ))
        .await
        .unwrap();
        let registry = TransportRegistry::new(
            store.clone(),
            Arc::new(NoProvider),
            crate::cursor::prompting::PromptCompiler::new(
                crate::cursor::prompting::PromptAssets::embedded().unwrap(),
            ),
        );
        let proxy = CursorProxy::testing(
            crate::network::NetworkClients::new(store),
            "http://127.0.0.1:1".into(),
        );
        let app = router_with_proxy_and_route_wait(
            registry,
            proxy,
            knowledge::KnowledgeService::with_root(temp.path().join("rules")).unwrap(),
            std::time::Duration::from_millis(50),
        );
        let frame = agent::BidiRequestId {
            request_id: "first-append-did-not-arrive".into(),
        };
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(6),
            app.oneshot(
                Request::post("/agent.v1.AgentService/RunSSE")
                    .body(Body::from(frame.encode_to_vec()))
                    .unwrap(),
            ),
        )
        .await
        .expect("RunSSE cannot wait forever")
        .unwrap();
        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("application/json")
        );
        let body = to_bytes(response.into_body(), 16_384).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["code"], "deadline_exceeded");
        let details = json["details"]
            .as_array()
            .expect("timeout response must include aiserver.v1.ErrorDetails");
        assert_eq!(details[0]["type"], "aiserver.v1.ErrorDetails");
    }

    #[tokio::test]
    async fn unavailable_byok_models_never_reach_cursor_upstream() {
        let temp = tempfile::tempdir().unwrap();
        let store = crate::store::Store::connect(&format!(
            "sqlite://{}",
            temp.path().join("state.db").display()
        ))
        .await
        .unwrap();
        let counter = Arc::new(AtomicUsize::new(0));
        let upstream = Router::new().fallback({
            let counter = counter.clone();
            move || {
                let counter = counter.clone();
                async move {
                    counter.fetch_add(1, Ordering::Relaxed);
                    StatusCode::IM_A_TEAPOT
                }
            }
        });
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let upstream_task =
            tokio::spawn(async move { axum::serve(socket, upstream).await.unwrap() });
        let registry = TransportRegistry::new(
            store.clone(),
            Arc::new(NoProvider),
            crate::cursor::prompting::PromptCompiler::new(
                crate::cursor::prompting::PromptAssets::embedded().unwrap(),
            ),
        );
        let proxy = CursorProxy::testing(
            crate::network::NetworkClients::new(store),
            format!("http://{addr}"),
        );
        let knowledge = knowledge::KnowledgeService::with_root(temp.path().join("rules")).unwrap();
        let router = router_with_proxy(registry, proxy, knowledge);
        for (idx, model) in [
            "000000abcdeffabc",
            "byok-ff8d2b90-0156-41ec-a2e3-06741280209a",
            "magpie-Z3JvdXAvd29yaw",
        ]
        .into_iter()
        .enumerate()
        {
            let request_id = format!("route-{idx}");
            let message = agent::AgentClientMessage {
                message: Some(agent::agent_client_message::Message::RunRequest(
                    agent::AgentRunRequest {
                        requested_model: Some(agent::RequestedModel {
                            model_id: model.into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                )),
            };
            let append = ai::BidiAppendRequest {
                request_id: Some(ai::BidiRequestId {
                    request_id: request_id.clone(),
                }),
                data_binary: message.encode_to_vec(),
                ..Default::default()
            };
            let response = router
                .clone()
                .oneshot(
                    Request::post("/aiserver.v1.BidiService/BidiAppend")
                        .body(Body::from(append.encode_to_vec()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "{model} must be admitted to local transport"
            );
            let sse = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                router.clone().oneshot(
                    Request::post("/agent.v1.AgentService/RunSSE")
                        .body(Body::from(
                            agent::BidiRequestId { request_id }.encode_to_vec(),
                        ))
                        .unwrap(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
            let body = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                to_bytes(sse.into_body(), 16000),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(String::from_utf8_lossy(&body).contains("BYOK model is unavailable"));
        }
        assert_eq!(counter.load(Ordering::Relaxed), 0);
        upstream_task.abort();
    }

    #[tokio::test]
    async fn agent_websocket_routes_return_426_without_forwarding_upstream() {
        let temp = tempfile::tempdir().unwrap();
        let store = crate::store::Store::connect(&format!(
            "sqlite://{}",
            temp.path().join("state.db").display()
        ))
        .await
        .unwrap();
        let upstream_hits = Arc::new(AtomicUsize::new(0));
        let upstream = Router::new().fallback({
            let upstream_hits = upstream_hits.clone();
            move || {
                let upstream_hits = upstream_hits.clone();
                async move {
                    upstream_hits.fetch_add(1, Ordering::Relaxed);
                    StatusCode::IM_A_TEAPOT
                }
            }
        });
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let upstream_task =
            tokio::spawn(async move { axum::serve(socket, upstream).await.unwrap() });
        let registry = TransportRegistry::new(
            store.clone(),
            Arc::new(NoProvider),
            crate::cursor::prompting::PromptCompiler::new(
                crate::cursor::prompting::PromptAssets::embedded().unwrap(),
            ),
        );
        let proxy = CursorProxy::testing(
            crate::network::NetworkClients::new(store),
            format!("http://{addr}"),
        );
        let knowledge = knowledge::KnowledgeService::with_root(temp.path().join("rules")).unwrap();
        let router = router_with_proxy(registry, proxy, knowledge);

        for path in ["/agent/v1/run", "/ws-reachability-probe"] {
            let response = router
                .clone()
                .oneshot(
                    Request::get(path)
                        .header(header::CONNECTION, "Upgrade")
                        .header(header::UPGRADE, "websocket")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::UPGRADE_REQUIRED,
                "{path} must return 426 so Cursor falls back to HTTP/1.1 RunSSE"
            );
        }
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);
        upstream_task.abort();
    }

    #[tokio::test]
    async fn prewarm_request_routes_byok_models_locally_without_rejecting_first_append() {
        let temp = tempfile::tempdir().unwrap();
        let store = crate::store::Store::connect(&format!(
            "sqlite://{}",
            temp.path().join("state.db").display()
        ))
        .await
        .unwrap();
        let upstream_hits = Arc::new(AtomicUsize::new(0));
        let upstream = Router::new().fallback({
            let upstream_hits = upstream_hits.clone();
            move || {
                let upstream_hits = upstream_hits.clone();
                async move {
                    upstream_hits.fetch_add(1, Ordering::Relaxed);
                    StatusCode::IM_A_TEAPOT
                }
            }
        });
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let upstream_task =
            tokio::spawn(async move { axum::serve(socket, upstream).await.unwrap() });
        let registry = TransportRegistry::new(
            store.clone(),
            Arc::new(NoProvider),
            crate::cursor::prompting::PromptCompiler::new(
                crate::cursor::prompting::PromptAssets::embedded().unwrap(),
            ),
        );
        let proxy = CursorProxy::testing(
            crate::network::NetworkClients::new(store),
            format!("http://{addr}"),
        );
        let knowledge = knowledge::KnowledgeService::with_root(temp.path().join("rules")).unwrap();
        let router = router_with_proxy(registry, proxy, knowledge);

        let message = agent::AgentClientMessage {
            message: Some(agent::agent_client_message::Message::PrewarmRequest(
                agent::PrewarmRequest {
                    requested_model: Some(agent::RequestedModel {
                        model_id: "byok-ff8d2b90-0156-41ec-a2e3-06741280209a".into(),
                        ..Default::default()
                    }),
                    conversation_id: Some("conv-prewarm-1".into()),
                    ..Default::default()
                },
            )),
        };
        let append = ai::BidiAppendRequest {
            request_id: Some(ai::BidiRequestId {
                request_id: "prewarm-req-1".into(),
            }),
            append_seqno: 0,
            data_binary: message.encode_to_vec(),
            ..Default::default()
        };
        let response = router
            .oneshot(
                Request::post("/aiserver.v1.BidiService/BidiAppend")
                    .body(Body::from(append.encode_to_vec()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "PrewarmRequest with a BYOK model must establish the local route"
        );
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);
        upstream_task.abort();
    }
}
