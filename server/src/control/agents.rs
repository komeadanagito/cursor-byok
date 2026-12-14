//! Exposes per-agent (Claude Code, Codex, Antigravity OAuth) endpoints.
use axum::{
    extract::{Path, Query, State},
    Extension, Json,
};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    local_app::{
        agent_quota::{self, ProviderQuota},
        agents::{
            self, AgentId, AgentMode, AgentProvider, AgentStatus, AntigravitySnapshot, ClaudeFlags,
            ClaudeSlots, LiveTarget, StoredAgentConfig,
        },
        cli_tools::{self, CliToolId, CliToolStatus, CliToolUpdateResult},
    },
    store::ExternalApiSettings,
    Error, Result,
};

use super::{ControlService, InferenceAddress};

#[derive(Serialize)]
pub struct AgentToolSnapshot {
    pub status: AgentStatus,
    pub providers: Vec<AgentProvider>,
    pub active_id: String,
    pub mode: AgentMode,
    pub gateway_url: Option<String>,
}

#[derive(Deserialize)]
pub struct UpsertProviderInput {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub plugin_id: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub auth_field: String,
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub claude_slots: ClaudeSlots,
    #[serde(default)]
    pub claude_flags: ClaudeFlags,
    #[serde(default)]
    pub reasoning_effort: String,
    #[serde(default)]
    pub codex_1m: bool,
    #[serde(default)]
    pub codex_compact_limit: Option<u64>,
    #[serde(default)]
    pub wire_protocol: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub raw_config: String,
}

#[derive(Deserialize)]
pub struct SwitchProviderInput {
    pub provider_id: String,
    pub mode: AgentMode,
}

#[derive(Deserialize)]
pub struct SaveAntigravityInput {
    pub config_json: String,
    #[serde(default)]
    pub default_model: String,
}

pub async fn get_antigravity() -> Result<Json<AntigravitySnapshot>> {
    Ok(Json(agents::antigravity_snapshot()?))
}

pub async fn save_antigravity(
    Json(input): Json<SaveAntigravityInput>,
) -> Result<Json<AntigravitySnapshot>> {
    Ok(Json(agents::save_antigravity_config(
        &input.config_json,
        &input.default_model,
    )?))
}

#[derive(Deserialize)]
pub struct CliStatusQuery {
    #[serde(default)]
    pub check_latest: Option<bool>,
}

pub async fn get_cli_status(
    Path(id): Path<String>,
    Query(query): Query<CliStatusQuery>,
) -> Result<Json<CliToolStatus>> {
    let tool_id = CliToolId::parse(&id)?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let check_latest = query.check_latest.unwrap_or(true);
    Ok(Json(
        cli_tools::check_tool_status(&client, tool_id, check_latest).await,
    ))
}

pub async fn update_cli(Path(id): Path<String>) -> Result<Json<CliToolUpdateResult>> {
    let tool_id = CliToolId::parse(&id)?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    Ok(Json(cli_tools::update_tool(&client, tool_id).await?))
}

#[derive(Deserialize)]
pub struct QuotaQuery {
    #[serde(default)]
    pub provider_id: Option<String>,
}

pub async fn get_quotas(
    State(service): State<ControlService>,
    Path(id): Path<String>,
    Query(query): Query<QuotaQuery>,
) -> Result<Json<Vec<ProviderQuota>>> {
    let agent_id = AgentId::parse(&id)?;
    let config = service.agent_config(agent_id).await?;
    let mut plugins = agent_plugins(&service, agent_id).await;
    if let Some(wanted_plugin_id) = query
        .provider_id
        .as_deref()
        .and_then(|value| value.strip_prefix("plugin:"))
    {
        if let Some(plugin) = plugins.iter().find(|p| p.id == wanted_plugin_id) {
            let now_ms = chrono::Utc::now().timestamp_millis();
            for group in &plugin.resources {
                if !group.can_refresh {
                    continue;
                }
                let target = group
                    .resources
                    .iter()
                    .find(|res| res.state.is_ready(now_ms))
                    .or_else(|| group.resources.first());
                if let Some(resource) = target {
                    let _ = service
                        .plugin_refresh_resource(&plugin.id, &group.resource_type, &resource.id)
                        .await;
                }
            }
            plugins = agent_plugins(&service, agent_id).await;
        }
    }
    let merged = merge_ready_plugin_providers(agent_id, &config, &plugins);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let targets: Vec<_> = merged
        .iter()
        .filter(|p| {
            query
                .provider_id
                .as_deref()
                .is_none_or(|wanted| p.id == wanted)
        })
        .collect();
    let quotas = join_all(targets.into_iter().map(|provider| {
        let client = &client;
        let plugins = &plugins;
        async move {
            if provider.is_plugin() {
                agent_quota::plugin_provider_quota(
                    &provider.id,
                    plugins
                        .iter()
                        .find(|plugin| plugin.id == provider.plugin_id),
                )
            } else {
                agent_quota::fetch_provider_quota(client, agent_id, provider).await
            }
        }
    }))
    .await;
    Ok(Json(quotas))
}

