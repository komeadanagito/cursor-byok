//! External OpenAI and Anthropic compatible API.
mod direct;
mod models;
mod output;
mod protocol;
mod replay;

use std::sync::Arc;

use axum::{
    extract::{DefaultBodyLimit, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use tower_http::decompression::RequestDecompressionLayer;

use crate::{
    local_app::agents::AgentId,
    model::{
        estimate_context_tokens, ModelConfig, ModelInvocation, ModelType, OPENAI_CHAT_ENDPOINT,
        OPENAI_RESPONSES_ENDPOINT,
    },
    plugin::PluginRegistry,
    provider::Provider,
    store::Store,
    Error,
};

use self::protocol::Protocol;
pub use direct::NativeForwarder;
pub(crate) use models::{public_models, PublicGatewayModel};

#[derive(Clone)]
struct ApiState {
    store: Store,
    plugins: PluginRegistry,
    provider: Arc<dyn Provider>,
    native: Option<NativeForwarder>,
}

pub fn router(
    store: Store,
    plugins: PluginRegistry,
    provider: Arc<dyn Provider>,
    native: Option<NativeForwarder>,
) -> Router {
    Router::new()
        .route("/byok/v1/models", get(list_models))
        .route("/byok/v1/chat/completions", post(chat))
        .route("/byok/v1/responses", post(responses))
        .route("/byok/v1/messages", post(messages))
        .route("/byok/v1/messages/count_tokens", post(count_tokens))
        .route_layer(DefaultBodyLimit::disable())
        .route_layer(RequestDecompressionLayer::new())
        .with_state(ApiState {
            store,
            plugins,
            provider,
            native,
        })
}

fn api_error(status: StatusCode, message: impl std::fmt::Display) -> Response {
    (status, Json(json!({"error":{"message":message.to_string(),"type":if status.is_client_error() { "invalid_request_error" } else { "server_error" }}}))).into_response()
}

async fn authorized(
    state: &ApiState,
    headers: &HeaderMap,
) -> std::result::Result<(), Box<Response>> {
    let settings = state
        .store
        .external_api_settings()
        .await
        .map_err(|error| Box::new(api_error(StatusCode::INTERNAL_SERVER_ERROR, error)))?;
    if !settings.enabled {
        return Err(Box::new(api_error(
            StatusCode::FORBIDDEN,
            "external API is disabled",
        )));
    }
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("x-api-key")
                .and_then(|value| value.to_str().ok())
        })
        .unwrap_or_default();
    if supplied.is_empty() || !constant_time_eq(supplied.as_bytes(), settings.api_key.as_bytes()) {
        return Err(Box::new(api_error(
            StatusCode::UNAUTHORIZED,
            "invalid API key",
        )));
    }
    Ok(())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let difference = left
        .iter()
        .zip(right)
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        });
    difference == 0
}

async fn list_models(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(error) = authorized(&state, &headers).await {
        return *error;
    }
    match models::list(&state.store, &state.plugins).await {
        Ok(models) => Json(models::response(&models)).into_response(),
        Err(error) => api_error(StatusCode::CONFLICT, error),
    }
}

async fn chat(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    generate(state, headers, body, Protocol::Chat).await
}

async fn responses(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    generate(state, headers, body, Protocol::Responses).await
}

async fn messages(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    generate(state, headers, body, Protocol::Messages).await
}

async fn count_tokens(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(error) = authorized(&state, &headers).await {
        return *error;
    }
    let parsed = match protocol::parse(Protocol::Messages, &body) {
        Ok(parsed) => parsed,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };
    let input_tokens = estimate_context_tokens(&parsed.request.prompt, &parsed.request.history);
    Json(json!({ "input_tokens": input_tokens })).into_response()
}

fn agent_kind(protocol: Protocol, headers: &HeaderMap) -> &'static str {
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let originator = headers
        .get("originator")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ua.contains("claude-code")
        || ua.contains("claude_cli")
        || matches!(protocol, Protocol::Messages)
    {
        "claude_code"
    } else if originator.contains("codex")
        || ua.contains("codex")
        || matches!(protocol, Protocol::Responses)
    {
        "codex"
    } else {
        "openai"
    }
}

