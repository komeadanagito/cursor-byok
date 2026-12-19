//! The local Antigravity CLI (`agy acp`) as a provider channel and its model catalog.
mod binary;
mod connection;
mod mcp_server;
mod pool;
mod provider;
mod proxy;

use std::{
    collections::HashSet,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::{
    model::{ModelConfig, ModelType},
    store::Store,
    Error, Result,
};

use self::provider::{find_option, session_new, set_option};

pub use mcp_server::AcpMcpServer;
pub use pool::AcpPool;
pub(crate) use provider::AcpProvider;

pub(crate) const PREFIX: &str = "acp-";
pub(crate) const PROVIDER_URL: &str = "acp://antigravity";
const DEFAULT_GROUP: &str = "Antigravity";
const SYNC_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_CONTEXT_WINDOW: u64 = 1_000_000;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Catalog {
    pub binary_path: Option<String>,
    pub models: Vec<AcpModel>,
    pub disabled: HashSet<String>,
    /// Display overrides by agent model id, kept across catalog refreshes.
    #[serde(default)]
    pub aliases: std::collections::HashMap<String, String>,
    /// The provider group's display name; "Antigravity" until the user renames it.
    #[serde(default)]
    pub group_name: Option<String>,
    /// Run local-workspace turns on the agent's own sessions and tools instead
    /// of the stateless engine protocol; off keeps every turn on the proxy.
    #[serde(default = "default_true")]
    pub native_agent: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct AcpModel {
    pub id: String,
    pub name: Option<String>,
    /// Thinking levels the agent offers for this model (`thought_level`),
    /// empty when it has no choice of them.
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub context_window: Option<u64>,
    /// The agent reports image prompts as a client capability of the whole
    /// transport; models in its own picker all accept them.
    #[serde(default = "default_true")]
    pub supports_images: bool,
}

fn default_true() -> bool {
    true
}

impl Catalog {
    pub(crate) fn group_name(&self) -> &str {
        self.group_name.as_deref().unwrap_or(DEFAULT_GROUP)
    }

    pub(crate) fn configurations(&self) -> impl Iterator<Item = ModelConfig> + '_ {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        self.models
            .iter()
            .filter(|model| !self.disabled.contains(&model.id))
            .map(move |model| ModelConfig {
                supports_images: model.supports_images,
                model_hash: format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(&model.id)),
                sort_order: i64::MAX,
                display_name: self
                    .aliases
                    .get(&model.id)
                    .or(model.name.as_ref())
                    .unwrap_or(&model.id)
                    .clone(),
                group_name: Some(self.group_name().to_owned()),
                // `provider_type()`/`request_url()` detect the acp- hash prefix,
                // so the stored kind is presentation-only and stays OpenAI.
                model_type: ModelType::OpenAi,
                base_url: PROVIDER_URL.into(),
                use_full_url: true,
                api_key: String::new(),
                tooltip_data: self.group_name().to_owned(),
                model_id: model.id.clone(),
                reasoning_effort: None,
                openai_endpoint: String::new(),
                openai_extra_params_enabled: false,
                openai_extra_params: json!({}),
                custom_headers_enabled: false,
                custom_headers: json!({}),
                anthropic_extra_params_enabled: false,
                anthropic_extra_params: json!({}),
                context_window_tokens: model.context_window.or(Some(DEFAULT_CONTEXT_WINDOW)),
                max_completion_tokens: None,
                anthropic_max_tokens: None,
                anthropic_thinking_effort: None,
                thinking_budget_tokens: None,
                created_at_ms: 0,
                updated_at_ms: 0,
                gateway_capabilities: Some(crate::model::GatewayCapabilities {
                    thinking: !model.efforts.is_empty(),
                    efforts: model.efforts.clone(),
                }),
            })
    }
}

/// What the user changed about how the channel's models show up and connect.
#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct Customize {
    #[serde(default)]
    pub group_name: Option<String>,
    #[serde(default)]
    pub aliases: std::collections::HashMap<String, String>,
    /// A custom agy binary path; an empty string restores autodetection,
    /// absent leaves the stored path alone.
    #[serde(default)]
    pub binary_path: Option<String>,
    /// The managed-agent toggle; absent leaves the stored choice alone.
    #[serde(default)]
    pub native_agent: Option<bool>,
}

/// How a new connection reaches the agent: `binary_path` overrides detection.
#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct Connect {
    #[serde(default)]
    pub binary_path: Option<String>,
}

