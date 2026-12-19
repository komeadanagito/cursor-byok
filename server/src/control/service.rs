//! Implements control API routing and shared state.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Instant,
};

use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::StreamExt;
use reqwest::header::{HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    local_app::CursorHarness,
    model::{
        ContentPart, CredentialRedactor, CursorRunTraceArtifact, CursorRunTraceSummary,
        LlmCallRequest, LlmCallResponseChunk, LlmCallSummary, ModelConfig, ModelConfigInput,
        ModelInvocation, ModelPrice, ModelPriceEntry, ModelRequest, ModelSpec, ModelType, Overview,
        ProjectedContent, ProjectedMessage, PromptSpec, ProviderType, Role,
    },
    plugin::{PluginDescriptor, PluginRegistry, PluginRuntime, PluginRuntimeStatus},
    provider::{is_valid_response_event, ModelEvent, Provider},
    store::{
        ClearStorageResult, CommitSettings, DesktopSettings, ExternalApiSettings, PortSettings,
        ProxySettings, ProxySettingsInput, StatisticsStorage, StatisticsStorageScope, Store,
        TabSettings, ZedHarnessSettings,
    },
    Error, Result,
};

#[derive(Clone)]
pub struct ControlService {
    pub(super) magpie: crate::provider::magpie::Magpie,
    pub(super) antigravity: Option<crate::provider::acp::Antigravity>,
    remote: crate::remote::RemoteControl,
    store: Store,
    cursor_harness: CursorHarness,
    provider: Arc<dyn Provider>,
    plugin_runtime: PluginRuntime,
    plugins: PluginRegistry,
    clients: crate::network::NetworkClients,
    app_version: String,
    model_tests: Arc<Mutex<BTreeMap<String, CancellationToken>>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiscoveredModels {
    pub models: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LegacyModelImportResult {
    pub imported: usize,
    pub skipped: usize,
    pub total: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct LegacyModelImportPreview {
    pub source: String,
    pub total: usize,
    pub new_models: usize,
    pub existing_models: usize,
    pub models: Vec<LegacyModelImportPreviewItem>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LegacyModelImportPreviewItem {
    pub model_hash: String,
    pub display_name: String,
    pub model_id: String,
    #[serde(rename = "type")]
    pub model_type: ModelType,
    pub existing: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ModelDiscoveryInput {
    pub model_hash: Option<String>,
    #[serde(rename = "type")]
    pub model_type: ModelType,
    pub base_url: String,
    pub api_key: String,
    #[serde(default)]
    pub custom_headers_enabled: bool,
    #[serde(default = "empty_json_object")]
    pub custom_headers: serde_json::Value,
}

fn empty_json_object() -> serde_json::Value {
    serde_json::json!({})
}

fn empty_json_object_ref() -> &'static serde_json::Value {
    static EMPTY: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    EMPTY.get_or_init(empty_json_object)
}

#[derive(Clone, Debug, Serialize)]
pub struct ModelConnectivityResult {
    pub duration_ms: u64,
    pub first_valid_response_ms: Option<u64>,
    pub output_tokens: u64,
    pub tokens_per_second: f64,
    pub tokens_estimated: bool,
    pub output: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct CallDetail {
    pub call: CallSummary,
    pub request: Option<LlmCallRequest>,
    pub response_chunks: Vec<LlmCallResponseChunk>,
    pub cursor_trace: Option<CursorTraceDetail>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CallSummary {
    #[serde(flatten)]
    pub call: LlmCallSummary,
    pub call_kind: &'static str,
    pub route: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct CursorTraceDetail {
    pub trace: CursorRunTraceSummary,
    pub artifacts: Vec<CursorTraceArtifactDetail>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CursorTraceArtifactDetail {
    pub seq: i64,
    pub artifact_type: String,
    pub source: String,
    pub metadata: serde_json::Value,
    pub created_at_ms: i64,
    pub byte_count: usize,
    pub encoding: &'static str,
    pub data: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct ObservabilitySettings {
    pub detailed: bool,
}

impl ControlService {
    pub fn new(
        store: Store,
        provider: Arc<dyn Provider>,
        plugin_runtime: PluginRuntime,
        plugins: PluginRegistry,
        clients: crate::network::NetworkClients,
        remote: crate::remote::RemoteControl,
        app_version: String,
    ) -> Result<Self> {
        Ok(Self {
            cursor_harness: CursorHarness::new(store.clone(), app_version.clone())?,
            magpie: crate::provider::magpie::Magpie::managed(store.clone())?,
            antigravity: None,
            remote,
            store,
            provider,
            plugin_runtime,
            plugins,
            clients,
            app_version,
            model_tests: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    pub fn with_acp(mut self, acp_pool: Arc<crate::provider::acp::AcpPool>) -> Self {
        self.antigravity = Some(crate::provider::acp::Antigravity::new(
            self.store.clone(),
            acp_pool,
        ));
        self
    }

    pub(crate) fn magpie(&self) -> &crate::provider::magpie::Magpie {
        &self.magpie
    }

    pub(crate) fn remote(&self) -> &crate::remote::RemoteControl {
        &self.remote
    }

    pub fn cursor_harness(&self) -> &CursorHarness {
        &self.cursor_harness
    }

    pub async fn plugins(&self) -> Vec<PluginDescriptor> {
        self.plugins.plugins().await
    }

    pub async fn plugin_oauth_begin(
        &self,
        plugin_id: &str,
        resource_type: &str,
        method_id: &str,
    ) -> Result<crate::plugin::OAuthBeginResponse> {
        self.plugins
            .oauth_begin(plugin_id, resource_type, method_id)
            .await
    }

    pub async fn plugin_oauth_poll(
        &self,
        session_id: &str,
    ) -> Result<crate::plugin::OAuthPollResponse> {
        let result = self.plugins.oauth_poll(session_id).await?;
        super::zed::refresh_if_enabled(&self.store, &self.plugins).await;
        Ok(result)
    }

    pub async fn plugin_import(
        &self,
        plugin_id: &str,
        resource_type: &str,
        files: serde_json::Value,
    ) -> Result<crate::plugin::ImportResponse> {
        let result = self
            .plugins
            .import_resources(plugin_id, resource_type, files)
            .await?;
        super::zed::refresh_if_enabled(&self.store, &self.plugins).await;
        Ok(result)
    }

    pub async fn migration_export(&self) -> Result<super::migration::MigrationFile> {
        use super::migration::{MigrationFile, MigrationPluginResources, FORMAT, VERSION};

        let models = self
            .store
            .models()
            .await?
            .iter()
            .map(crate::model::ModelConfigInput::from)
            .collect();
        let mut plugin_resources = Vec::new();
        for plugin in self.plugins.plugins().await {
            for resource in &plugin.resources {
                let value = self
                    .plugins
                    .export_resources(&plugin.id, &resource.resource_type)
                    .await?;
                let accounts = value
                    .get("accounts")
                    .and_then(serde_json::Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if accounts.is_empty() {
                    continue;
                }
                plugin_resources.push(MigrationPluginResources {
                    plugin_id: plugin.id.clone(),
                    resource_type: resource.resource_type.clone(),
                    accounts,
                });
            }
        }
        Ok(MigrationFile {
            format: FORMAT.into(),
            version: VERSION,
            app_version: self.app_version.clone(),
            exported_at_ms: chrono::Utc::now().timestamp_millis(),
            models,
            plugin_resources,
        })
    }

    /// Applies an exported file. Duplicate models are skipped so importing onto
    /// a machine that is already partly configured is safe to repeat.
    pub async fn migration_import(
        &self,
        file: super::migration::MigrationFile,
    ) -> Result<super::migration::MigrationResult> {
        use super::migration::{MigrationResult, FORMAT, VERSION};

        if file.format != FORMAT {
            return Err(Error::Config(format!(
                "not a {FORMAT} file: {}",
                file.format
            )));
        }
        if file.version > VERSION {
            return Err(Error::Config(format!(
                "migration file version {} is newer than this app supports ({VERSION})",
                file.version
            )));
        }
        let models_total = file.models.len();
        let models_added = self.store.create_models_if_missing(&file.models).await?;
        let mut resources_added = 0;
        let mut resources_updated = 0;
        let mut warnings = Vec::new();
        for group in &file.plugin_resources {
            // Feed the accounts back through the plugin's own import parser,
            // so the destination applies the same validation as a hand import.
            let files = serde_json::json!([{
                "name": format!("{}-{}.json", group.plugin_id, group.resource_type),
                "content": serde_json::to_string(&serde_json::json!({"accounts": group.accounts}))?,
            }]);
            match self
                .plugins
                .import_resources(&group.plugin_id, &group.resource_type, files)
                .await
            {
                Ok(response) => {
                    resources_added += response.added;
                    resources_updated += response.updated;
                    warnings.extend(response.warnings);
                    if let Some(error) = response.model_sync_error {
                        warnings.push(format!("{}: {error}", group.plugin_id));
                    }
                }
                Err(error) => warnings.push(format!("{}: {error}", group.plugin_id)),
            }
        }
        Ok(MigrationResult {
            models_added,
            models_total,
            resources_added,
            resources_updated,
            warnings,
        })
    }

    pub async fn plugin_export_resources(
        &self,
        plugin_id: &str,
        resource_type: &str,
    ) -> Result<serde_json::Value> {
        self.plugins
            .export_resources(plugin_id, resource_type)
            .await
    }

    pub async fn plugin_refresh_resource(
        &self,
        plugin_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<()> {
        self.plugins
            .refresh_resource(plugin_id, resource_type, resource_id)
            .await
    }

    pub async fn plugin_resource_action(
        &self,
        plugin_id: &str,
        resource_type: &str,
        resource_id: &str,
        action_id: &str,
        input: serde_json::Value,
    ) -> Result<serde_json::Value> {
        self.plugins
            .resource_action(plugin_id, resource_type, resource_id, action_id, input)
            .await
    }

    pub async fn plugin_delete_resource(
        &self,
        plugin_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<()> {
        self.plugins
            .delete_resource(plugin_id, resource_type, resource_id)
            .await?;
        super::zed::refresh_if_enabled(&self.store, &self.plugins).await;
        Ok(())
    }

    pub async fn plugin_sync_models(&self, plugin_id: &str, provider_id: &str) -> Result<usize> {
        let count = self.plugins.sync_models(plugin_id, provider_id).await?;
        super::zed::refresh_if_enabled(&self.store, &self.plugins).await;
        Ok(count)
    }

    pub async fn plugin_set_model_enabled(
        &self,
        plugin_id: &str,
        provider_id: &str,
        model_id: &str,
        enabled: bool,
    ) -> Result<()> {
        self.plugins
            .set_model_enabled(plugin_id, provider_id, model_id, enabled)
            .await?;
        super::zed::refresh_if_enabled(&self.store, &self.plugins).await;
        Ok(())
    }

    pub async fn remove_plugin_configuration(&self, plugin_id: &str) -> Result<()> {
        self.plugins.remove(plugin_id).await?;
        super::zed::refresh_if_enabled(&self.store, &self.plugins).await;
        Ok(())
    }

    pub fn plugin_runtime_status(&self) -> PluginRuntimeStatus {
        self.plugin_runtime.status()
    }

    pub fn initialize_plugin_runtime(&self) -> PluginRuntimeStatus {
        self.plugin_runtime.initialize(self.store.clone())
    }

    pub fn cancel_plugin_runtime_initialization(&self) -> PluginRuntimeStatus {
        self.plugin_runtime.cancel_initialization()
    }

    pub async fn models(&self) -> Result<Vec<ModelConfig>> {
        self.store.configured_models().await
    }

    pub async fn overview(
        &self,
        start_ms: Option<i64>,
        end_ms: Option<i64>,
        model_hashes: Option<&str>,
        bucket_ms: Option<i64>,
    ) -> Result<Overview> {
        self.store
            .overview(start_ms, end_ms, model_hashes, bucket_ms)
            .await
    }

    pub async fn create_models(&self, models: &[ModelConfigInput]) -> Result<Vec<ModelConfig>> {
        let created = self.store.create_models(models).await?;
        super::zed::refresh_if_enabled(&self.store, &self.plugins).await;
        self.unhide_cursor_models_if_taken_over(
            &created
                .iter()
                .map(|model| model.model_hash.clone())
                .collect::<Vec<_>>(),
        )
        .await;
        Ok(created)
    }

    pub(super) async fn create_model_items(
        &self,
        items: &[super::models::SaveModelItem],
    ) -> Result<Vec<ModelConfig>> {
        let mut resolved = Vec::with_capacity(items.len());
        for item in items {
            let mut input = item.model.clone();
            if let Some(source_hash) = item
                .source_model_hash
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                self.store
                    .inherit_same_origin_headers(source_hash, &mut input)
                    .await?;
            }
            resolved.push(input);
        }
        self.create_models(&resolved).await
    }

    pub async fn reorder_models(&self, model_hashes: &[String]) -> Result<Vec<ModelConfig>> {
        self.store.reorder_models(model_hashes).await?;
        super::zed::refresh_if_enabled(&self.store, &self.plugins).await;
        self.models().await
    }

    pub async fn delete_model(&self, model_hash: &str) -> Result<()> {
        self.store.delete_model(model_hash).await?;
        super::zed::refresh_if_enabled(&self.store, &self.plugins).await;
        Ok(())
    }

    pub async fn update_model(
        &self,
        model_hash: &str,
        input: &ModelConfigInput,
    ) -> Result<ModelConfig> {
        let updated = self.store.update_model(model_hash, input).await?;
        super::zed::refresh_if_enabled(&self.store, &self.plugins).await;
        self.unhide_cursor_models_if_taken_over(std::slice::from_ref(&updated.model_hash))
            .await;
        Ok(updated)
    }

    async fn unhide_cursor_models_if_taken_over(&self, model_hashes: &[String]) {
        if !self.store.cursor_takeover_enabled().await.unwrap_or(false) {
            return;
        }
        if let Err(error) =
            crate::local_app::account::clear_disabled_manual_models(model_hashes).await
        {
            tracing::warn!(%error, "failed to clear auto-disabled manual BYOK models in Cursor state");
        }
    }

    pub async fn zed_harness_settings(&self) -> Result<ZedHarnessSettings> {
        self.store.zed_harness_settings().await
    }

    pub async fn set_zed_harness_settings(
        &self,
        settings: &ZedHarnessSettings,
    ) -> Result<ZedHarnessSettings> {
        self.store.set_zed_harness_settings(settings).await
    }

    pub async fn public_gateway_models(&self) -> Result<Vec<crate::api::byok::PublicGatewayModel>> {
        crate::api::byok::public_models(&self.store, &self.plugins).await
    }

    pub async fn test_model(
        &self,
        model_hash: &str,
        test_id: &str,
    ) -> Result<ModelConnectivityResult> {
        let cancellation = CancellationToken::new();
        let cancellation = {
            let mut tests = self
                .model_tests
                .lock()
                .expect("model test registry mutex poisoned");
            tests
                .entry(test_id.to_owned())
                .or_insert_with(|| cancellation.clone())
                .clone()
        };
        let result = self.run_model_test(model_hash, cancellation).await;
        self.model_tests
            .lock()
            .expect("model test registry mutex poisoned")
            .remove(test_id);
        result
    }

    pub fn cancel_model_test(&self, test_id: &str) {
        let cancellation = {
            let mut tests = self
                .model_tests
                .lock()
                .expect("model test registry mutex poisoned");
            tests.entry(test_id.to_owned()).or_default().clone()
        };
        cancellation.cancel();
    }

    async fn run_model_test(
        &self,
        model_hash: &str,
        cancellation: CancellationToken,
    ) -> Result<ModelConnectivityResult> {
        const TEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);
        const TEST_PROMPT: &str = "Output the numbers 1 through 120 separated by a single space. No commas, no newlines, no explanation.";

        let mut model = ModelSpec::new(model_hash);
        if model_hash.starts_with(crate::plugin::ADAPTER_ID_PREFIX) {
            let descriptor = self.plugins.model_descriptor(model_hash).await?;
            model.display_name = Some(descriptor.display_name);
            model.max_output_tokens = Some(descriptor.max_output_tokens.unwrap_or(65_536));
        } else {
            let configured = self
                .store
                .configured_model(model_hash)
                .await?
                .ok_or_else(|| Error::RunNotFound(format!("model {model_hash}")))?;
            configured.configure(&mut model);
            model.max_output_tokens = Some(configured.max_output_tokens().unwrap_or(65_536));
        }
        let call_id = format!(
            "{}{}",
            crate::store::MODEL_TEST_CALL_PREFIX,
            uuid::Uuid::new_v4()
        );
        let invocation = ModelInvocation {
            call_id: call_id.clone(),
            run_id: call_id.clone(),
            conversation_id: call_id.clone(),
            provider_call_index: 0,
            request: ModelRequest {
                prompt: PromptSpec {
                    instructions: String::new(),
                    tools: Vec::new(),
                },
                model,
                history: vec![ProjectedMessage {
                    message_id: "connectivity-test".into(),
                    role: Role::User,
                    content: ProjectedContent::Parts(vec![ContentPart::Text {
                        text: TEST_PROMPT.into(),
                    }]),
                }],
            },
        };
        let started = Instant::now();
        let mut first_valid_response_at = None;
        let mut output_tokens = None;
        let mut output = String::new();
        let stream = self.provider.stream(invocation, cancellation.clone());
        let completed = tokio::time::timeout(TEST_TIMEOUT, async {
            futures_util::pin_mut!(stream);
            let mut finished = false;
            while let Some(event) = stream.next().await {
                let event = event?;
                if first_valid_response_at.is_none() && is_valid_response_event(&event) {
                    first_valid_response_at = Some(Instant::now());
                }
                match event {
                    ModelEvent::TextDelta(delta) => {
                        output.push_str(&delta);
                    }
                    ModelEvent::Usage(usage) => {
                        if let Some(tokens) = usage.output_tokens.filter(|tokens| *tokens > 0) {
                            output_tokens = Some(
                                output_tokens.map_or(tokens, |current: u64| current.max(tokens)),
                            );
                        }
                    }
                    ModelEvent::Done(_) => finished = true,
                    _ => {}
                }
            }
            if cancellation.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if !finished {
                return Err(Error::Protocol(
                    "provider stream ended without Done during connectivity test".into(),
                ));
            }
            Ok(())
        })
        .await;
        match completed {
            Ok(result) => result?,
            Err(_) => {
                cancellation.cancel();
                self.store
                    .finish_llm_call(
                        &call_id,
                        "error",
                        None,
                        started.elapsed().as_millis().min(i64::MAX as u128) as i64,
                        Some("timeout"),
                        Some("model connectivity test timed out after 45 seconds"),
                    )
                    .await?;
                return Err(Error::Provider(
                    "model connectivity test timed out after 45 seconds".into(),
                ));
            }
        }
        let elapsed = started.elapsed();
        let output = output.trim().to_string();
        if first_valid_response_at.is_none() {
            return Err(Error::Provider(
                "model connectivity test received no valid response".into(),
            ));
        }
        let tokens_estimated = output_tokens.is_none();
        let output_tokens = output_tokens.unwrap_or_else(|| estimate_output_tokens(&output));
        Ok(ModelConnectivityResult {
            duration_ms: elapsed.as_millis().min(u128::from(u64::MAX)) as u64,
            first_valid_response_ms: first_valid_response_at.map(|first| {
                first
                    .duration_since(started)
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64
            }),
            output_tokens,
            tokens_per_second: if elapsed.is_zero() {
                0.0
            } else {
                output_tokens as f64 / elapsed.as_secs_f64()
            },
            tokens_estimated,
            output,
        })
    }

    pub async fn discover_models(&self, input: &ModelDiscoveryInput) -> Result<DiscoveredModels> {
        let base_url = crate::model::normalize_request_url(&input.base_url)?;
        let origin = Url::parse(&base_url)
            .expect("validated model discovery URL")
            .origin();
        let mut api_key = input.api_key.trim();
        let mut custom_headers = &input.custom_headers;
        let saved;
        let mut saved_credentials = false;
        let reuse_headers = input.custom_headers_enabled && custom_headers.is_null();
        if let Some(hash) = input
            .model_hash
            .as_deref()
            .filter(|_| api_key.is_empty() || reuse_headers)
        {
            saved = self
                .store
                .model(hash)
                .await?
                .ok_or_else(|| Error::RunNotFound(format!("model {hash}")))?;
            let saved_url = Url::parse(&saved.base_url)
                .map_err(|error| Error::Config(format!("invalid saved model URL: {error}")))?;
            if saved_url.origin() == origin {
                saved_credentials = true;
                if api_key.is_empty() {
                    api_key = &saved.api_key;
                }
                if reuse_headers {
                    custom_headers = &saved.custom_headers;
                }
            }
        }
        if api_key.is_empty() {
            return Err(Error::Config(
                "API key is required for model discovery".into(),
            ));
        }
        let client = if saved_credentials {
            crate::network::client_builder(&self.store)
                .await?
                .redirect(reqwest::redirect::Policy::none())
                .build()?
        } else {
            self.clients.default_client().await?
        };
        discover_models_from_endpoint(
            &client,
            match input.model_type {
                ModelType::OpenAi => ProviderType::OpenAiResponses,
                ModelType::Anthropic => ProviderType::Anthropic,
            },
            &base_url,
            api_key,
            if input.custom_headers_enabled && !custom_headers.is_null() {
                custom_headers
            } else {
                empty_json_object_ref()
            },
        )
        .await
    }

    pub async fn import_v0049_models(&self) -> Result<LegacyModelImportResult> {
        let path = crate::config::v0049_config_path()?;
        let outcome = self.store.import_v0049_model_config(&path).await?;
        Ok(LegacyModelImportResult {
            imported: outcome.imported,
            skipped: outcome.skipped,
            total: outcome.total,
        })
    }

    pub async fn preview_v0049_models(&self) -> Result<LegacyModelImportPreview> {
        let path = crate::config::v0049_config_path()?;
        let plan = self.store.preview_v0049_model_config(&path).await?;
        let total = plan.models.len();
        let existing_models = plan.models.iter().filter(|model| model.existing).count();
        Ok(LegacyModelImportPreview {
            source: path.display().to_string(),
            total,
            new_models: total - existing_models,
            existing_models,
            models: plan
                .models
                .into_iter()
                .map(|model| LegacyModelImportPreviewItem {
                    model_hash: model.model_hash,
                    display_name: model.input.display_name,
                    model_id: model.input.model_id,
                    model_type: model.input.model_type,
                    existing: model.existing,
                })
                .collect(),
        })
    }

    pub(super) async fn calls(&self, query: &super::calls::CallQuery) -> Result<Vec<CallSummary>> {
        let calls = self
            .store
            .llm_call_page(
                (query.limit, query.offset),
                query.from_ms.unwrap_or(i64::MIN)..=query.to_ms.unwrap_or(i64::MAX),
                &query.status,
                query
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty()),
                query
                    .error_kind
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty()),
                query
                    .q
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty()),
            )
            .await?;
        let redactor = self.call_redactor(None).await?;
        Ok(calls
            .into_iter()
            .map(|mut call| {
                scrub_call_summary(&mut call, &redactor);
                call_summary(call)
            })
            .collect())
    }

    pub async fn call(&self, call_id: &str) -> Result<CallDetail> {
        let mut call = self
            .store
            .diagnostic_call(call_id)
            .await?
            .ok_or_else(|| Error::RunNotFound(format!("call {call_id}")))?;
        let (mut request, mut response_chunks) = if call.provider_type == "cursor-official" {
            (None, Vec::new())
        } else {
            (
                self.store.llm_call_request(call_id).await?,
                self.store.llm_call_chunks(call_id).await?,
            )
        };
        let redactor = self.call_redactor(request.as_ref()).await?;
        scrub_call_summary(&mut call, &redactor);
        if let Some(request) = request.as_mut() {
            scrub_recorded_headers(&mut request.headers, &redactor);
            scrub_recorded_json(&mut request.body, &redactor);
        }
        scrub_text_parts(
            response_chunks.iter_mut().map(|chunk| &mut chunk.data),
            &redactor,
        );
        let mut cursor_trace = self.cursor_trace_detail(&call.run_id).await?;
        if let Some(trace) = cursor_trace.as_mut() {
            scrub_error(&mut trace.trace.error_message, &redactor);
            for artifact in &mut trace.artifacts {
                scrub_recorded_json(&mut artifact.metadata, &redactor);
            }
            scrub_text_parts(
                trace
                    .artifacts
                    .iter_mut()
                    .filter(|artifact| artifact.encoding == "utf8")
                    .map(|artifact| &mut artifact.data),
                &redactor,
            );
        }
        Ok(CallDetail {
            call: call_summary(call),
            request,
            response_chunks,
            cursor_trace,
        })
    }

    async fn call_redactor(&self, request: Option<&LlmCallRequest>) -> Result<CredentialRedactor> {
        let models = self.store.configured_models().await?;
        let external = self.store.external_api_settings().await?;
        Ok(CredentialRedactor::new(
            models
                .iter()
                .flat_map(|model| {
                    std::iter::once(model.api_key.as_str())
                        .chain(sensitive_headers(&model.custom_headers))
                })
                .chain(std::iter::once(external.api_key.as_str()))
                .chain(
                    request
                        .into_iter()
                        .flat_map(|request| sensitive_headers(&request.headers)),
                ),
        ))
    }

    async fn cursor_trace_detail(&self, request_id: &str) -> Result<Option<CursorTraceDetail>> {
        let Some(trace) = self.store.cursor_trace(request_id).await? else {
            return Ok(None);
        };
        Ok(Some(self.cursor_trace_detail_from(trace).await?))
    }

    async fn cursor_trace_detail_from(
        &self,
        trace: CursorRunTraceSummary,
    ) -> Result<CursorTraceDetail> {
        let artifacts = self
            .store
            .cursor_trace_artifacts(&trace.request_id)
            .await?
            .into_iter()
            .map(cursor_artifact)
            .collect();
        Ok(CursorTraceDetail { trace, artifacts })
    }

    pub async fn observability(&self) -> Result<ObservabilitySettings> {
        Ok(ObservabilitySettings {
            detailed: self.store.detailed_logging().await?,
        })
    }

    pub async fn set_observability(
        &self,
        settings: ObservabilitySettings,
    ) -> Result<ObservabilitySettings> {
        self.store.set_detailed_logging(settings.detailed).await?;
        Ok(settings)
    }

    pub async fn ports(&self) -> Result<PortSettings> {
        self.store.port_settings().await
    }

    pub async fn external_api_settings(&self) -> Result<ExternalApiSettings> {
        self.store.external_api_settings().await
    }

    pub async fn agent_config(
        &self,
        id: crate::local_app::agents::AgentId,
    ) -> Result<crate::local_app::agents::StoredAgentConfig> {
        self.store.agent_config(id).await
    }

    pub async fn set_agent_config(
        &self,
        id: crate::local_app::agents::AgentId,
        config: &crate::local_app::agents::StoredAgentConfig,
    ) -> Result<()> {
        self.store.set_agent_config(id, config).await
    }

    pub async fn set_external_api_settings(
        &self,
        settings: ExternalApiSettings,
    ) -> Result<ExternalApiSettings> {
        self.store.set_external_api_settings(settings).await
    }

    pub async fn set_ports(&self, settings: PortSettings) -> Result<PortSettings> {
        self.store.set_port_settings(settings).await?;
        Ok(settings)
    }

    pub async fn statistics_storage(&self) -> Result<StatisticsStorage> {
        self.store.statistics_storage().await
    }

    pub async fn clear_statistics_storage(
        &self,
        scope: StatisticsStorageScope,
    ) -> Result<ClearStorageResult> {
        self.store.clear_statistics_storage(scope).await
    }

    pub async fn compact_storage(&self) -> Result<crate::store::Compaction> {
        self.store.compact().await
    }

    pub async fn retention_settings(&self) -> Result<crate::store::RetentionSettings> {
        self.store.retention_settings().await
    }

    /// Saving a policy also applies it now, so shrinking the window frees
    /// space without waiting for the hourly prune.
    pub async fn set_retention_settings(
        &self,
        settings: crate::store::RetentionSettings,
    ) -> Result<crate::store::RetentionSettings> {
        let saved = self.store.set_retention_settings(settings).await?;
        self.store
            .prune_expired_calls(saved, crate::store::now_ms())
            .await?;
        Ok(saved)
    }

    pub async fn proxy_settings(&self) -> Result<ProxySettings> {
        self.store.proxy_settings().await
    }

    pub async fn set_proxy_settings(&self, settings: ProxySettingsInput) -> Result<ProxySettings> {
        if settings.mode.is_custom() {
            let local_proxy_port = match self.cursor_harness.proxy_port().await {
                Some(port) => port,
                None => self.store.port_settings().await?.proxy_port,
            };
            crate::network::reject_self_proxy(&settings.address, local_proxy_port)?;
        }
        let settings = self.store.set_proxy_settings(settings).await?;
        self.clients.invalidate().await;
        Ok(settings)
    }

    pub async fn tab_settings(&self) -> Result<TabSettings> {
        self.store.tab_settings().await
    }

    pub async fn set_tab_settings(&self, settings: TabSettings) -> Result<TabSettings> {
        self.cursor_harness.set_tab_settings(settings).await
    }

    pub async fn desktop_settings(&self) -> Result<DesktopSettings> {
        self.store.desktop_settings().await
    }

    pub async fn set_desktop_settings(&self, settings: DesktopSettings) -> Result<()> {
        self.store.set_desktop_settings(settings).await
    }

    pub async fn set_desktop_language(&self, language: &str) -> Result<DesktopSettings> {
        self.store.set_desktop_language(language).await
    }

    pub async fn semantic_search_enabled(&self) -> Result<bool> {
        self.store.semantic_search_enabled().await
    }

    pub async fn set_semantic_search_enabled(&self, enabled: bool) -> Result<()> {
        self.store.set_semantic_search_enabled(enabled).await
    }

    pub async fn cache_warmup_enabled(&self) -> Result<bool> {
        self.store.cache_warmup_enabled().await
    }

    pub async fn set_cache_warmup_enabled(&self, enabled: bool) -> Result<()> {
        self.store.set_cache_warmup_enabled(enabled).await
    }

    pub async fn minimal_mode_enabled(&self) -> Result<bool> {
        self.store.minimal_mode_enabled().await
    }

    pub async fn set_minimal_mode_enabled(&self, enabled: bool) -> Result<()> {
        self.store.set_minimal_mode_enabled(enabled).await
    }

    pub async fn local_run_settings(&self) -> Result<crate::store::LocalRunSettings> {
        self.store.local_run_settings().await
    }

    pub async fn set_local_run_settings(
        &self,
        settings: crate::store::LocalRunSettings,
    ) -> Result<crate::store::LocalRunSettings> {
        self.store.set_local_run_settings(settings).await
    }

    pub async fn agent_window_settings(&self) -> Result<crate::store::AgentWindowSettings> {
        self.store.agent_window_settings().await
    }

    pub async fn set_agent_window_settings(
        &self,
        mode: crate::store::AgentWindowMode,
        ssh_remote_proxy_port: u16,
    ) -> Result<crate::store::AgentWindowSettings> {
        let mut current = self.store.agent_window_settings().await?;
        current.mode = mode;
        current.ssh_remote_proxy_port = ssh_remote_proxy_port;
        let saved = self.store.set_agent_window_settings(current).await?;
        if self.store.cursor_takeover_enabled().await.unwrap_or(false) {
            self.cursor_harness.sync_agent_window_mode().await;
            if let Some(local_port) = self.active_or_saved_proxy_port().await {
                if let Err(error) = crate::local_app::ssh_molten::sync_local_ssh_config_ports(
                    &saved.configured_ssh_hosts,
                    saved.ssh_remote_proxy_port,
                    local_port,
                ) {
                    tracing::warn!(%error, "failed to sync local SSH RemoteForward ports");
                }
            }
        }
        Ok(saved)
    }

    pub async fn active_or_saved_proxy_port(&self) -> Option<u16> {
        if let Some(port) = self.cursor_harness.proxy_port().await {
            if port > 0 {
                return Some(port);
            }
        }
        self.store
            .port_settings()
            .await
            .ok()
            .map(|ports| ports.proxy_port)
            .filter(|&port| port > 0)
    }

    pub async fn setup_agent_window_ssh(
        &self,
        host: &str,
        local_only: bool,
    ) -> Result<(crate::store::AgentWindowSettings, bool, Option<String>)> {
        let host = crate::local_app::ssh_molten::validate_ssh_host(host)?;
        let mut settings = self.store.agent_window_settings().await?;
        let local_port = self.active_or_saved_proxy_port().await.ok_or_else(|| {
            Error::Config(
                "enable Cursor takeover or configure a non-zero proxy port before setting up SSH"
                    .into(),
            )
        })?;
        let ca_pem = self.cursor_harness.ca_cert_pem()?;
        let remote_applied = if local_only {
            crate::local_app::ssh_molten::upsert_local_ssh_config(
                &host,
                settings.ssh_remote_proxy_port,
                local_port,
            )?;
            false
        } else {
            crate::local_app::ssh_molten::setup_host(
                &host,
                &ca_pem,
                settings.ssh_remote_proxy_port,
                local_port,
            )
            .await?;
            true
        };
        settings.configured_ssh_hosts.push(host.clone());
        let saved = self.store.set_agent_window_settings(settings).await?;
        let manual_snippet = Some(crate::local_app::ssh_molten::build_manual_setup_snippet(
            &host,
            &ca_pem,
            saved.ssh_remote_proxy_port,
            local_port,
        ));
        Ok((saved, remote_applied, manual_snippet))
    }

    pub async fn remove_agent_window_ssh(
        &self,
        host: &str,
    ) -> Result<(crate::store::AgentWindowSettings, bool)> {
        let host = crate::local_app::ssh_molten::validate_ssh_host(host)?;
        let remote_applied = crate::local_app::ssh_molten::remove_host(&host).await?;
        let mut settings = self.store.agent_window_settings().await?;
        settings
            .configured_ssh_hosts
            .retain(|entry| !entry.eq_ignore_ascii_case(&host));
        let saved = self.store.set_agent_window_settings(settings).await?;
        Ok((saved, remote_applied))
    }

    pub async fn vision_settings(&self) -> Result<crate::store::VisionSettings> {
        self.store.vision_settings().await
    }
    pub async fn set_vision_settings(&self, settings: &crate::store::VisionSettings) -> Result<()> {
        if let crate::store::VisionSettings::Model { model_id } = settings {
            if !crate::run::vision::model_image_support(&self.store, Some(&self.plugins), model_id)
                .await?
                .0
            {
                return Err(Error::Config(format!(
                    "selected vision model {model_id} does not accept images"
                )));
            }
        }
        self.store.set_vision_settings(settings).await
    }

    pub async fn commit_settings(&self) -> Result<CommitSettings> {
        self.store.commit_settings().await
    }

    pub async fn set_commit_settings(&self, settings: CommitSettings) -> Result<CommitSettings> {
        self.store.set_commit_settings(settings).await
    }

    pub async fn model_price_entries(&self) -> Result<Vec<ModelPriceEntry>> {
        self.store.model_price_entries().await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn set_model_price(
        &self,
        provider_url: &str,
        model_id: &str,
        input_per_million: f64,
        output_per_million: f64,
        cache_read_per_million: Option<f64>,
        cache_write_per_million: Option<f64>,
        currency: &str,
    ) -> Result<ModelPrice> {
        self.store
            .set_model_price(
                provider_url,
                model_id,
                input_per_million,
                output_per_million,
                cache_read_per_million,
                cache_write_per_million,
                currency,
            )
            .await
    }

    pub async fn clear_model_price(&self, provider_url: &str, model_id: &str) -> Result<()> {
        self.store.clear_model_price(provider_url, model_id).await
    }
}

fn call_route(run_id: &str) -> &'static str {
    if run_id.starts_with("external-api:") {
        "external_api"
    } else {
        "local_byok"
    }
}

fn cursor_artifact(artifact: CursorRunTraceArtifact) -> CursorTraceArtifactDetail {
    let byte_count = artifact.data.len();
    let (encoding, data) = match readable_utf8(&artifact.data) {
        Some(value) => ("utf8", value.into()),
        None => ("base64", STANDARD.encode(&artifact.data)),
    };
    CursorTraceArtifactDetail {
        seq: artifact.seq,
        artifact_type: artifact.artifact_type,
        source: artifact.source,
        metadata: artifact.metadata,
        created_at_ms: artifact.created_at_ms,
        byte_count,
        encoding,
        data,
    }
}

fn readable_utf8(data: &[u8]) -> Option<&str> {
    let value = std::str::from_utf8(data).ok()?;
    value
        .chars()
        .all(|character| !character.is_control() || matches!(character, '\n' | '\r' | '\t'))
        .then_some(value)
}

async fn discover_models_from_endpoint(
    client: &reqwest::Client,
    provider_type: ProviderType,
    base_url: &str,
    api_key: &str,
    custom_headers: &serde_json::Value,
) -> Result<DiscoveredModels> {
    let mut models = match provider_type {
        ProviderType::OpenAiChat | ProviderType::OpenAiResponses => {
            openai_models(client, base_url, api_key, custom_headers).await?
        }
        ProviderType::Anthropic => {
            anthropic_models(client, base_url, api_key, custom_headers).await?
        }
        ProviderType::Plugin => {
            return Err(Error::Config(
                "plugin providers discover models through their plugin".into(),
            ))
        }
    };
    models.sort();
    models.dedup();
    Ok(DiscoveredModels { models })
}

fn model_discovery_url(base_url: &str) -> Result<Url> {
    let mut url = Url::parse(base_url)
        .map_err(|error| Error::Config(format!("invalid model request URL: {error}")))?;
    if url.host_str().is_none() {
        return Err(Error::Config(
            "model request URL must contain a host".into(),
        ));
    }
    // 在现有路径上追加，而不是整段替换：多数编程套餐的 API 挂在子路径下
    // （/api/anthropic、/coding、/api/paas/v4 等），直接 set_path("/v1/models")
    // 会把这些前缀吃掉，发现请求必然 404
    let path = url.path().trim_end_matches('/');
    let last = path.rsplit('/').next().unwrap_or("");
    let versioned = last.len() > 1
        && last.starts_with('v')
        && last[1..].bytes().all(|byte| byte.is_ascii_digit());
    let new_path = if let Some(parent) = path.strip_suffix("/chat/completions") {
        // 完整请求 URL：剥掉端点段（chat/completions 是两段），换成 models
        format!("{parent}/models")
    } else if let Some(parent) = path
        .strip_suffix("/responses")
        .or_else(|| path.strip_suffix("/messages"))
        .or_else(|| path.strip_suffix("/completions"))
    {
        format!("{parent}/models")
    } else if path.is_empty() {
        "/v1/models".to_string()
    } else if versioned {
        // 已带版本段（/v1、/api/v3、/api/paas/v4）：只补 models
        format!("{path}/models")
    } else {
        format!("{path}/v1/models")
    };
    url.set_path(&new_path);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

fn model_discovery_urls(base_url: &str) -> Result<Vec<Url>> {
    let mut configured = Url::parse(base_url)
        .map_err(|error| Error::Config(format!("invalid model request URL: {error}")))?;
    let path = configured.path().trim_end_matches('/');
    let tail = path.rsplit('/').next().unwrap_or_default();
    if matches!(tail.to_ascii_lowercase().as_str(), "model" | "models") {
        configured.set_query(None);
        configured.set_fragment(None);
        return Ok(vec![configured]);
    }

    let primary = model_discovery_url(base_url)?;
    let versioned = tail.len() > 1
        && tail.starts_with('v')
        && tail[1..].bytes().all(|byte| byte.is_ascii_digit());
    let complete_request_url = [
        "/chat/completions",
        "/responses",
        "/messages",
        "/completions",
    ]
    .iter()
    .any(|suffix| path.to_ascii_lowercase().ends_with(suffix));
    if versioned || complete_request_url {
        return Ok(vec![primary]);
    }

    let Some(prefix) = primary.path().strip_suffix("/v1/models") else {
        return Ok(vec![primary]);
    };
    let mut fallback = primary.clone();
    fallback.set_path(&format!("{prefix}/models"));
    Ok(vec![primary, fallback])
}

async fn openai_models(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    custom_headers: &serde_json::Value,
) -> Result<Vec<String>> {
    let mut last_error = None;
    for url in model_discovery_urls(base_url)? {
        match openai_models_at(client, url, api_key, custom_headers).await {
            Ok(models) => return Ok(models),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| Error::Provider("no model discovery URL available".into())))
}

async fn openai_models_at(
    client: &reqwest::Client,
    url: Url,
    api_key: &str,
    custom_headers: &serde_json::Value,
) -> Result<Vec<String>> {
    let mut request = client.get(url);
    if !api_key.is_empty() {
        request = request.bearer_auth(api_key);
    }
    let response = apply_discovery_headers(request, custom_headers)?
        .send()
        .await?;
    let status = response.status();
    let body: serde_json::Value = response.json().await?;
    if !status.is_success() {
        return Err(Error::Provider(format!(
            "model discovery failed ({status}): {body}"
        )));
    }
    Ok(model_ids(body.get("data").unwrap_or(&body)))
}

async fn anthropic_models(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    custom_headers: &serde_json::Value,
) -> Result<Vec<String>> {
    let mut last_error = None;
    for url in model_discovery_urls(base_url)? {
        match anthropic_models_at(client, url, api_key, custom_headers).await {
            Ok(models) => return Ok(models),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| Error::Provider("no model discovery URL available".into())))
}

async fn anthropic_models_at(
    client: &reqwest::Client,
    url: Url,
    api_key: &str,
    custom_headers: &serde_json::Value,
) -> Result<Vec<String>> {
    match anthropic_models_with_auth(client, url.clone(), api_key, custom_headers, false).await {
        Ok(models) => Ok(models),
        Err(first_err) if !api_key.is_empty() => {
            anthropic_models_with_auth(client, url, api_key, custom_headers, true)
                .await
                .or(Err(first_err))
        }
        Err(err) => Err(err),
    }
}

async fn anthropic_models_with_auth(
    client: &reqwest::Client,
    url: Url,
    api_key: &str,
    custom_headers: &serde_json::Value,
    use_bearer: bool,
) -> Result<Vec<String>> {
    let mut after_id = None::<String>;
    let mut found = BTreeSet::new();
    loop {
        let mut request = client
            .get(url.clone())
            .query(&[("limit", "100")])
            .header("anthropic-version", "2023-06-01");
        if !api_key.is_empty() {
            request = if use_bearer {
                request.bearer_auth(api_key)
            } else {
                request.header("x-api-key", api_key)
            };
        }
        if let Some(after_id) = &after_id {
            request = request.query(&[("after_id", after_id)]);
        }
        let response = apply_discovery_headers(request, custom_headers)?
            .send()
            .await?;
        let status = response.status();
        let body: serde_json::Value = response.json().await?;
        if !status.is_success() {
            return Err(Error::Provider(format!(
                "model discovery failed ({status}): {body}"
            )));
        }
        found.extend(model_ids(body.get("data").unwrap_or(&body)));
        if body.get("has_more").and_then(serde_json::Value::as_bool) != Some(true) {
            break;
        }
        after_id = body
            .get("last_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        if after_id.is_none() {
            return Err(Error::Provider(
                "Anthropic model response has_more without last_id".into(),
            ));
        }
    }
    Ok(found.into_iter().collect())
}

fn model_ids(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| match item {
            serde_json::Value::String(id) => Some(id.clone()),
            serde_json::Value::Object(object) => object
                .get("id")
                .or_else(|| object.get("name"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            _ => None,
        })
        .collect()
}

fn estimate_output_tokens(output: &str) -> u64 {
    let words = output.split_whitespace().count() as u64;
    if words > 0 {
        words
    } else if output.is_empty() {
        0
    } else {
        (output.chars().count() as u64).div_ceil(4)
    }
}

fn apply_discovery_headers(
    mut request: reqwest::RequestBuilder,
    headers: &serde_json::Value,
) -> Result<reqwest::RequestBuilder> {
    let object = headers
        .as_object()
        .ok_or_else(|| Error::Config("custom headers must be an object".into()))?;
    for (name, value) in object {
        if name.eq_ignore_ascii_case("user-agent") {
            continue;
        }
        let value = value
            .as_str()
            .ok_or_else(|| Error::Config(format!("custom header {name} must be a string")))?;
        let name = HeaderName::try_from(name)
            .map_err(|error| Error::Config(format!("invalid header name: {error}")))?;
        let value = HeaderValue::try_from(value)
            .map_err(|error| Error::Config(format!("invalid header value: {error}")))?;
        request = request.header(name, value);
    }
    Ok(request)
}

fn call_summary(call: LlmCallSummary) -> CallSummary {
    if call.provider_type == "cursor-official" {
        CallSummary {
            call,
            call_kind: "cursor_official",
            route: "cursor_official",
        }
    } else {
        let route = call_route(&call.run_id);
        CallSummary {
            call,
            call_kind: "provider_llm",
            route,
        }
    }
}

fn sensitive_headers(headers: &serde_json::Value) -> impl Iterator<Item = &str> {
    headers
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
            crate::model::is_sensitive_header(name)
                .then(|| value.as_str())
                .flatten()
        })
}

fn scrub_call_summary(call: &mut LlmCallSummary, redactor: &CredentialRedactor) {
    scrub_error(&mut call.error_message, redactor);
    for value in [&mut call.provider_url, &mut call.request_url] {
        let credential_url = Url::parse(value).ok().filter(|url| {
            !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
        });
        if let Some(mut url) = credential_url {
            if !url.username().is_empty() || url.password().is_some() {
                let _ = url.set_username("");
                let _ = url.set_password(None);
            }
            url.set_query(None);
            url.set_fragment(None);
            *value = redactor.redact(url.as_str(), false);
        } else {
            *value = redactor.redact(value, false);
        }
    }
}

fn scrub_error(message: &mut Option<String>, redactor: &CredentialRedactor) {
    if let Some(message) = message {
        *message = redactor.redact(message, false);
    }
}

fn scrub_recorded_headers(headers: &mut serde_json::Value, redactor: &CredentialRedactor) {
    if let Some(headers) = headers.as_object_mut() {
        headers.retain(|name, _| !crate::model::is_sensitive_header(name));
        for value in headers.values_mut() {
            scrub_recorded_json(value, redactor);
        }
    } else {
        *headers = serde_json::json!({});
    }
}

fn scrub_recorded_json(value: &mut serde_json::Value, redactor: &CredentialRedactor) {
    match value {
        serde_json::Value::String(text) => *text = redactor.redact(text, false),
        serde_json::Value::Array(values) => {
            for value in values {
                scrub_recorded_json(value, redactor);
            }
        }
        serde_json::Value::Object(fields) => {
            for (name, value) in fields {
                if crate::model::is_sensitive_header(name) {
                    *value = "[redacted]".into();
                } else {
                    scrub_recorded_json(value, redactor);
                }
            }
        }
        _ => {}
    }
}

fn scrub_text_parts<'a>(
    parts: impl Iterator<Item = &'a mut String>,
    redactor: &CredentialRedactor,
) {
    let parts = parts.collect::<Vec<_>>();
    let text: String = parts.iter().map(|part| part.as_str()).collect();
    let mut ranges = redactor.ranges(&text, false).into_iter().peekable();
    if ranges.peek().is_none() {
        return;
    }
    let mut start = 0;
    for part in parts {
        let end = start + part.len();
        let mut position = start;
        let mut data = String::new();
        while let Some(range) = ranges.peek().filter(|range| range.start < end) {
            if range.start >= position {
                data.push_str(&text[position..range.start]);
                data.push_str("[redacted]");
            }
            position = range.end.min(end);
            if range.end > end {
                break;
            }
            ranges.next();
        }
        if position < end {
            data.push_str(&text[position..end]);
        }
        *part = data;
        start = end;
    }
}