pub async fn get_tool(
    State(service): State<ControlService>,
    address: Option<Extension<InferenceAddress>>,
    Path(id): Path<String>,
) -> Result<Json<AgentToolSnapshot>> {
    let agent_id = AgentId::parse(&id)?;
    let gateway_url = address.map(|Extension(addr)| addr.local_client_url());
    let mut config = service.agent_config(agent_id).await?;
    let plugins = agent_plugins(&service, agent_id).await;
    reconcile_active_plugin(&service, agent_id, &mut config, &plugins).await?;
    Ok(Json(snapshot_with_plugins(
        agent_id,
        config,
        &plugins,
        gateway_url,
    )?))
}

pub async fn upsert_provider(
    State(service): State<ControlService>,
    address: Option<Extension<InferenceAddress>>,
    Path(id): Path<String>,
    Json(input): Json<UpsertProviderInput>,
) -> Result<Json<AgentToolSnapshot>> {
    let agent_id = AgentId::parse(&id)?;
    let gateway_url = address.map(|Extension(addr)| addr.local_client_url());
    let mut config = service.agent_config(agent_id).await?;
    let plugins = agent_plugins(&service, agent_id).await;
    let plugin_id = input.plugin_id.trim();

    let saved_id = if !plugin_id.is_empty() {
        let plugin = plugins
            .iter()
            .find(|p| p.id == plugin_id && plugin_is_ready(p))
            .ok_or_else(|| Error::Config(format!("订阅插件未就绪或无可用模型: {plugin_id}")))?;
        let canonical_id = AgentProvider::plugin_provider_id(plugin_id);
        let candidate = AgentProvider {
            id: canonical_id.clone(),
            name: plugin.name.clone(),
            is_official: false,
            plugin_id: plugin_id.to_owned(),
            base_url: String::new(),
            api_key: String::new(),
            auth_field: "ANTHROPIC_AUTH_TOKEN".into(),
            model_id: input.model_id.trim().to_string(),
            claude_slots: input.claude_slots,
            claude_flags: input.claude_flags,
            reasoning_effort: input.reasoning_effort.trim().to_string(),
            codex_1m: input.codex_1m,
            codex_compact_limit: input.codex_compact_limit,
            wire_protocol: agent_id.default_wire_protocol().to_string(),
            notes: input.notes.trim().to_string(),
            raw_config: input.raw_config,
        };
        if !candidate.is_configured_for(agent_id) {
            return Err(Error::Config("请至少选择一个插件模型".into()));
        }
        if let Some(pos) = config
            .providers
            .iter()
            .position(|p| p.id == canonical_id || p.plugin_id == plugin_id)
        {
            config.providers[pos] = candidate;
        } else {
            config.providers.push(candidate);
        }
        canonical_id
    } else {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(Error::Config("供应商名称不能为空".into()));
        }
        let wire_protocol = if input.wire_protocol.trim().is_empty() {
            agent_id.default_wire_protocol().to_string()
        } else {
            input.wire_protocol.trim().to_string()
        };
        let auth_field = if input.auth_field.trim().is_empty() {
            "ANTHROPIC_AUTH_TOKEN".to_string()
        } else {
            input.auth_field.trim().to_string()
        };

        let existing_pos = (!input.id.trim().is_empty())
            .then(|| {
                config
                    .providers
                    .iter()
                    .position(|p| p.id == input.id.trim())
            })
            .flatten();

        match existing_pos {
            Some(idx) => {
                let existing = &mut config.providers[idx];
                if existing.is_official {
                    return Err(Error::Config("官方默认项不支持编辑".into()));
                }
                if existing.is_plugin() {
                    return Err(Error::Config("订阅插件项缺少 plugin_id".into()));
                }
                existing.name = name.to_string();
                existing.base_url = input.base_url.trim().trim_end_matches('/').to_string();
                if !input.api_key.trim().is_empty() {
                    existing.api_key = input.api_key.trim().to_string();
                }
                existing.auth_field = auth_field;
                existing.model_id = input.model_id.trim().to_string();
                existing.claude_slots = input.claude_slots;
                existing.claude_flags = input.claude_flags;
                existing.reasoning_effort = input.reasoning_effort.trim().to_string();
                existing.codex_1m = input.codex_1m;
                existing.codex_compact_limit = input.codex_compact_limit;
                existing.wire_protocol = wire_protocol;
                existing.notes = input.notes.trim().to_string();
                existing.raw_config = input.raw_config;
                existing.id.clone()
            }
            None => {
                let new_id = Uuid::new_v4().simple().to_string();
                config.providers.push(AgentProvider {
                    id: new_id.clone(),
                    name: name.to_string(),
                    is_official: false,
                    plugin_id: String::new(),
                    base_url: input.base_url.trim().trim_end_matches('/').to_string(),
                    api_key: input.api_key.trim().to_string(),
                    auth_field,
                    model_id: input.model_id.trim().to_string(),
                    claude_slots: input.claude_slots,
                    claude_flags: input.claude_flags,
                    reasoning_effort: input.reasoning_effort.trim().to_string(),
                    codex_1m: input.codex_1m,
                    codex_compact_limit: input.codex_compact_limit,
                    wire_protocol,
                    notes: input.notes.trim().to_string(),
                    raw_config: input.raw_config,
                });
                new_id
            }
        }
    };

    if config.active_id == saved_id {
        project_live(&service, agent_id, &config, gateway_url.as_deref()).await?;
    }
    service.set_agent_config(agent_id, &config).await?;
    Ok(Json(snapshot_with_plugins(
        agent_id,
        config,
        &plugins,
        gateway_url,
    )?))
}

