#[path = "support/fake_provider.rs"]
mod fake_provider;
#[path = "support/fixtures.rs"]
mod fixtures;

use std::{collections::HashSet, sync::Arc, time::Duration};

use axum::{
    body::{to_bytes, Body},
    http::{header, HeaderMap, Request, StatusCode},
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use cursor_server::{
    api::byok,
    control,
    model::{
        ModelConfigInput, ModelType, ProjectedContent, Usage, OPENAI_CHAT_ENDPOINT,
        OPENAI_RESPONSES_ENDPOINT,
    },
    network::NetworkClients,
    plugin::{PluginRegistry, PluginRuntime},
    provider::{FinishReason, ModelEvent, ProviderRouter},
    store::ExternalApiSettings,
};
use serde_json::{json, Value};
use tower::ServiceExt;

fn model_input() -> ModelConfigInput {
    ModelConfigInput {
        supports_images: true,
        sort_order: 0,
        display_name: "Example".into(),
        group_name: Some("work".into()),
        model_type: ModelType::OpenAi,
        base_url: "https://example.com/v1".into(),
        use_full_url: false,
        api_key: "upstream".into(),
        tooltip_data: "test".into(),
        model_id: "qwen/model".into(),
        reasoning_effort: None,
        openai_endpoint: OPENAI_CHAT_ENDPOINT.into(),
        openai_extra_params_enabled: false,
        openai_extra_params: json!({}),
        custom_headers_enabled: false,
        custom_headers: json!({}),
        anthropic_extra_params_enabled: false,
        anthropic_extra_params: json!({}),
        context_window_tokens: None,
        max_completion_tokens: None,
        anthropic_max_tokens: None,
        anthropic_thinking_effort: None,
        thinking_budget_tokens: None,
    }
}

async fn setup() -> (
    axum::Router,
    fake_provider::FakeProvider,
    cursor_server::store::Store,
    tempfile::TempDir,
) {
    let (directory, store) = fixtures::temp_store().await;
    store.create_model(&model_input()).await.unwrap();
    let runtime = PluginRuntime::managed().unwrap();
    let plugins = PluginRegistry::managed(store.clone(), runtime.clone(), "0.1.0".into()).unwrap();
    let provider = fake_provider::FakeProvider::default();
    let shared_provider = Arc::new(provider.clone());
    let control = control::ControlService::new(
        store.clone(),
        shared_provider.clone(),
        runtime,
        plugins.clone(),
        NetworkClients::new(store.clone()),
        fixtures::remote(&store),
        "0.1.0".into(),
    )
    .unwrap();
    let router = byok::router(store.clone(), plugins, shared_provider, None)
        .merge(control::api_router(control));
    (router, provider, store, directory)
}

/// Chrome marks an extension's own requests `none`, which no other management
/// request may carry; the token alone decides about these.
#[tokio::test]
async fn the_browser_extension_is_let_in_by_its_token_and_nowhere_else() {
    let (router, _, _, _directory) = setup().await;
    let status = |path: &str| {
        let request = Request::get(format!("/__byok-api__/api{path}"))
            .header(header::HOST, "127.0.0.1:3010")
            .header("sec-fetch-site", "none")
            .body(Body::empty())
            .unwrap();
        let router = router.clone();
        async move { router.oneshot(request).await.unwrap().status() }
    };
    let next = status("/browser-devtools/next?browser=one").await;
    assert_eq!(next, StatusCode::UNAUTHORIZED);
    assert_eq!(status("/browser-devtools").await, StatusCode::FORBIDDEN);
    assert_eq!(status("/models").await, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn management_model_responses_return_api_key_and_redact_custom_headers() {
    let (router, _, store, _directory) = setup().await;
    let model = store.models().await.unwrap().remove(0);
    let path = format!("/__byok-api__/api/models/{}", model.model_hash);
    let mut input = model_input();
    input.custom_headers_enabled = true;
    input.custom_headers = json!({"X-Api-Token":"header-secret"});
    let (status, body) = send(
        router.clone(),
        "PUT",
        &path,
        None,
        serde_json::to_value(&input).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let assert_response = |bytes: &[u8]| {
        let value: Value = serde_json::from_slice(bytes).unwrap();
        let model = if value.is_array() { &value[0] } else { &value };
        assert_eq!(
            model.get("api_key").and_then(Value::as_str),
            Some("upstream")
        );
        assert!(model.get("custom_headers").is_none());
    };
    assert_response(body.as_bytes());
    let (status, body) = send(
        router.clone(),
        "GET",
        "/__byok-api__/api/models",
        None,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_response(body.as_bytes());
    let mut edited = serde_json::to_value(&input).unwrap();
    edited["display_name"] = "Renamed".into();
    edited.as_object_mut().unwrap().remove("api_key");
    edited["custom_headers"] = Value::Null;
    assert_eq!(
        send(router.clone(), "PUT", &path, None, edited.clone())
            .await
            .0,
        StatusCode::OK
    );
    let updated = store.model(&model.model_hash).await.unwrap().unwrap();
    assert_eq!(updated.api_key, "upstream");
    assert_eq!(updated.custom_headers, input.custom_headers);
    edited["base_url"] = "https://other.example/v1".into();
    assert_eq!(
        send(router, "PUT", &path, None, edited).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn management_settings_enable_the_external_route_without_restart() {
    let (router, _provider, _store, _directory) = setup().await;
    let (status, body) = send(
        router.clone(),
        "GET",
        "/__byok-api__/api/settings/external-api",
        None,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["enabled"],
        false
    );
    let (status, _) = send(
        router.clone(),
        "PUT",
        "/__byok-api__/api/settings/external-api",
        None,
        json!({"enabled":true,"api_key":"changed-key"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        send(
            router,
            "GET",
            "/byok/v1/models",
            Some("changed-key"),
            json!({})
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn magpie_is_an_opt_in_provider_without_changing_manual_models() {
    let (router, _, store, _directory) = setup().await;
    let (status, body) = send(
        router,
        "GET",
        "/__byok-api__/api/providers/magpie",
        None,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), Value::Null);
    assert_eq!(store.models().await.unwrap().len(), 1);
}

async fn send(
    router: axum::Router,
    method: &str,
    path: &str,
    key: Option<&str>,
    body: Value,
) -> (StatusCode, String) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(key) = key {
        request = request.header(header::AUTHORIZATION, format!("Bearer {key}"));
    }
    let response = router
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn disabled_and_unauthorized_requests_cannot_list_models() {
    let (router, _provider, store, _directory) = setup().await;
    assert_eq!(
        send(
            router.clone(),
            "GET",
            "/byok/v1/models",
            Some("secret"),
            json!({})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        send(router.clone(), "GET", "/byok/v1/models", None, json!({}))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            router.clone(),
            "GET",
            "/byok/v1/models",
            Some("wrong"),
            json!({})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (status, body) = send(router, "GET", "/byok/v1/models", Some("secret"), json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["data"][0]["id"],
        "work/qwen/model"
    );
}

#[tokio::test]
async fn duplicate_public_model_ids_use_the_first_configured_model() {
    let (router, provider, store, _directory) = setup().await;
    let first = store.models().await.unwrap().remove(0);
    let mut duplicate = model_input();
    duplicate.sort_order = 1;
    duplicate.display_name = "Backup".into();
    duplicate.base_url = "https://backup.example.com/v1".into();
    store.create_model(&duplicate).await.unwrap();
    let mut distinct = model_input();
    distinct.sort_order = 2;
    distinct.model_id = "qwen/other".into();
    store.create_model(&distinct).await.unwrap();
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();

    let (status, body) = send(
        router.clone(),
        "GET",
        "/byok/v1/models",
        Some("secret"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let models = serde_json::from_str::<Value>(&body).unwrap();
    let ids = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["work/qwen/model", "work/qwen/other"]);

    provider.push(vec![
        ModelEvent::TextDelta("ok".into()),
        ModelEvent::Done(FinishReason::Stop),
    ]);
    let (status, body) = send(
        router,
        "POST",
        "/byok/v1/chat/completions",
        Some("secret"),
        json!({"model":"work/qwen/model","messages":[{"role":"user","content":"hello"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(provider.requests()[0].model.model_id, first.model_hash);
}

#[tokio::test]
async fn all_three_protocols_use_the_public_model_id() {
    let (router, provider, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    for (path, body) in [
        (
            "/byok/v1/chat/completions",
            json!({"model":"work/qwen/model","messages":[{"role":"user","content":"hello"}]}),
        ),
        (
            "/byok/v1/responses",
            json!({"model":"work/qwen/model","input":"hello"}),
        ),
        (
            "/byok/v1/messages",
            json!({"model":"work/qwen/model","max_tokens":100,"messages":[{"role":"user","content":"hello"}]}),
        ),
    ] {
        provider.push(vec![
            ModelEvent::TextStart,
            ModelEvent::TextDelta("world".into()),
            ModelEvent::TextEnd,
            ModelEvent::Done(FinishReason::Stop),
        ]);
        let (status, response) = send(router.clone(), "POST", path, Some("secret"), body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {response}");
        assert!(response.contains("world"), "{path}: {response}");
    }
    assert_eq!(provider.requests().len(), 3);
    assert!(provider
        .requests()
        .iter()
        .all(|request| request.model.model_id != "work/qwen/model"));
}

#[tokio::test]
async fn streaming_chat_returns_incremental_sse_and_tool_calls() {
    let (router, provider, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    provider.push(vec![
        ModelEvent::TextStart,
        ModelEvent::TextDelta("hello".into()),
        ModelEvent::TextEnd,
        ModelEvent::ToolCallStart {
            index: 0,
            call_id: "call_1".into(),
            name: "lookup".into(),
        },
        ModelEvent::ToolCallArgumentsDelta {
            index: 0,
            delta: "{\"q\":1}".into(),
        },
        ModelEvent::ToolCallEnd { index: 0 },
        ModelEvent::Done(FinishReason::ToolUse),
    ]);
    let (status, body) = send(router, "POST", "/byok/v1/chat/completions", Some("secret"),
        json!({"model":"work/qwen/model","stream":true,"messages":[{"role":"user","content":"hello"}]})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("chat.completion.chunk"));
    assert!(body.contains("lookup"));
    assert!(body.contains("tool_calls"));
    assert!(body.contains("[DONE]"));
}

#[tokio::test]
async fn chat_tool_result_keeps_the_assistant_function_name() {
    let (router, provider, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    provider.push(vec![
        ModelEvent::TextDelta("done".into()),
        ModelEvent::Done(FinishReason::Stop),
    ]);
    let body = json!({"model":"work/qwen/model","messages":[
        {"role":"user","content":"find it"},
        {"role":"assistant","tool_calls":[{"id":"call_1","type":"function","function":{"name":"lookup","arguments":"{\"q\":1}"}}]},
        {"role":"tool","tool_call_id":"call_1","content":"found"}
    ]});
    assert_eq!(
        send(
            router,
            "POST",
            "/byok/v1/chat/completions",
            Some("secret"),
            body
        )
        .await
        .0,
        StatusCode::OK
    );
    let requests = provider.requests();
    let ProjectedContent::ToolResult(result) = &requests[0].history[2].content else {
        panic!("expected tool result");
    };
    assert_eq!(result.name, "lookup");
}

#[tokio::test]
async fn responses_and_messages_stream_with_protocol_end_events() {
    let (router, provider, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    for (path, request, terminal) in [
        (
            "/byok/v1/responses",
            json!({"model":"work/qwen/model","input":"hello","stream":true}),
            "response.completed",
        ),
        (
            "/byok/v1/messages",
            json!({"model":"work/qwen/model","max_tokens":100,"messages":[{"role":"user","content":"hello"}],"stream":true}),
            "message_stop",
        ),
    ] {
        provider.push(vec![
            ModelEvent::TextDelta("world".into()),
            ModelEvent::Done(FinishReason::Stop),
        ]);
        let (status, body) = send(router.clone(), "POST", path, Some("secret"), request).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(terminal), "{path}: {body}");
    }
}

#[tokio::test]
async fn responses_stream_emits_complete_text_and_tool_item_lifecycles() {
    let (router, provider, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    provider.push(vec![
        ModelEvent::TextStart,
        ModelEvent::TextDelta("hello".into()),
        ModelEvent::TextEnd,
        ModelEvent::ToolCallStart {
            index: 0,
            call_id: "call_1".into(),
            name: "lookup".into(),
        },
        ModelEvent::ToolCallArgumentsDelta {
            index: 0,
            delta: "{\"q\":1}".into(),
        },
        ModelEvent::ToolCallEnd { index: 0 },
        ModelEvent::Done(FinishReason::ToolUse),
    ]);
    let (status, body) = send(
        router,
        "POST",
        "/byok/v1/responses",
        Some("secret"),
        json!({"model":"work/qwen/model","input":"hello","stream":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let events = body
        .lines()
        .filter_map(|line| line.strip_prefix("event: "))
        .collect::<Vec<_>>();
    assert_eq!(
        events,
        [
            "response.created",
            "response.in_progress",
            "response.output_item.added",
            "response.content_part.added",
            "response.output_text.delta",
            "response.output_text.done",
            "response.content_part.done",
            "response.output_item.done",
            "response.output_item.added",
            "response.function_call_arguments.delta",
            "response.function_call_arguments.done",
            "response.output_item.done",
            "response.completed",
        ]
    );
    assert!(body.contains("\"output_index\":1"), "{body}");

    let payloads: Vec<Value> = body
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(|raw| serde_json::from_str::<Value>(raw).unwrap())
        .collect();
    let msg_item_id = payloads
        .iter()
        .find(|p| p["type"] == "response.output_item.added" && p["output_index"] == 0)
        .and_then(|p| p["item"]["id"].as_str())
        .expect("message output_item.added must have item.id")
        .to_owned();
    for event_type in [
        "response.content_part.added",
        "response.output_text.delta",
        "response.output_text.done",
        "response.content_part.done",
    ] {
        let payload = payloads
            .iter()
            .find(|p| p["type"] == event_type)
            .unwrap_or_else(|| panic!("missing {event_type} in {body}"));
        assert_eq!(
            payload["item_id"].as_str(),
            Some(msg_item_id.as_str()),
            "{event_type} must carry message item_id: {payload}"
        );
    }

    let fc_item_id = payloads
        .iter()
        .find(|p| p["type"] == "response.output_item.added" && p["output_index"] == 1)
        .and_then(|p| p["item"]["id"].as_str())
        .expect("function_call output_item.added must have item.id")
        .to_owned();
    for event_type in [
        "response.function_call_arguments.delta",
        "response.function_call_arguments.done",
    ] {
        let payload = payloads
            .iter()
            .find(|p| p["type"] == event_type)
            .unwrap_or_else(|| panic!("missing {event_type} in {body}"));
        assert_eq!(
            payload["item_id"].as_str(),
            Some(fc_item_id.as_str()),
            "{event_type} must carry function_call item_id: {payload}"
        );
    }
}

#[tokio::test]
async fn messages_stream_closes_each_content_block_before_stopping() {
    let (router, provider, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    provider.push(vec![
        ModelEvent::TextStart,
        ModelEvent::TextDelta("hello".into()),
        ModelEvent::TextEnd,
        ModelEvent::ToolCallStart {
            index: 0,
            call_id: "call_1".into(),
            name: "lookup".into(),
        },
        ModelEvent::ToolCallArgumentsDelta {
            index: 0,
            delta: "{\"q\":1}".into(),
        },
        ModelEvent::ToolCallEnd { index: 0 },
        ModelEvent::Done(FinishReason::ToolUse),
    ]);
    let (status, body) = send(router, "POST", "/byok/v1/messages", Some("secret"),
        json!({"model":"work/qwen/model","max_tokens":100,"messages":[{"role":"user","content":"hello"}],"stream":true})).await;
    assert_eq!(status, StatusCode::OK);
    let events = body
        .lines()
        .filter_map(|line| line.strip_prefix("event: "))
        .collect::<Vec<_>>();
    assert_eq!(
        events,
        [
            "message_start",
            "content_block_start",
            "content_block_delta",
            "content_block_stop",
            "content_block_start",
            "content_block_delta",
            "content_block_stop",
            "message_delta",
            "message_stop",
        ]
    );
    assert!(body.contains("\"index\":1"), "{body}");
}

#[tokio::test]
async fn all_protocols_preserve_cached_usage_in_streaming_and_complete_responses() {
    let (router, provider, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    let usage = Usage {
        input_tokens: Some(1_000),
        context_input_tokens: Some(1_000),
        output_tokens: Some(50),
        total_tokens: Some(1_050),
        cache_read_tokens: Some(800),
        cache_write_tokens: Some(20),
        reasoning_tokens: Some(10),
    };
    for (path, request, usage_pointer, cached_pointer, expected_input) in [
        (
            "/byok/v1/chat/completions",
            json!({"model":"work/qwen/model","messages":[{"role":"user","content":"hello"}]}),
            "/usage",
            "/prompt_tokens_details/cached_tokens",
            1_000,
        ),
        (
            "/byok/v1/responses",
            json!({"model":"work/qwen/model","input":"hello"}),
            "/response/usage",
            "/input_tokens_details/cached_tokens",
            1_000,
        ),
        (
            "/byok/v1/messages",
            json!({"model":"work/qwen/model","max_tokens":100,"messages":[{"role":"user","content":"hello"}]}),
            "/usage",
            "/cache_read_input_tokens",
            180,
        ),
    ] {
        for stream in [false, true] {
            provider.push(vec![
                ModelEvent::TextDelta("world".into()),
                ModelEvent::Usage(usage),
                ModelEvent::Done(FinishReason::Stop),
            ]);
            let mut request = request.clone();
            request["stream"] = json!(stream);
            let (status, body) = send(router.clone(), "POST", path, Some("secret"), request).await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            let response = if stream {
                body.lines()
                    .filter_map(|line| line.strip_prefix("data: "))
                    .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                    .find(|event| match path {
                        "/byok/v1/chat/completions" => event.get("usage").is_some(),
                        "/byok/v1/responses" => event["type"] == "response.completed",
                        _ => event["type"] == "message_delta",
                    })
                    .unwrap_or_else(|| panic!("missing usage event in {path}: {body}"))
            } else {
                serde_json::from_str::<Value>(&body).unwrap()
            };
            let usage = response
                .pointer(if stream { usage_pointer } else { "/usage" })
                .unwrap();
            assert_eq!(
                usage.pointer(cached_pointer),
                Some(&json!(800)),
                "{path} stream={stream}: {body}"
            );
            let input_field = if path == "/byok/v1/chat/completions" {
                "prompt_tokens"
            } else {
                "input_tokens"
            };
            assert_eq!(
                usage[input_field], expected_input,
                "{path} stream={stream}: {body}"
            );
            if path == "/byok/v1/messages" {
                assert_eq!(usage["cache_creation_input_tokens"], 20, "{body}");
            }
            if stream && path == "/byok/v1/chat/completions" {
                let finished = body.find("\"finish_reason\":\"stop\"").unwrap();
                let usage_position = body.find("\"cached_tokens\":800").unwrap();
                let done = body.find("[DONE]").unwrap();
                assert!(finished < usage_position && usage_position < done, "{body}");
            }
        }
    }
}

#[tokio::test]
async fn all_entry_and_upstream_protocol_pairs_preserve_cache_usage() {
    let (_directory, store) = fixtures::temp_store().await;
    store.create_model(&model_input()).await.unwrap();
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    let runtime = PluginRuntime::managed().unwrap();
    let plugins = PluginRegistry::managed(store.clone(), runtime, "0.1.0".into()).unwrap();
    let fake = fake_provider::FakeProvider::default();
    let inner = byok::router(store.clone(), plugins.clone(), Arc::new(fake.clone()), None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move { axum::serve(listener, inner).await.unwrap() });

    for (order, group, model_type, endpoint) in [
        (1, "bridge-chat", ModelType::OpenAi, OPENAI_CHAT_ENDPOINT),
        (
            2,
            "bridge-responses",
            ModelType::OpenAi,
            OPENAI_RESPONSES_ENDPOINT,
        ),
        (3, "bridge-messages", ModelType::Anthropic, ""),
    ] {
        let mut model = model_input();
        model.sort_order = order;
        model.display_name = format!("Bridge {group}");
        model.group_name = Some(group.into());
        model.model_type = model_type;
        model.openai_endpoint = endpoint.into();
        model.base_url = format!("http://127.0.0.1:{port}/byok/v1");
        model.model_id = "work/qwen/model".into();
        model.api_key = "secret".into();
        store.create_model(&model).await.unwrap();
    }
    let provider = ProviderRouter::new(
        store.clone(),
        plugins.clone(),
        NetworkClients::new(store.clone()),
        Duration::from_secs(10),
        Duration::from_secs(10),
    );
    let outer = byok::router(
        store.clone(),
        plugins,
        Arc::new(provider),
        Some(byok::NativeForwarder::new(
            store.clone(),
            NetworkClients::new(store.clone()),
            Duration::from_secs(10),
            Duration::from_secs(10),
        )),
    );
    for (path, request) in [
        (
            "/byok/v1/chat/completions",
            json!({"messages":[{"role":"user","content":"hello"}],
                "tools":[{"type":"function","function":{"name":"lookup","description":"Look up a value","parameters":{"type":"object","properties":{"q":{"type":"string"}}}}}]}),
        ),
        (
            "/byok/v1/responses",
            json!({"input":"hello",
            "tools":[{"type":"function","name":"lookup","description":"Look up a value","parameters":{"type":"object","properties":{"q":{"type":"string"}}}}]}),
        ),
        (
            "/byok/v1/messages",
            json!({"max_tokens":100,"messages":[{"role":"user","content":"hello"}],
                "tools":[{"name":"lookup","description":"Look up a value","input_schema":{"type":"object","properties":{"q":{"type":"string"}}}}]}),
        ),
    ] {
        for group in ["bridge-chat", "bridge-responses", "bridge-messages"] {
            for stream in [false, true] {
                let prior_calls: HashSet<_> = store
                    .llm_calls(100)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|call| call.call_id)
                    .collect();
                fake.push(vec![
                    ModelEvent::TextStart,
                    ModelEvent::TextDelta("world".into()),
                    ModelEvent::TextEnd,
                    ModelEvent::ToolCallStart {
                        index: 0,
                        call_id: "call_1".into(),
                        name: "lookup".into(),
                    },
                    ModelEvent::ToolCallArgumentsDelta {
                        index: 0,
                        delta: "{\"q\":\"x\"}".into(),
                    },
                    ModelEvent::ToolCallEnd { index: 0 },
                    ModelEvent::Usage(Usage {
                        input_tokens: Some(1_000),
                        context_input_tokens: Some(1_000),
                        output_tokens: Some(50),
                        total_tokens: Some(1_050),
                        cache_read_tokens: Some(800),
                        ..Usage::default()
                    }),
                    ModelEvent::Done(FinishReason::ToolUse),
                ]);
                let mut request = request.clone();
                request["model"] = json!(format!("{group}/work/qwen/model"));
                request["stream"] = json!(stream);
                let (status, body) =
                    send(outer.clone(), "POST", path, Some("secret"), request).await;
                assert_eq!(
                    status,
                    StatusCode::OK,
                    "{path} -> {group} stream={stream}: {body}"
                );
                assert!(
                    body.contains("world"),
                    "{path} -> {group} stream={stream}: {body}"
                );
                assert!(
                    body.contains("lookup") && body.contains("call_1"),
                    "{path} -> {group} stream={stream}: {body}"
                );
                let requests = fake.requests();
                let forwarded = requests.last().unwrap();
                assert_eq!(
                    forwarded.prompt.tools.len(),
                    1,
                    "{path} -> {group} stream={stream}"
                );
                assert_eq!(
                    forwarded.prompt.tools[0].name, "lookup",
                    "{path} -> {group} stream={stream}"
                );
                let calls = store.llm_calls(100).await.unwrap();
                let call = calls
                    .iter()
                    .find(|call| {
                        call.display_name == format!("Bridge {group}")
                            && !prior_calls.contains(&call.call_id)
                    })
                    .unwrap();
                assert_eq!(
                    call.cache_read_tokens,
                    Some(800),
                    "{path} -> {group} stream={stream}"
                );
            }
        }
    }
    assert_eq!(fake.requests().len(), 18);
    server.abort();
}

#[tokio::test]
async fn model_discovery_reuses_saved_credentials_only_for_the_same_origin() {
    let (app, _, store, _directory) = setup().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let upstream = Router::new().route(
        "/v1/models",
        axum::routing::get(move |headers: HeaderMap| {
            sender.send(headers).unwrap();
            async { Json(json!({"data":[{"id":"listed-model"}]})) }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let mut input = model_input();
    input.base_url = format!("http://127.0.0.1:{port}");
    input.custom_headers_enabled = true;
    input.custom_headers = json!({"x-provider-token":"saved-header"});
    let model = store.create_model(&input).await.unwrap();
    let discover = |url: String| {
        send(
            app.clone(),
            "POST",
            "/__byok-api__/api/models/discover",
            None,
            json!({"type":"openai", "model_hash": model.model_hash, "base_url": url,
                "api_key":"", "custom_headers_enabled":true, "custom_headers":null}),
        )
    };
    let (status, body) = discover(input.base_url).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["models"],
        json!(["listed-model"])
    );
    let headers = requests.try_recv().unwrap();
    assert_eq!(headers[header::AUTHORIZATION], "Bearer upstream");
    assert_eq!(headers["x-provider-token"], "saved-header");
    let (status, _) = discover(format!("http://localhost:{port}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(requests.try_recv().is_err());
    server.abort();
}

#[tokio::test]
async fn matching_http_protocols_forward_native_requests_and_responses() {
    let (directory, store) = fixtures::temp_store().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    let runtime = PluginRuntime::managed().unwrap();
    let plugins = PluginRegistry::managed(store.clone(), runtime, "0.1.0".into()).unwrap();
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<(HeaderMap, Value)>();
    let upstream = Router::new().route(
        "/{*path}",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let sender = sender.clone();
            async move {
                sender.send((headers, body.clone())).unwrap();
                if body["native_error"] == true {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({"error":"native-rate-limit"})),
                    )
                        .into_response();
                }
                if body["stream"] == true {
                    (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        "data: {\"native_marker\":\"untouched-stream\"}\n\n",
                    )
                        .into_response()
                } else {
                    Json(json!({"native_marker":"untouched-complete","echo":body})).into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    for (order, group, model_type, endpoint, path, request) in [
        (
            1,
            "chat",
            ModelType::OpenAi,
            OPENAI_CHAT_ENDPOINT,
            "/byok/v1/chat/completions",
            json!({"messages":[{"role":"user","content":"hi"}],"native_extension":{"keep":1}}),
        ),
        (
            2,
            "responses",
            ModelType::OpenAi,
            OPENAI_RESPONSES_ENDPOINT,
            "/byok/v1/responses",
            json!({"input":[{"type":"native_unsupported","value":1}],"native_extension":{"keep":2}}),
        ),
        (
            3,
            "messages",
            ModelType::Anthropic,
            "",
            "/byok/v1/messages",
            json!({"max_tokens":100,"messages":[{"role":"user","content":[{"type":"document","source":{"type":"url","url":"https://example.com"}}]}],"native_extension":{"keep":3}}),
        ),
    ] {
        let mut model = model_input();
        model.sort_order = order;
        model.group_name = Some(group.into());
        model.model_type = model_type;
        model.openai_endpoint = endpoint.into();
        model.base_url = format!("http://127.0.0.1:{port}/byok/v1");
        model.model_id = "native-model".into();
        store.create_model(&model).await.unwrap();
        for stream in [false, true] {
            let mut request = request.clone();
            request["model"] = json!(format!("{group}/native-model"));
            request["stream"] = json!(stream);
            let (status, body) = send(
                byok::router(
                    store.clone(),
                    plugins.clone(),
                    Arc::new(fake_provider::FakeProvider::default()),
                    Some(byok::NativeForwarder::new(
                        store.clone(),
                        NetworkClients::new(store.clone()),
                        Duration::from_secs(10),
                        Duration::from_secs(10),
                    )),
                ),
                "POST",
                path,
                Some("secret"),
                request.clone(),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{path} stream={stream}: {body}");
            if stream {
                assert_eq!(body, "data: {\"native_marker\":\"untouched-stream\"}\n\n");
            } else {
                assert_eq!(
                    serde_json::from_str::<Value>(&body).unwrap()["native_marker"],
                    "untouched-complete"
                );
            }
            let (upstream_headers, forwarded) = receiver.recv().await.unwrap();
            request["model"] = json!("native-model");
            assert_eq!(forwarded, request);
            if model_type == ModelType::Anthropic {
                assert_eq!(upstream_headers["x-api-key"], "upstream");
                assert_eq!(upstream_headers["anthropic-version"], "2023-06-01");
                assert!(!upstream_headers.contains_key(header::AUTHORIZATION));
            } else {
                assert_eq!(upstream_headers[header::AUTHORIZATION], "Bearer upstream");
                assert!(!upstream_headers.contains_key("x-api-key"));
            }
        }
    }
    let mut error_request = json!({"model":"chat/native-model","messages":[],"native_error":true});
    let (status, body) = send(
        byok::router(
            store.clone(),
            plugins,
            Arc::new(fake_provider::FakeProvider::default()),
            Some(byok::NativeForwarder::new(
                store.clone(),
                NetworkClients::new(store.clone()),
                Duration::from_secs(10),
                Duration::from_secs(10),
            )),
        ),
        "POST",
        "/byok/v1/chat/completions",
        Some("secret"),
        error_request.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["error"],
        "native-rate-limit"
    );
    error_request["model"] = json!("native-model");
    assert_eq!(receiver.recv().await.unwrap().1, error_request);
    server.abort();
    drop(directory);
}

#[tokio::test]
async fn the_control_api_never_serves_promotions_or_contacts_the_ad_service() {
    let (router, _provider, _store, _directory) = setup().await;

    let promotions = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/__byok-api__/api/promotions")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(promotions.status(), StatusCode::NOT_FOUND);

    let image = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/__byok-api__/api/promotions/images/00.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(image.status(), StatusCode::NOT_FOUND);

    let dismissal = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/__byok-api__/api/promotions/any-ad/dismissals")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"reason":"no ads"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dismissal.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn requests_with_1m_context_suffix_resolve_to_the_configured_model() {
    let (router, provider, store, _directory) = setup().await;
    let first = store.models().await.unwrap().remove(0);
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();

    for requested_model in ["work/qwen/model[1m]", "qwen/model[1M]"] {
        provider.push(vec![
            ModelEvent::TextStart,
            ModelEvent::TextDelta("ok".into()),
            ModelEvent::TextEnd,
            ModelEvent::Done(FinishReason::Stop),
        ]);
        let (status, body) = send(
            router.clone(),
            "POST",
            "/byok/v1/messages",
            Some("secret"),
            json!({
                "model": requested_model,
                "max_tokens": 64,
                "messages": [{"role": "user", "content": "hi"}]
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{requested_model}: {body}");
        let parsed: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["model"], requested_model);
    }
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].model.model_id, first.model_hash);
    assert_eq!(requests[1].model.model_id, first.model_hash);
}

#[tokio::test]
async fn external_requests_derive_stable_uuid_conversation_id_from_codex_and_claude_sessions() {
    let (router, provider, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();

    let codex_session = "550e8400-e29b-41d4-a716-446655440000";
    for prompt in ["turn 1", "turn 2"] {
        provider.push(vec![
            ModelEvent::TextDelta("ack".into()),
            ModelEvent::Done(FinishReason::Stop),
        ]);
        let request = Request::builder()
            .method("POST")
            .uri("/byok/v1/responses")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, "Bearer secret")
            .header("session_id", codex_session)
            .body(Body::from(
                json!({"model": "work/qwen/model", "input": prompt}).to_string(),
            ))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    let claude_meta = "user_abc123_account_def456_session_chat-thread-99";
    for prompt in ["claude turn 1", "claude turn 2"] {
        provider.push(vec![
            ModelEvent::TextDelta("ack".into()),
            ModelEvent::Done(FinishReason::Stop),
        ]);
        let (status, body) = send(
            router.clone(),
            "POST",
            "/byok/v1/messages",
            Some("secret"),
            json!({
                "model": "work/qwen/model",
                "max_tokens": 64,
                "metadata": { "user_id": claude_meta },
                "messages": [{"role": "user", "content": prompt}]
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    let invocations = provider.invocations();
    assert_eq!(invocations.len(), 4);
    assert_ne!(invocations[0].call_id, invocations[1].call_id);
    assert!(invocations[0].run_id.starts_with("external-api:codex:"));
    assert_eq!(invocations[0].conversation_id, codex_session);
    assert_eq!(invocations[1].conversation_id, codex_session);

    assert_ne!(invocations[2].call_id, invocations[3].call_id);
    assert!(invocations[2]
        .run_id
        .starts_with("external-api:claude_code:"));
    assert_eq!(
        invocations[2].conversation_id,
        invocations[3].conversation_id
    );
    assert!(uuid::Uuid::parse_str(&invocations[2].conversation_id).is_ok());
    assert_ne!(
        invocations[0].conversation_id,
        invocations[2].conversation_id
    );
}

#[tokio::test]
async fn anthropic_count_tokens_endpoint_estimates_system_tools_and_messages_with_auth_check() {
    let (router, _provider, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();

    let (unauth_status, _) = send(
        router.clone(),
        "POST",
        "/byok/v1/messages/count_tokens",
        None,
        json!({"model": "work/qwen/model", "messages": [{"role": "user", "content": "hello"}]}),
    )
    .await;
    assert_eq!(unauth_status, StatusCode::UNAUTHORIZED);

    let (status_small, body_small) = send(
        router.clone(),
        "POST",
        "/byok/v1/messages/count_tokens",
        Some("secret"),
        json!({"model": "work/qwen/model", "messages": [{"role": "user", "content": "hello"}]}),
    )
    .await;
    assert_eq!(status_small, StatusCode::OK, "{body_small}");
    let small_tokens = serde_json::from_str::<Value>(&body_small).unwrap()["input_tokens"]
        .as_u64()
        .unwrap();
    assert!(small_tokens > 0);

    let (status_large, body_large) = send(
        router,
        "POST",
        "/byok/v1/messages/count_tokens",
        Some("secret"),
        json!({
            "model": "work/qwen/model",
            "system": "You are a careful coding agent with detailed rules.",
            "tools": [{
                "name": "bash",
                "description": "Execute a shell command in the workspace",
                "input_schema": {"type": "object", "properties": {"command": {"type": "string"}}}
            }],
            "messages": [{"role": "user", "content": "hello"}]
        }),
    )
    .await;
    assert_eq!(status_large, StatusCode::OK, "{body_large}");
    let large_tokens = serde_json::from_str::<Value>(&body_large).unwrap()["input_tokens"]
        .as_u64()
        .unwrap();
    assert!(large_tokens > small_tokens);
}

#[tokio::test]
async fn codex_responses_round_trips_developer_messages_parallel_tools_and_reasoning_replay() {
    let (router, provider, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();

    // Turn 1: stream thinking + cross-provider replay state + two parallel tool calls.
    provider.push(vec![
        ModelEvent::ThinkingStart,
        ModelEvent::ThinkingDelta("plan first".into()),
        ModelEvent::ThinkingEnd,
        ModelEvent::ToolCallStart {
            index: 0,
            call_id: "call_a".into(),
            name: "read_file".into(),
        },
        ModelEvent::ToolCallArgumentsDelta {
            index: 0,
            delta: "{\"path\":\"a.rs\"}".into(),
        },
        ModelEvent::ToolCallEnd { index: 0 },
        ModelEvent::ToolCallStart {
            index: 1,
            call_id: "call_b".into(),
            name: "read_file".into(),
        },
        ModelEvent::ToolCallArgumentsDelta {
            index: 1,
            delta: "{\"path\":\"b.rs\"}".into(),
        },
        ModelEvent::ToolCallEnd { index: 1 },
        ModelEvent::ProviderReplayState(cursor_server::model::ProviderReplayState {
            provider_kind: "antigravity".into(),
            value: json!({"modelFamily": "gemini-4", "thoughtSignature": "sig-xyz"}),
        }),
        ModelEvent::Done(FinishReason::ToolUse),
    ]);

    let (status1, sse1) = send(
        router.clone(),
        "POST",
        "/byok/v1/responses",
        Some("secret"),
        json!({
            "model": "work/qwen/model",
            "stream": true,
            "instructions": "base instructions",
            "reasoning": { "effort": "high", "summary": "auto" },
            "input": [
                {
                    "type": "message",
                    "role": "developer",
                    "content": [{"type": "input_text", "text": "workspace rules"}]
                },
                {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "inspect both files"}]
                }
            ]
        }),
    )
    .await;
    assert_eq!(status1, StatusCode::OK, "{sse1}");
    assert!(
        sse1.contains("response.reasoning_summary_text.delta"),
        "{sse1}"
    );
    let completed = sse1
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| event["type"] == "response.completed")
        .expect("response.completed event");
    let output_items = completed["response"]["output"].as_array().unwrap();
    let reasoning_item = output_items
        .iter()
        .find(|item| item["type"] == "reasoning")
        .expect("reasoning output item");
    assert!(reasoning_item["encrypted_content"]
        .as_str()
        .unwrap()
        .starts_with("byok1:"));

    let turn1_req = &provider.requests()[0];
    assert_eq!(
        turn1_req.prompt.instructions,
        "base instructions\nworkspace rules"
    );
    assert!(turn1_req.model.reasoning.enabled);
    assert_eq!(turn1_req.model.reasoning.effort.as_deref(), Some("high"));

    // Turn 2: Codex echoes reasoning item + parallel function_call items + outputs + mid-turn developer note.
    let mut turn2_input = vec![
        json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "inspect both files"}]}),
        reasoning_item.clone(),
    ];
    for item in output_items
        .iter()
        .filter(|item| item["type"] == "function_call")
    {
        turn2_input.push(item.clone());
    }
    turn2_input
        .push(json!({"type": "function_call_output", "call_id": "call_a", "output": "fn a() {}"}));
    turn2_input
        .push(json!({"type": "function_call_output", "call_id": "call_b", "output": "fn b() {}"}));
    turn2_input.push(json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "note: read-only"}]}));

    provider.push(vec![
        ModelEvent::TextDelta("both checked".into()),
        ModelEvent::Done(FinishReason::Stop),
    ]);
    let (status2, body2) = send(
        router,
        "POST",
        "/byok/v1/responses",
        Some("secret"),
        json!({
            "model": "work/qwen/model",
            "input": turn2_input
        }),
    )
    .await;
    assert_eq!(status2, StatusCode::OK, "{body2}");

    let turn2_req = &provider.requests()[1];
    // Expect: [User("inspect both files"), Assistant(2 merged calls + replay_state), Tool(a), Tool(b), User("note: read-only")]
    assert_eq!(turn2_req.history.len(), 5);
    let ProjectedContent::Assistant {
        thinking,
        replay_state,
        calls,
        ..
    } = &turn2_req.history[1].content
    else {
        panic!("expected coalesced assistant turn");
    };
    assert_eq!(thinking, "plan first");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].index, 0);
    assert_eq!(calls[1].index, 1);
    let replay = replay_state.as_ref().expect("restored replay state");
    assert_eq!(replay.provider_kind, "antigravity");
    assert_eq!(replay.value["thoughtSignature"], "sig-xyz");
}

#[tokio::test]
async fn claude_messages_round_trips_thinking_replay_tool_result_images_and_effort() {
    let (router, provider, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();

    // Turn 1: stream thinking + text + tool_use + replay_state.
    provider.push(vec![
        ModelEvent::ThinkingStart,
        ModelEvent::ThinkingDelta("deep thought".into()),
        ModelEvent::ThinkingEnd,
        ModelEvent::TextStart,
        ModelEvent::TextDelta("checking screenshot".into()),
        ModelEvent::TextEnd,
        ModelEvent::ToolCallStart {
            index: 0,
            call_id: "toolu_1".into(),
            name: "screenshot".into(),
        },
        ModelEvent::ToolCallArgumentsDelta {
            index: 0,
            delta: "{}".into(),
        },
        ModelEvent::ToolCallEnd { index: 0 },
        ModelEvent::ProviderReplayState(cursor_server::model::ProviderReplayState {
            provider_kind: "zed_anthropic".into(),
            value: json!({"signature": "zed-sig-99"}),
        }),
        ModelEvent::Done(FinishReason::ToolUse),
    ]);

    let (status1, sse1) = send(
        router.clone(),
        "POST",
        "/byok/v1/messages",
        Some("secret"),
        json!({
            "model": "work/qwen/model",
            "stream": true,
            "max_tokens": 4096,
            "thinking": { "type": "adaptive" },
            "output_config": { "effort": "high" },
            "messages": [{"role": "user", "content": "take a screenshot"}]
        }),
    )
    .await;
    assert_eq!(status1, StatusCode::OK, "{sse1}");
    assert!(sse1.contains("\"type\":\"thinking_delta\""), "{sse1}");

    let turn1_req = &provider.requests()[0];
    assert!(turn1_req.model.reasoning.enabled);
    assert_eq!(turn1_req.model.reasoning.effort.as_deref(), Some("high"));

    // Extract streamed content blocks (thinking, text, tool_use, redacted_thinking) to replay in Turn 2.
    let data_events: Vec<Value> = sse1
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect();
    let redacted_data = data_events
        .iter()
        .find(|ev| {
            ev["type"] == "content_block_start"
                && ev["content_block"]["type"] == "redacted_thinking"
        })
        .and_then(|ev| ev["content_block"]["data"].as_str())
        .expect("redacted_thinking replay carrier")
        .to_owned();

    // Turn 2: Claude Code sends back thinking + redacted_thinking + tool_use, and a tool_result with an image!
    let png_base64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    provider.push(vec![
        ModelEvent::TextDelta("looks good".into()),
        ModelEvent::Done(FinishReason::Stop),
    ]);
    let (status2, body2) = send(
        router,
        "POST",
        "/byok/v1/messages",
        Some("secret"),
        json!({
            "model": "work/qwen/model",
            "max_tokens": 1024,
            "messages": [
                {"role": "user", "content": "take a screenshot"},
                {
                    "role": "assistant",
                    "content": [
                        {"type": "thinking", "thinking": "deep thought", "signature": "byok1:none"},
                        {"type": "text", "text": "checking screenshot"},
                        {"type": "tool_use", "id": "toolu_1", "name": "screenshot", "input": {}},
                        {"type": "redacted_thinking", "data": redacted_data}
                    ]
                },
                {
                    "role": "user",
                    "content": [
                        {
                            "type": "tool_result",
                            "tool_use_id": "toolu_1",
                            "content": [
                                {"type": "text", "text": "captured 1x1"},
                                {
                                    "type": "image",
                                    "source": {
                                        "type": "base64",
                                        "media_type": "image/png",
                                        "data": png_base64
                                    }
                                }
                            ]
                        }
                    ]
                }
            ]
        }),
    )
    .await;
    assert_eq!(status2, StatusCode::OK, "{body2}");

    let turn2_req = &provider.requests()[1];
    assert_eq!(turn2_req.history.len(), 3);
    let ProjectedContent::Assistant {
        text,
        thinking,
        replay_state,
        calls,
    } = &turn2_req.history[1].content
    else {
        panic!("expected assistant message");
    };
    assert_eq!(thinking, "deep thought");
    assert_eq!(text, "checking screenshot");
    assert_eq!(calls.len(), 1);
    let replay = replay_state
        .as_ref()
        .expect("restored zed_anthropic replay");
    assert_eq!(replay.provider_kind, "zed_anthropic");
    assert_eq!(replay.value["signature"], "zed-sig-99");

    let ProjectedContent::ToolResult(tool_res) = &turn2_req.history[2].content else {
        panic!("expected tool result");
    };
    assert_eq!(tool_res.content, "captured 1x1");
    assert_eq!(tool_res.provider_parts.len(), 2);
    assert!(matches!(
        &tool_res.provider_parts[1],
        cursor_server::model::ContentPart::Image { mime_type, .. } if mime_type == "image/png"
    ));
}

#[tokio::test]
async fn responses_endpoint_accepts_multi_megabyte_payloads_above_default_axum_limit() {
    let (router, provider, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    provider.push(vec![
        ModelEvent::TextDelta("reviewed video frames".into()),
        ModelEvent::Done(FinishReason::Stop),
    ]);

    // 3 MiB text/image history exceeds Axum's 2 MiB default Json body limit.
    let large_context = "A".repeat(3 * 1024 * 1024);
    let (status, body) = send(
        router,
        "POST",
        "/byok/v1/responses",
        Some("secret"),
        json!({
            "model": "work/qwen/model",
            "input": large_context,
            "stream": false
        }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "expected 200 OK, got {status}: {body}"
    );
}
