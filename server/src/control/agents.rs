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
    pub name: String,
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
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let targets: Vec<_> = config
        .providers
        .iter()
        .filter(|p| {
            query
                .provider_id
                .as_deref()
                .is_none_or(|wanted| p.id == wanted)
        })
        .collect();
    let quotas = join_all(
        targets
            .into_iter()
            .map(|p| agent_quota::fetch_provider_quota(&client, agent_id, p)),
    )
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
    let config = service.agent_config(agent_id).await?;
    Ok(Json(snapshot(agent_id, config, gateway_url)?))
}

pub async fn upsert_provider(
    State(service): State<ControlService>,
    address: Option<Extension<InferenceAddress>>,
    Path(id): Path<String>,
    Json(input): Json<UpsertProviderInput>,
) -> Result<Json<AgentToolSnapshot>> {
    let agent_id = AgentId::parse(&id)?;
    let gateway_url = address.map(|Extension(addr)| addr.local_client_url());
    let name = input.name.trim();
    if name.is_empty() {
        return Err(Error::Config("供应商名称不能为空".into()));
    }
    let mut config = service.agent_config(agent_id).await?;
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

    let saved_id = match existing_pos {
        Some(idx) => {
            let existing = &mut config.providers[idx];
            if existing.is_official {
                return Err(Error::Config("官方默认项不支持编辑".into()));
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
    };

    if config.active_id == saved_id {
        project_live(&service, agent_id, &config, gateway_url.as_deref()).await?;
    }
    service.set_agent_config(agent_id, &config).await?;
    Ok(Json(snapshot(agent_id, config, gateway_url)?))
}

pub async fn delete_provider(
    State(service): State<ControlService>,
    address: Option<Extension<InferenceAddress>>,
    Path((id, provider_id)): Path<(String, String)>,
) -> Result<Json<AgentToolSnapshot>> {
    let agent_id = AgentId::parse(&id)?;
    let gateway_url = address.map(|Extension(addr)| addr.local_client_url());
    let mut config = service.agent_config(agent_id).await?;
    let Some(pos) = config.providers.iter().position(|p| p.id == provider_id) else {
        return Err(Error::Config(format!("provider not found: {provider_id}")));
    };
    if config.providers[pos].is_official {
        return Err(Error::Config("官方默认项不能删除".into()));
    }
    config.providers.remove(pos);
    if config.active_id == provider_id {
        config.active_id = "official".into();
        agents::apply_provider(agent_id, None)?;
    }
    service.set_agent_config(agent_id, &config).await?;
    Ok(Json(snapshot(agent_id, config, gateway_url)?))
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
    if !config.providers.iter().any(|p| p.id == input.provider_id) {
        return Err(Error::Config(format!(
            "provider not found: {}",
            input.provider_id
        )));
    }
    config.active_id = input.provider_id;
    config.mode = input.mode;
    project_live(&service, agent_id, &config, gateway_url.as_deref()).await?;
    service.set_agent_config(agent_id, &config).await?;
    Ok(Json(snapshot(agent_id, config, gateway_url)?))
}

async fn project_live(
    service: &ControlService,
    agent_id: AgentId,
    config: &StoredAgentConfig,
    gateway_url: Option<&str>,
) -> Result<()> {
    let Some(provider) = config.providers.iter().find(|p| p.id == config.active_id) else {
        return agents::apply_provider(agent_id, None);
    };
    if provider.is_official || agent_id == AgentId::Antigravity {
        return agents::apply_provider(agent_id, None);
    }
    match config.mode {
        AgentMode::Direct => {
            if provider.base_url.trim().is_empty() {
                return Err(Error::Config("直连模式需要填写服务器地址".into()));
            }
            if provider.api_key.trim().is_empty() {
                return Err(Error::Config("直连模式需要填写 API Key".into()));
            }
            agents::apply_provider(
                agent_id,
                Some(&LiveTarget {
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
                }),
            )
        }
        AgentMode::Gateway => {
            let gw_v1 = gateway_url
                .ok_or_else(|| Error::Config("local gateway address is not available".into()))?;
            let api_key = ensure_external_api_key(service).await?;
            let base_url = match agent_id {
                AgentId::ClaudeCode => gw_v1.strip_suffix("/v1").unwrap_or(gw_v1).to_owned(),
                _ => gw_v1.to_owned(),
            };
            let wire_protocol = match agent_id {
                AgentId::Codex => "responses".into(),
                _ => "anthropic".into(),
            };
            agents::apply_provider(
                agent_id,
                Some(&LiveTarget {
                    provider_name: provider.name.clone(),
                    base_url,
                    api_key,
                    auth_field: provider.auth_field.clone(),
                    model_id: provider.model_id.clone(),
                    claude_slots: provider.claude_slots.clone(),
                    claude_flags: provider.claude_flags.clone(),
                    reasoning_effort: provider.reasoning_effort.clone(),
                    codex_1m: provider.codex_1m,
                    codex_compact_limit: provider.codex_compact_limit,
                    wire_protocol,
                    raw_config: provider.raw_config.clone(),
                }),
            )
        }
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
    for agent_id in [AgentId::ClaudeCode, AgentId::Codex] {
        let Ok(config) = store.agent_config(agent_id).await else {
            continue;
        };
        if config.mode != AgentMode::Gateway {
            continue;
        }
        let Some(provider) = config.providers.iter().find(|p| p.id == config.active_id) else {
            continue;
        };
        if provider.is_official {
            continue;
        }
        let Ok(ext) = store.external_api_settings().await else {
            continue;
        };
        if !ext.enabled || ext.api_key.trim().is_empty() {
            continue;
        }
        let base_url = match agent_id {
            AgentId::ClaudeCode => gateway_url
                .strip_suffix("/v1")
                .unwrap_or(gateway_url)
                .to_owned(),
            _ => gateway_url.to_owned(),
        };
        let wire_protocol = match agent_id {
            AgentId::Codex => "responses".into(),
            _ => "anthropic".into(),
        };
        if let Err(error) = agents::apply_provider(
            agent_id,
            Some(&LiveTarget {
                provider_name: provider.name.clone(),
                base_url,
                api_key: ext.api_key,
                auth_field: provider.auth_field.clone(),
                model_id: provider.model_id.clone(),
                claude_slots: provider.claude_slots.clone(),
                claude_flags: provider.claude_flags.clone(),
                reasoning_effort: provider.reasoning_effort.clone(),
                codex_1m: provider.codex_1m,
                codex_compact_limit: provider.codex_compact_limit,
                wire_protocol,
                raw_config: provider.raw_config.clone(),
            }),
        ) {
            tracing::warn!(%error, agent = agent_id.as_str(), "failed to refresh gateway config on startup");
        }
    }
}

fn snapshot(
    agent_id: AgentId,
    config: StoredAgentConfig,
    gateway_url: Option<String>,
) -> Result<AgentToolSnapshot> {
    Ok(AgentToolSnapshot {
        status: agents::status_of(agent_id)?,
        providers: config.providers,
        active_id: config.active_id,
        mode: config.mode,
        gateway_url,
    })
}