pub async fn delete_provider(
    State(service): State<ControlService>,
    address: Option<Extension<InferenceAddress>>,
    Path((id, provider_id)): Path<(String, String)>,
) -> Result<Json<AgentToolSnapshot>> {
    let agent_id = AgentId::parse(&id)?;
    if provider_id.starts_with("plugin:") {
        return Err(Error::Config("订阅插件由插件页统一管理，不支持删除".into()));
    }
    let gateway_url = address.map(|Extension(addr)| addr.local_client_url());
    let mut config = service.agent_config(agent_id).await?;
    let Some(pos) = config.providers.iter().position(|p| p.id == provider_id) else {
        return Err(Error::Config(format!("provider not found: {provider_id}")));
    };
    if config.providers[pos].is_official {
        return Err(Error::Config("官方默认项不能删除".into()));
    }
    if config.providers[pos].is_plugin() {
        return Err(Error::Config("订阅插件由插件页统一管理，不支持删除".into()));
    }
    config.providers.remove(pos);
    if config.active_id == provider_id {
        config.active_id = "official".into();
        config.mode = AgentMode::Direct;
        agents::apply_provider(agent_id, None)?;
    }
    service.set_agent_config(agent_id, &config).await?;
    let plugins = agent_plugins(&service, agent_id).await;
    Ok(Json(snapshot_with_plugins(
        agent_id,
        config,
        &plugins,
        gateway_url,
    )?))
}