fn external_call_id(protocol: Protocol, headers: &HeaderMap) -> String {
    let agent = agent_kind(protocol, headers);
    format!("external-api:{agent}:{}", uuid::Uuid::new_v4())
}

pub(super) fn strip_1m_suffix(model_id: &str) -> &str {
    let trimmed = model_id.trim();
    if trimmed.len() > 4 && trimmed[trimmed.len() - 4..].eq_ignore_ascii_case("[1m]") {
        trimmed[..trimmed.len() - 4].trim_end()
    } else {
        trimmed
    }
}

fn session_conversation_id(protocol: Protocol, headers: &HeaderMap, body: &Value) -> String {
    let agent = agent_kind(protocol, headers);
    let header_session = [
        "session_id",
        "session-id",
        "conversation_id",
        "x-claude-code-session-id",
        "x-session-id",
    ]
    .into_iter()
    .find_map(|name| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
    });
    let body_session = body
        .get("prompt_cache_key")
        .or_else(|| body.get("conversation_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let claude_session = body
        .pointer("/metadata/user_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(extract_claude_session_token);

    let Some(raw) = header_session
        .map(str::to_owned)
        .or_else(|| body_session.map(str::to_owned))
        .or(claude_session)
    else {
        return uuid::Uuid::new_v4().to_string();
    };
    if let Ok(parsed) = uuid::Uuid::parse_str(&raw) {
        return parsed.to_string();
    }
    let digest = Sha256::digest(format!("byok-session:{agent}:{raw}").as_bytes());
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).to_string()
}

fn extract_claude_session_token(user_id: &str) -> String {
    if let Ok(parsed) = serde_json::from_str::<Value>(user_id) {
        if let Some(session_id) = parsed
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return session_id.to_owned();
        }
    }
    if let Some((_, tail)) = user_id.rsplit_once("_session_") {
        let trimmed = tail.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    user_id.to_owned()
}

async fn active_agent_model_config(
    store: &Store,
    agent: &str,
    public_model_id: &str,
) -> Result<Option<ModelConfig>, Error> {
    let agent_id = match agent {
        "claude_code" => AgentId::ClaudeCode,
        "codex" => AgentId::Codex,
        _ => return Ok(None),
    };
    let config = store.agent_config(agent_id).await?;
    let Some(provider) = config.providers.iter().find(|p| p.id == config.active_id) else {
        return Ok(None);
    };
    if provider.is_official
        || provider.base_url.trim().is_empty()
        || provider.api_key.trim().is_empty()
    {
        return Ok(None);
    }
    let (model_type, openai_endpoint) = match agent_id {
        AgentId::ClaudeCode => (ModelType::Anthropic, OPENAI_CHAT_ENDPOINT.to_owned()),
        AgentId::Codex => (
            ModelType::OpenAi,
            if provider.wire_protocol == "chat" {
                OPENAI_CHAT_ENDPOINT.to_owned()
            } else {
                OPENAI_RESPONSES_ENDPOINT.to_owned()
            },
        ),
        AgentId::Antigravity => return Ok(None),
    };
    Ok(Some(ModelConfig {
        supports_images: true,
        gateway_capabilities: None,
        model_hash: format!("agent:{agent}"),
        sort_order: 0,
        display_name: public_model_id.to_owned(),
        group_name: Some(provider.name.clone()),
        model_type,
        base_url: provider.base_url.trim().trim_end_matches('/').to_owned(),
        use_full_url: false,
        api_key: provider.api_key.clone(),
        tooltip_data: String::new(),
        model_id: public_model_id.to_owned(),
        reasoning_effort: (!provider.reasoning_effort.trim().is_empty())
            .then(|| provider.reasoning_effort.trim().to_owned()),
        openai_endpoint,
        openai_extra_params_enabled: false,
        openai_extra_params: serde_json::Value::Object(Default::default()),
        custom_headers_enabled: false,
        custom_headers: serde_json::Value::Object(Default::default()),
        anthropic_extra_params_enabled: false,
        anthropic_extra_params: serde_json::Value::Object(Default::default()),
        context_window_tokens: None,
        max_completion_tokens: None,
        anthropic_max_tokens: None,
        anthropic_thinking_effort: None,
        thinking_budget_tokens: None,
        created_at_ms: 0,
        updated_at_ms: 0,
    }))
}

async fn generate(
    state: ApiState,
    headers: HeaderMap,
    body: Value,
    protocol: Protocol,
) -> Response {
    if let Err(error) = authorized(&state, &headers).await {
        return *error;
    }
    let Some(raw_public_model_id) = body
        .get("model")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
    else {
        return api_error(StatusCode::BAD_REQUEST, "model is required");
    };
    let lookup_model_id = strip_1m_suffix(raw_public_model_id);
    if lookup_model_id.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "model is required");
    }
    let models = match models::list(&state.store, &state.plugins).await {
        Ok(models) => models,
        Err(error) => return api_error(StatusCode::CONFLICT, error),
    };
    let exact_match = models
        .iter()
        .find(|model| model.public_id == lookup_model_id || model.internal_id == lookup_model_id);
    let mut plugin_agent_match = None;
    if exact_match.is_none() {
        let agent = agent_kind(protocol, &headers);
        match active_plugin_model_for_agent(&state.store, agent, lookup_model_id, &models).await {
            Ok(Some(matched)) => plugin_agent_match = Some(matched),
            Ok(None) => {
                match active_agent_model_config(&state.store, agent, lookup_model_id).await {
                    Ok(Some(agent_model)) => {
                        if let Some(native) = &state.native {
                            if protocol.provider_type() == agent_model.provider_type() {
                                return match native
                                    .forward(protocol, &headers, body, &agent_model)
                                    .await
                                {
                                    Ok(response) => response,
                                    Err(error) => api_error(StatusCode::BAD_GATEWAY, error),
                                };
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(error) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
                }
            }
            Err(error) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
        }
    }
    let Some(model) = exact_match.or(plugin_agent_match).or_else(|| {
        let suffix = format!("/{lookup_model_id}");
        models.iter().find(|model| {
            model.public_id.ends_with(&suffix) || model.display_name == lookup_model_id
        })
    }) else {
        return api_error(StatusCode::NOT_FOUND, "model not found");
    };
    if let Some(native) = &state.native {
        match state.store.configured_model(&model.internal_id).await {
            Ok(Some(config)) if protocol.provider_type() == config.provider_type() => {
                return match native.forward(protocol, &headers, body, &config).await {
                    Ok(response) => response,
                    Err(error) => api_error(StatusCode::BAD_GATEWAY, error),
                };
            }
            Ok(_) => {}
            Err(error) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
        }
    }
    let parsed = match protocol::parse(protocol, &body) {
        Ok(parsed) => parsed,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };
    let id = external_call_id(protocol, &headers);
    let conversation_id = session_conversation_id(protocol, &headers, &body);
    let mut request = parsed.request;
    request.model.model_id = model.internal_id.clone();
    let invocation = ModelInvocation {
        call_id: id.clone(),
        run_id: id.clone(),
        conversation_id,
        provider_call_index: 0,
        request,
    };
    let cancellation = CancellationToken::new();
    let stream = state.provider.stream(invocation, cancellation.clone());
    if parsed.stream {
        output::streamed(protocol, stream, cancellation, id, parsed.public_model_id)
    } else {
        match output::complete(protocol, stream, &id, &parsed.public_model_id).await {
            Ok(response) => response.into_response(),
            Err(Error::Protocol(message)) => api_error(StatusCode::BAD_REQUEST, message),
            Err(error) => api_error(StatusCode::BAD_GATEWAY, error),
        }
    }
}

async fn active_plugin_model_for_agent<'a>(
    store: &Store,
    agent: &str,
    lookup_model_id: &str,
    models: &'a [models::ListedModel],
) -> Result<Option<&'a models::ListedModel>, Error> {
    let agent_id = match agent {
        "claude_code" => AgentId::ClaudeCode,
        "codex" => AgentId::Codex,
        _ => return Ok(None),
    };
    let config = store.agent_config(agent_id).await?;
    let Some(provider) = config.providers.iter().find(|p| p.id == config.active_id) else {
        return Ok(None);
    };
    if !provider.is_plugin() {
        return Ok(None);
    }
    Ok(resolve_active_plugin_listed_model(
        agent_id,
        provider,
        lookup_model_id,
        models,
    ))
}