/// Catalog ownership: the store keeps the last synced models, the pool runs
/// the processes. Connecting spawns one `agy acp`, reads the model list off
/// its `session/new` config options, and each model's thought levels off
/// `session/set_config_option`.
#[derive(Clone)]
pub(crate) struct Antigravity {
    store: Store,
    pool: Arc<AcpPool>,
    /// Serializes sync/select/customize against each other (same role the
    /// refresh lock plays for Magpie).
    lock: Arc<Mutex<Option<Instant>>>,
}

impl Antigravity {
    pub(crate) fn new(store: Store, pool: Arc<AcpPool>) -> Self {
        Self {
            store,
            pool,
            lock: Default::default(),
        }
    }

    pub(crate) async fn catalog(&self) -> Result<Option<Catalog>> {
        self.store.acp_catalog().await
    }

    /// The UI's connect button: applies the requested binary path (empty means
    /// autodetect) and creates or refreshes the catalog.
    pub(crate) async fn connect(&self, input: Connect) -> Result<()> {
        let custom = input
            .binary_path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_owned);
        self.sync(true, custom.as_deref()).await
    }

    /// Discovers the agent's models. An explicit connect applies `binary_path`
    /// and may create the catalog; a resync keeps the stored connection
    /// details and is a no-op while disconnected.
    pub(crate) async fn sync(&self, connect: bool, binary_path: Option<&str>) -> Result<()> {
        let requested = Instant::now();
        let mut refreshed = self.lock.lock().await;
        let previous = self.catalog().await?;
        if !connect && previous.is_none() || refreshed.is_some_and(|t| t >= requested) {
            return Ok(());
        }
        let binary_path = binary_path
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_owned);
        if connect {
            self.pool
                .set_binary_path(binary_path.clone().map(PathBuf::from))
                .await;
        }
        let discovery = tokio::time::timeout(SYNC_TIMEOUT, self.discover()).await;
        let models = match discovery {
            Ok(models) => models?,
            Err(_) => return Err(Error::Provider("Antigravity model sync timed out".into())),
        };
        let mut ids = HashSet::new();
        if models
            .iter()
            .any(|model| model.id.trim().is_empty() || !ids.insert(&model.id))
        {
            return Err(Error::Provider(
                "Antigravity catalog contains an empty or duplicate model ID".into(),
            ));
        }
        let catalog = match previous {
            Some(previous) => Catalog {
                // A connect stores the path exactly as asked: cleared means
                // autodetect again, matching what the pool was just told.
                binary_path: if connect {
                    binary_path
                } else {
                    previous.binary_path
                },
                models,
                disabled: previous.disabled,
                aliases: previous.aliases,
                group_name: previous.group_name,
                native_agent: previous.native_agent,
            },
            None => Catalog {
                binary_path,
                models,
                disabled: HashSet::new(),
                aliases: Default::default(),
                group_name: None,
                native_agent: true,
            },
        };
        self.store.save_acp_catalog(Some(&catalog)).await?;
        *refreshed = Some(Instant::now());
        Ok(())
    }

    /// One booted process reads the whole catalog: `session/new` lists the
    /// models, and selecting each one exposes its `thought_level` choices.
    async fn discover(&self) -> Result<Vec<AcpModel>> {
        let lease = self.pool.lease().await?;
        let hello = lease.ensure_initialized().await?;
        let images = hello
            .pointer("/agentCapabilities/promptCapabilities/image")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let cwd = self.pool.cwd().to_string_lossy().into_owned();
        let session = session_new(
            &lease,
            &cwd,
            "You are a backend inference engine inside a BYOK proxy.",
        )
        .await?;
        let session_id = session
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Provider("agy session/new returned no sessionId".into()))?;
        let options = session.get("configOptions").cloned().unwrap_or(Value::Null);
        let entries = find_option(&options, "model")
            .and_then(|option| option.get("options"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut models = Vec::with_capacity(entries.len());
        for entry in entries {
            let id = entry
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if id.is_empty() {
                continue;
            }
            let name = entry.get("name").and_then(Value::as_str).map(str::to_owned);
            let fresh = set_option(&lease, session_id, "model", &id)
                .await?
                .unwrap_or_else(|| options.clone());
            let efforts = find_option(&fresh, "thought_level")
                .and_then(|option| option.get("options"))
                .and_then(Value::as_array)
                .map(|entries| {
                    entries
                        .iter()
                        .filter_map(|entry| {
                            entry
                                .get("value")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            models.push(AcpModel {
                id,
                name,
                efforts,
                context_window: None,
                supports_images: images,
            });
        }
        if models.is_empty() {
            return Err(Error::Provider(
                "agy acp offered no models; sign in to Antigravity first".into(),
            ));
        }
        Ok(models)
    }

    pub(crate) async fn select(&self, ids: Vec<String>) -> Result<()> {
        let _guard = self.lock.lock().await;
        let mut catalog = self
            .catalog()
            .await?
            .ok_or_else(|| Error::Config("Antigravity is not connected".into()))?;
        let enabled: HashSet<_> = ids.into_iter().collect();
        for model in &catalog.models {
            if enabled.contains(&model.id) {
                catalog.disabled.remove(&model.id);
            } else {
                catalog.disabled.insert(model.id.clone());
            }
        }
        self.store.save_acp_catalog(Some(&catalog)).await
    }

    pub(crate) async fn customize(&self, input: Customize) -> Result<()> {
        let _guard = self.lock.lock().await;
        let mut catalog = self
            .catalog()
            .await?
            .ok_or_else(|| Error::Config("Antigravity is not connected".into()))?;
        if let Some(group_name) = input.group_name {
            let trimmed = group_name.trim();
            catalog.group_name =
                (!trimmed.is_empty() && trimmed != DEFAULT_GROUP).then(|| trimmed.to_owned());
        }
        for (id, alias) in input.aliases {
            if !catalog.models.iter().any(|model| model.id == id) {
                return Err(Error::Config(format!("Antigravity has no model {id}")));
            }
            let trimmed = alias.trim();
            if trimmed.is_empty() {
                catalog.aliases.remove(&id);
            } else {
                catalog.aliases.insert(id, trimmed.to_owned());
            }
        }
        if let Some(binary_path) = input.binary_path {
            let trimmed = binary_path.trim();
            let path = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            if path != catalog.binary_path {
                catalog.binary_path = path.clone();
                self.pool.set_binary_path(path.map(PathBuf::from)).await;
            }
        }
        if let Some(native_agent) = input.native_agent {
            catalog.native_agent = native_agent;
        }
        self.store.save_acp_catalog(Some(&catalog)).await
    }

    pub(crate) async fn disconnect(&self) -> Result<()> {
        let mut refreshed = self.lock.lock().await;
        self.store.save_acp_catalog(None).await?;
        self.pool.set_binary_path(None).await;
        *refreshed = None;
        Ok(())
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use crate::model::ProviderType;

    #[test]
    fn acp_catalog_routes_through_plugin_provider_type_and_acp_url() {
        let catalog = Catalog {
            binary_path: Some("/usr/local/bin/agy".into()),
            models: vec![AcpModel {
                id: "gemini-3.8-flash".into(),
                name: Some("Gemini 3.8 Flash".into()),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                context_window: Some(1_000_000),
                supports_images: true,
            }],
            disabled: HashSet::new(),
            aliases: Default::default(),
            group_name: None,
            native_agent: true,
        };
        let configs: Vec<_> = catalog.configurations().collect();
        assert_eq!(configs.len(), 1);
        assert!(configs[0].model_hash.starts_with(PREFIX));
        assert_eq!(configs[0].provider_type(), ProviderType::Plugin);
        assert_eq!(configs[0].request_url().unwrap(), PROVIDER_URL);
        assert_eq!(configs[0].group_name.as_deref(), Some("Antigravity"));
    }

    #[test]
    fn disabled_acp_models_are_excluded_from_configurations() {
        let mut disabled = HashSet::new();
        disabled.insert("hidden-model".to_owned());
        let catalog = Catalog {
            binary_path: None,
            models: vec![
                AcpModel {
                    id: "visible-model".into(),
                    name: Some("Visible".into()),
                    efforts: vec![],
                    context_window: None,
                    supports_images: true,
                },
                AcpModel {
                    id: "hidden-model".into(),
                    name: Some("Hidden".into()),
                    efforts: vec![],
                    context_window: None,
                    supports_images: true,
                },
            ],
            disabled,
            aliases: std::collections::HashMap::from([(
                "visible-model".to_owned(),
                "Custom Name".to_owned(),
            )]),
            group_name: Some("My AGY".into()),
            native_agent: true,
        };
        let configs: Vec<_> = catalog.configurations().collect();
        assert_eq!(configs.len(), 1);
        assert_eq!(configs[0].model_id, "visible-model");
        assert_eq!(configs[0].display_name, "Custom Name");
        assert_eq!(configs[0].group_name.as_deref(), Some("My AGY"));
    }
}