pub async fn switch_provider(
    State(service): State<ControlService>,
    address: Option<Extension<InferenceAddress>>,
    Path(id): Path<String>,
    Json(input): Json<SwitchProviderInput>,
) -> Result<Json<AgentToolSnapshot>> {
    let agent_id = AgentId::parse(&id)?;
    let gateway_url = address.map(|Extension(addr)| addr.local_client_url());
    let mut config = service.agent_config(agent_id).await?;
    let plugins = agent_plugins(&service, agent_id).await;
    let Some(provider) = config.providers.iter().find(|p| p.id == input.provider_id) else {
        if input.provider_id.starts_with("plugin:") {
            return Err(Error::Config("请先配置该订阅插件的模型后再启用".into()));
        }
        return Err(Error::Config(format!(
            "provider not found: {}",
            input.provider_id
        )));
    };
    if provider.is_plugin() {
        if !provider.is_configured_for(agent_id) {
            return Err(Error::Config("请先配置该订阅插件的模型后再启用".into()));
        }
        if !plugins
            .iter()
            .any(|p| p.id == provider.plugin_id && plugin_is_ready(p))
        {
            return Err(Error::Config("该订阅插件当前无可用账号或未启用模型".into()));
        }
    }
    let is_official = provider.is_official;
    config.active_id = input.provider_id;
    config.mode = if is_official {
        AgentMode::Direct
    } else {
        input.mode
    };
    project_live(&service, agent_id, &config, gateway_url.as_deref()).await?;
    service.set_agent_config(agent_id, &config).await?;
    Ok(Json(snapshot_with_plugins(
        agent_id,
        config,
        &plugins,
        gateway_url,
    )?))
}

async fn project_live(
    service: &ControlService,
    agent_id: AgentId,
    config: &StoredAgentConfig,
    gateway_url: Option<&str>,
) -> Result<()> {
    let needs_gateway_key = config
        .providers
        .iter()
        .find(|p| p.id == config.active_id)
        .is_some_and(|p| {
            !p.is_official
                && agent_id != AgentId::Antigravity
                && (p.is_plugin() || config.mode == AgentMode::Gateway)
        });
    let api_key = if needs_gateway_key {
        Some(ensure_external_api_key(service).await?)
    } else {
        None
    };
    let target = build_live_target(agent_id, config, gateway_url, api_key.as_deref())?;
    agents::apply_provider(agent_id, target.as_ref())
}

#[cfg(test)]
fn project_live_with_key_in(
    home: &std::path::Path,
    agent_id: AgentId,
    config: &StoredAgentConfig,
    gateway_url: Option<&str>,
    gateway_api_key: Option<&str>,
) -> Result<()> {
    let target = build_live_target(agent_id, config, gateway_url, gateway_api_key)?;
    agents::apply_provider_in(home, agent_id, target.as_ref())
}

fn build_live_target(
    agent_id: AgentId,
    config: &StoredAgentConfig,
    gateway_url: Option<&str>,
    gateway_api_key: Option<&str>,
) -> Result<Option<LiveTarget>> {
    let Some(provider) = config.providers.iter().find(|p| p.id == config.active_id) else {
        return Ok(None);
    };
    if provider.is_official {
        return Ok(None);
    }
    if agent_id == AgentId::Antigravity {
        return Ok(Some(LiveTarget {
            provider_name: provider.name.clone(),
            base_url: String::new(),
            api_key: String::new(),
            auth_field: String::new(),
            model_id: provider.model_id.clone(),
            claude_slots: provider.claude_slots.clone(),
            claude_flags: provider.claude_flags.clone(),
            reasoning_effort: provider.reasoning_effort.clone(),
            codex_1m: false,
            codex_compact_limit: None,
            wire_protocol: "oauth".into(),
            raw_config: provider.raw_config.clone(),
        }));
    }
    let use_gateway = provider.is_plugin() || config.mode == AgentMode::Gateway;
    if !use_gateway {
        if provider.base_url.trim().is_empty() {
            return Err(Error::Config("直连模式需要填写服务器地址".into()));
        }
        if provider.api_key.trim().is_empty() {
            return Err(Error::Config("直连模式需要填写 API Key".into()));
        }
        Ok(Some(LiveTarget {
            provider_name: provider.name.clone(),
            base_url: provider.base_url.clone(),
            api_key: provider.api_key.clone(),
            auth_field: provider.auth_field.clone(),
            model_id: provider.model_id.clone(),
            claude_slots: provider.claude_slots.clone(),
            claude_flags: provider.claude_flags.clone(),
            reasoning_effort: provider.reasoning_effort.clone(),
            codex_1m: provider.codex_1m,
            codex_compact_limit: provider.codex_compact_limit,
            wire_protocol: provider.wire_protocol.clone(),
            raw_config: provider.raw_config.clone(),
        }))
    } else {
        let gw_v1 = gateway_url
            .ok_or_else(|| Error::Config("local gateway address is not available".into()))?;
        let api_key = gateway_api_key
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(|| Error::Config("external API key is not available".into()))?;
        let base_url = match agent_id {
            AgentId::ClaudeCode => gw_v1.strip_suffix("/v1").unwrap_or(gw_v1).to_owned(),
            _ => gw_v1.to_owned(),
        };
        let wire_protocol = match agent_id {
            AgentId::Codex => "responses".into(),
            _ => "anthropic".into(),
        };
        let auth_field = if provider.is_plugin() {
            "ANTHROPIC_AUTH_TOKEN".into()
        } else {
            provider.auth_field.clone()
        };
        Ok(Some(LiveTarget {
            provider_name: provider.name.clone(),
            base_url,
            api_key: api_key.to_owned(),
            auth_field,
            model_id: provider.model_id.clone(),
            claude_slots: provider.claude_slots.clone(),
            claude_flags: provider.claude_flags.clone(),
            reasoning_effort: provider.reasoning_effort.clone(),
            codex_1m: provider.codex_1m,
            codex_compact_limit: provider.codex_compact_limit,
            wire_protocol,
            raw_config: provider.raw_config.clone(),
        }))
    }
}