fn resolve_active_plugin_listed_model<'a>(
    agent_id: AgentId,
    active_provider: &crate::local_app::agents::AgentProvider,
    lookup_model_id: &str,
    models: &'a [models::ListedModel],
) -> Option<&'a models::ListedModel> {
    if !active_provider.is_plugin() {
        return None;
    }
    let bound_plugin_id = active_provider.plugin_id.trim();
    if let Some(direct) = models.iter().find(|model| {
        model.plugin_id.as_deref() == Some(bound_plugin_id)
            && (model.public_id == lookup_model_id
                || model.internal_id == lookup_model_id
                || model.upstream_model_id == lookup_model_id
                || model.display_name == lookup_model_id)
    }) {
        return Some(direct);
    }
    let fallback = active_provider.fallback_plugin_model(agent_id, lookup_model_id)?;
    models.iter().find(|model| {
        model.public_id == fallback
            || model.internal_id == fallback
            || (model.plugin_id.as_deref() == Some(bound_plugin_id)
                && model.upstream_model_id == fallback)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_app::agents::{AgentProvider, ClaudeFlags, ClaudeModelSlot, ClaudeSlots};

    #[test]
    fn active_plugin_agent_resolves_bare_model_within_bound_plugin_and_falls_back_for_background_haiku(
    ) {
        let models = vec![
            models::ListedModel {
                public_id: "zed/claude-haiku-4-5".into(),
                internal_id: "plugin:dev.cursorbyok.plugins.zed-auth/zed/claude-haiku-4-5".into(),
                display_name: "Claude Haiku 4.5 (Zed)".into(),
                plugin_id: Some("dev.cursorbyok.plugins.zed-auth".into()),
                upstream_model_id: "claude-haiku-4-5".into(),
            },
            models::ListedModel {
                public_id: "zcode/glm-5.3".into(),
                internal_id: "plugin:dev.cursorbyok.plugins.zcode/zcode/glm-5.3".into(),
                display_name: "GLM-5.3".into(),
                plugin_id: Some("dev.cursorbyok.plugins.zcode".into()),
                upstream_model_id: "glm-5.3".into(),
            },
            models::ListedModel {
                public_id: "zcode/glm-5.3-flash".into(),
                internal_id: "plugin:dev.cursorbyok.plugins.zcode/zcode/glm-5.3-flash".into(),
                display_name: "GLM-5.3-Flash".into(),
                plugin_id: Some("dev.cursorbyok.plugins.zcode".into()),
                upstream_model_id: "glm-5.3-flash".into(),
            },
        ];
        let active = AgentProvider {
            id: AgentProvider::plugin_provider_id("dev.cursorbyok.plugins.zcode"),
            name: "ZCode".into(),
            is_official: false,
            plugin_id: "dev.cursorbyok.plugins.zcode".into(),
            base_url: String::new(),
            api_key: String::new(),
            auth_field: "ANTHROPIC_AUTH_TOKEN".into(),
            model_id: String::new(),
            claude_slots: ClaudeSlots {
                sonnet: ClaudeModelSlot {
                    display_name: "GLM-5.3".into(),
                    model_id: "plugin:dev.cursorbyok.plugins.zcode/zcode/glm-5.3".into(),
                    support_1m: true,
                },
                ..ClaudeSlots::default()
            },
            claude_flags: ClaudeFlags::default(),
            reasoning_effort: String::new(),
            codex_1m: false,
            codex_compact_limit: None,
            wire_protocol: "anthropic".into(),
            notes: String::new(),
            raw_config: String::new(),
        };

        let bare = resolve_active_plugin_listed_model(
            AgentId::ClaudeCode,
            &active,
            "glm-5.3-flash",
            &models,
        )
        .expect("matches bare upstream model inside bound plugin");
        assert_eq!(
            bare.internal_id,
            "plugin:dev.cursorbyok.plugins.zcode/zcode/glm-5.3-flash"
        );

        // Even though zed-auth has claude-haiku-4-5, an active ZCode provider must keep background haiku inside ZCode.
        let bg = resolve_active_plugin_listed_model(
            AgentId::ClaudeCode,
            &active,
            "claude-haiku-4-5",
            &models,
        )
        .expect("falls back to bound plugin slot instead of leaking to zed-auth");
        assert_eq!(
            bg.internal_id,
            "plugin:dev.cursorbyok.plugins.zcode/zcode/glm-5.3"
        );
    }
}