async fn ensure_external_api_key(service: &ControlService) -> Result<String> {
    let current = service.external_api_settings().await?;
    if current.enabled && !current.api_key.trim().is_empty() {
        return Ok(current.api_key);
    }
    let key = if current.api_key.trim().is_empty() {
        format!("q1-{}", Uuid::new_v4().simple())
    } else {
        current.api_key
    };
    let saved = service
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: key,
        })
        .await?;
    Ok(saved.api_key)
}

pub(crate) async fn refresh_gateway_configs(store: &crate::store::Store, gateway_url: &str) {
    for agent_id in [AgentId::ClaudeCode, AgentId::Codex, AgentId::Antigravity] {
        let Ok(mut config) = store.agent_config(agent_id).await else {
            continue;
        };
        let Some(provider) = config.providers.iter().find(|p| p.id == config.active_id) else {
            continue;
        };
        if provider.is_official {
            if config.mode != AgentMode::Direct {
                config.mode = AgentMode::Direct;
                let _ = store.set_agent_config(agent_id, &config).await;
            }
            if agents::has_non_official_live_residue(agent_id) {
                if let Err(error) = agents::apply_provider(agent_id, None) {
                    tracing::warn!(%error, agent = agent_id.as_str(), "failed to clear non-official residue for official channel on startup");
                }
            }
            continue;
        }
        if agent_id == AgentId::Antigravity
            || (!provider.is_plugin() && config.mode != AgentMode::Gateway)
        {
            continue;
        }
        let Ok(ext) = store.external_api_settings().await else {
            continue;
        };
        if !ext.enabled || ext.api_key.trim().is_empty() {
            continue;
        }
        match build_live_target(agent_id, &config, Some(gateway_url), Some(&ext.api_key)) {
            Ok(target) => {
                if let Err(error) = agents::apply_provider(agent_id, target.as_ref()) {
                    tracing::warn!(%error, agent = agent_id.as_str(), "failed to refresh gateway config on startup");
                }
            }
            Err(error) => {
                tracing::warn!(%error, agent = agent_id.as_str(), "failed to build gateway target on startup");
            }
        }
    }
}

async fn agent_plugins(
    service: &ControlService,
    agent_id: AgentId,
) -> Vec<crate::plugin::PluginDescriptor> {
    if agent_id == AgentId::Antigravity {
        Vec::new()
    } else {
        service.plugins().await
    }
}

pub(crate) fn plugin_is_ready(plugin: &crate::plugin::PluginDescriptor) -> bool {
    plugin
        .providers
        .iter()
        .any(|provider| provider.configured && provider.models.iter().any(|model| model.enabled))
}

async fn reconcile_active_plugin(
    service: &ControlService,
    agent_id: AgentId,
    config: &mut StoredAgentConfig,
    plugins: &[crate::plugin::PluginDescriptor],
) -> Result<()> {
    let is_official = config
        .providers
        .iter()
        .find(|p| p.id == config.active_id)
        .is_some_and(|p| p.is_official);
    if is_official {
        if config.mode != AgentMode::Direct {
            config.mode = AgentMode::Direct;
            service.set_agent_config(agent_id, config).await?;
        }
        if agents::has_non_official_live_residue(agent_id) {
            agents::apply_provider(agent_id, None)?;
        }
        return Ok(());
    }
    let active_plugin_id = config
        .providers
        .iter()
        .find(|p| p.id == config.active_id)
        .filter(|p| p.is_plugin())
        .map(|p| p.plugin_id.clone())
        .or_else(|| config.active_id.strip_prefix("plugin:").map(str::to_owned));
    let Some(plugin_id) = active_plugin_id else {
        return Ok(());
    };
    let still_valid = plugins
        .iter()
        .any(|p| p.id == plugin_id && plugin_is_ready(p))
        && config
            .providers
            .iter()
            .find(|p| p.id == config.active_id)
            .is_some_and(|p| p.is_configured_for(agent_id));
    if !still_valid {
        config.active_id = "official".into();
        config.mode = AgentMode::Direct;
        agents::apply_provider(agent_id, None)?;
        service.set_agent_config(agent_id, config).await?;
    }
    Ok(())
}

fn snapshot_with_plugins(
    agent_id: AgentId,
    config: StoredAgentConfig,
    plugins: &[crate::plugin::PluginDescriptor],
    gateway_url: Option<String>,
) -> Result<AgentToolSnapshot> {
    let providers = merge_ready_plugin_providers(agent_id, &config, plugins);
    Ok(AgentToolSnapshot {
        status: agents::status_of(agent_id)?,
        providers,
        active_id: config.active_id,
        mode: config.mode,
        gateway_url,
    })
}

pub(crate) fn merge_ready_plugin_providers(
    agent_id: AgentId,
    config: &StoredAgentConfig,
    plugins: &[crate::plugin::PluginDescriptor],
) -> Vec<AgentProvider> {
    let mut merged = Vec::new();
    for provider in config.providers.iter().filter(|p| p.is_official) {
        merged.push(provider.clone());
    }
    for plugin in plugins.iter().filter(|p| plugin_is_ready(p)) {
        let canonical_id = AgentProvider::plugin_provider_id(&plugin.id);
        if let Some(existing) = config
            .providers
            .iter()
            .find(|p| p.plugin_id == plugin.id || p.id == canonical_id)
        {
            let mut item = existing.clone();
            item.id = canonical_id;
            item.plugin_id = plugin.id.clone();
            item.name = plugin.name.clone();
            item.is_official = false;
            merged.push(item);
        } else {
            merged.push(AgentProvider {
                id: canonical_id,
                name: plugin.name.clone(),
                is_official: false,
                plugin_id: plugin.id.clone(),
                base_url: String::new(),
                api_key: String::new(),
                auth_field: "ANTHROPIC_AUTH_TOKEN".into(),
                model_id: String::new(),
                claude_slots: ClaudeSlots::default(),
                claude_flags: ClaudeFlags {
                    disable_auto_mode_server: agent_id == AgentId::ClaudeCode,
                    ..ClaudeFlags::default()
                },
                reasoning_effort: String::new(),
                codex_1m: false,
                codex_compact_limit: None,
                wire_protocol: agent_id.default_wire_protocol().into(),
                notes: String::new(),
                raw_config: String::new(),
            });
        }
    }
    for provider in config
        .providers
        .iter()
        .filter(|p| !p.is_official && !p.is_plugin())
    {
        merged.push(provider.clone());
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        local_app::agents::ClaudeModelSlot,
        plugin::{PluginDescriptor, PluginModelDescriptor, PluginProviderDescriptor},
    };

    fn ready_plugin(id: &str, name: &str, model_id: &str) -> PluginDescriptor {
        PluginDescriptor {
            id: id.into(),
            name: name.into(),
            version: "0.1.0".into(),
            author: None,
            icon: "data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=".into(),
            providers: vec![PluginProviderDescriptor {
                id: "default".into(),
                plugin_id: id.into(),
                display_name: serde_json::json!(name),
                description: serde_json::Value::Null,
                provider_type: "openai".into(),
                resource_type: Some("account".into()),
                has_models: true,
                configured: true,
                models: vec![PluginModelDescriptor {
                    id: format!("plugin:{id}/default/{model_id}"),
                    plugin_id: id.into(),
                    plugin_name: name.into(),
                    provider_id: "default".into(),
                    model_id: model_id.into(),
                    display_name: model_id.into(),
                    description: None,
                    icon: String::new(),
                    provider_type: "openai".into(),
                    max_output_tokens: None,
                    images: true,
                    enabled: true,
                }],
            }],
            resources: Vec::new(),
        }
    }

    #[test]
    fn merges_ready_plugins_between_official_and_manual_providers() {
        let mut config = StoredAgentConfig::default_for(AgentId::ClaudeCode);
        config.providers.push(AgentProvider {
            id: "manual-1".into(),
            name: "My Relay".into(),
            is_official: false,
            plugin_id: String::new(),
            base_url: "https://relay.example.com".into(),
            api_key: "sk-1".into(),
            auth_field: "ANTHROPIC_AUTH_TOKEN".into(),
            model_id: "claude-sonnet-4-6".into(),
            claude_slots: ClaudeSlots::default(),
            claude_flags: ClaudeFlags::default(),
            reasoning_effort: String::new(),
            codex_1m: false,
            codex_compact_limit: None,
            wire_protocol: "anthropic".into(),
            notes: String::new(),
            raw_config: String::new(),
        });
        config.providers.push(AgentProvider {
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
                    model_id: "plugin:dev.cursorbyok.plugins.zcode/default/glm-5.3".into(),
                    support_1m: false,
                },
                ..ClaudeSlots::default()
            },
            claude_flags: ClaudeFlags::default(),
            reasoning_effort: String::new(),
            codex_1m: false,
            codex_compact_limit: None,
            wire_protocol: "anthropic".into(),
            notes: "saved note".into(),
            raw_config: String::new(),
        });

        let plugins = vec![
            ready_plugin("dev.cursorbyok.examples.codex-auth", "Codex", "gpt-5.4"),
            ready_plugin("dev.cursorbyok.plugins.zcode", "ZCode", "glm-5.3"),
        ];
        let merged = merge_ready_plugin_providers(AgentId::ClaudeCode, &config, &plugins);
        let ids: Vec<&str> = merged.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "official",
                "plugin:dev.cursorbyok.examples.codex-auth",
                "plugin:dev.cursorbyok.plugins.zcode",
                "manual-1",
            ]
        );
        assert!(!merged[1].is_configured_for(AgentId::ClaudeCode));
        assert!(merged[2].is_configured_for(AgentId::ClaudeCode));
        assert_eq!(merged[2].notes, "saved note");
    }

    #[test]
    fn plugin_backed_provider_projects_local_gateway_even_when_agent_mode_is_direct() {
        let home = tempfile::tempdir().unwrap();
        let mut config = StoredAgentConfig::default_for(AgentId::ClaudeCode);
        config.mode = AgentMode::Direct;
        let plugin_entry_id = AgentProvider::plugin_provider_id("dev.cursorbyok.plugins.zcode");
        config.providers.push(AgentProvider {
            id: plugin_entry_id.clone(),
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
        });
        config.active_id = plugin_entry_id;

        project_live_with_key_in(
            home.path(),
            AgentId::ClaudeCode,
            &config,
            Some("http://127.0.0.1:43123/byok/v1"),
            Some("q1-local-secret"),
        )
        .unwrap();

        let written: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(home.path().join(".claude").join("settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            written["env"]["ANTHROPIC_BASE_URL"],
            "http://127.0.0.1:43123/byok"
        );
        assert_eq!(written["env"]["ANTHROPIC_AUTH_TOKEN"], "q1-local-secret");
        assert_eq!(
            written["env"]["ANTHROPIC_DEFAULT_SONNET_MODEL"],
            "plugin:dev.cursorbyok.plugins.zcode/zcode/glm-5.3[1m]"
        );
    }
}
