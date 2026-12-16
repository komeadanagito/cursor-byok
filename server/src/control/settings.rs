//! Implements settings management endpoints.
use crate::Result;
use axum::{
    extract::State,
    http::{header, HeaderMap},
    Extension, Json,
};
use serde::{Deserialize, Serialize};

use crate::store::{
    AgentWindowMode, AgentWindowSettings, ClearStorageResult, CommitPromptLocale, CommitSettings,
    DesktopSettings, ExternalApiSettings, LocalRunSettings, PortSettings, ProxySettings,
    ProxySettingsInput, StatisticsStorage, StatisticsStorageScope, TabSettings,
};

use super::{ControlService, ObservabilitySettings};

pub async fn get(State(service): State<ControlService>) -> Result<Json<ObservabilitySettings>> {
    Ok(Json(service.observability().await?))
}

pub async fn update(
    State(service): State<ControlService>,
    Json(settings): Json<ObservabilitySettings>,
) -> Result<Json<ObservabilitySettings>> {
    Ok(Json(service.set_observability(settings).await?))
}

pub async fn get_ports(State(service): State<ControlService>) -> Result<Json<PortSettings>> {
    Ok(Json(service.ports().await?))
}

pub async fn update_ports(
    State(service): State<ControlService>,
    Json(settings): Json<PortSettings>,
) -> Result<Json<PortSettings>> {
    Ok(Json(service.set_ports(settings).await?))
}

#[derive(Serialize)]
pub struct ExternalApiView {
    #[serde(flatten)]
    settings: ExternalApiSettings,
    base_url: Option<String>,
}

pub async fn get_external_api(
    State(service): State<ControlService>,
    address: Option<Extension<super::InferenceAddress>>,
) -> Result<Json<ExternalApiView>> {
    Ok(Json(ExternalApiView {
        settings: service.external_api_settings().await?,
        base_url: address.map(|Extension(address)| address.local_client_url()),
    }))
}

pub async fn update_external_api(
    State(service): State<ControlService>,
    address: Option<Extension<super::InferenceAddress>>,
    Json(settings): Json<ExternalApiSettings>,
) -> Result<Json<ExternalApiView>> {
    Ok(Json(ExternalApiView {
        settings: service.set_external_api_settings(settings).await?,
        base_url: address.map(|Extension(address)| address.local_client_url()),
    }))
}

pub async fn get_storage(State(service): State<ControlService>) -> Result<Json<StatisticsStorage>> {
    Ok(Json(service.statistics_storage().await?))
}

pub async fn clear_storage(
    State(service): State<ControlService>,
    input: Option<Json<ClearStorageInput>>,
) -> Result<Json<ClearStorageResult>> {
    let scope = input.map(|Json(input)| input.scope).unwrap_or_default();
    Ok(Json(service.clear_statistics_storage(scope).await?))
}

#[derive(Deserialize)]
pub struct ClearStorageInput {
    #[serde(default)]
    pub scope: StatisticsStorageScope,
}

/// VACUUM rewrites the whole file while holding the write session, so the
/// request can legitimately take long on a large database.
pub async fn compact_storage(
    State(service): State<ControlService>,
) -> Result<Json<crate::store::Compaction>> {
    Ok(Json(service.compact_storage().await?))
}

pub async fn get_retention(
    State(service): State<ControlService>,
) -> Result<Json<crate::store::RetentionSettings>> {
    Ok(Json(service.retention_settings().await?))
}

pub async fn update_retention(
    State(service): State<ControlService>,
    Json(settings): Json<crate::store::RetentionSettings>,
) -> Result<Json<crate::store::RetentionSettings>> {
    Ok(Json(service.set_retention_settings(settings).await?))
}

pub async fn get_proxy(State(service): State<ControlService>) -> Result<Json<ProxySettings>> {
    Ok(Json(service.proxy_settings().await?))
}

pub async fn update_proxy(
    State(service): State<ControlService>,
    Json(settings): Json<ProxySettingsInput>,
) -> Result<Json<ProxySettings>> {
    Ok(Json(service.set_proxy_settings(settings).await?))
}

pub async fn get_tab(State(service): State<ControlService>) -> Result<Json<TabSettings>> {
    Ok(Json(service.tab_settings().await?))
}

pub async fn update_tab(
    State(service): State<ControlService>,
    Json(settings): Json<TabSettings>,
) -> Result<Json<TabSettings>> {
    Ok(Json(service.set_tab_settings(settings).await?))
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct SemanticSearchSettings {
    pub enabled: bool,
}

pub async fn get_semantic_search(
    State(service): State<ControlService>,
) -> Result<Json<SemanticSearchSettings>> {
    Ok(Json(SemanticSearchSettings {
        enabled: service.semantic_search_enabled().await?,
    }))
}

pub async fn update_semantic_search(
    State(service): State<ControlService>,
    Json(settings): Json<SemanticSearchSettings>,
) -> Result<Json<SemanticSearchSettings>> {
    service
        .set_semantic_search_enabled(settings.enabled)
        .await?;
    Ok(Json(settings))
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct CacheWarmupSettings {
    pub enabled: bool,
}

pub async fn get_cache_warmup(
    State(service): State<ControlService>,
) -> Result<Json<CacheWarmupSettings>> {
    Ok(Json(CacheWarmupSettings {
        enabled: service.cache_warmup_enabled().await?,
    }))
}

pub async fn update_cache_warmup(
    State(service): State<ControlService>,
    Json(settings): Json<CacheWarmupSettings>,
) -> Result<Json<CacheWarmupSettings>> {
    service.set_cache_warmup_enabled(settings.enabled).await?;
    Ok(Json(settings))
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct MinimalModeSettings {
    pub enabled: bool,
}

pub async fn get_minimal_mode(
    State(service): State<ControlService>,
) -> Result<Json<MinimalModeSettings>> {
    Ok(Json(MinimalModeSettings {
        enabled: service.minimal_mode_enabled().await?,
    }))
}

pub async fn update_minimal_mode(
    State(service): State<ControlService>,
    Json(settings): Json<MinimalModeSettings>,
) -> Result<Json<MinimalModeSettings>> {
    service.set_minimal_mode_enabled(settings.enabled).await?;
    Ok(Json(settings))
}

#[derive(Serialize)]
pub struct LocalRunSettingsView {
    pub auto_allow_ssh_hosts: Vec<String>,
    pub known_ssh_hosts: Vec<String>,
}

pub async fn get_local_run(
    State(service): State<ControlService>,
) -> Result<Json<LocalRunSettingsView>> {
    let settings = service.local_run_settings().await?;
    let known_ssh_hosts = discover_ssh_hosts(&settings.auto_allow_ssh_hosts);
    Ok(Json(LocalRunSettingsView {
        auto_allow_ssh_hosts: settings.auto_allow_ssh_hosts,
        known_ssh_hosts,
    }))
}

pub async fn update_local_run(
    State(service): State<ControlService>,
    Json(settings): Json<LocalRunSettings>,
) -> Result<Json<LocalRunSettingsView>> {
    let saved = service.set_local_run_settings(settings).await?;
    let known_ssh_hosts = discover_ssh_hosts(&saved.auto_allow_ssh_hosts);
    Ok(Json(LocalRunSettingsView {
        auto_allow_ssh_hosts: saved.auto_allow_ssh_hosts,
        known_ssh_hosts,
    }))
}

#[derive(Serialize)]
pub struct AgentWindowSettingsView {
    pub mode: AgentWindowMode,
    pub ssh_remote_proxy_port: u16,
    pub local_proxy_port: Option<u16>,
    pub ca_ready: bool,
    pub configured_ssh_hosts: Vec<String>,
    pub known_ssh_hosts: Vec<String>,
    pub manual_setup_snippet: Option<String>,
}

#[derive(Deserialize)]
pub struct UpdateAgentWindowInput {
    pub mode: AgentWindowMode,
    pub ssh_remote_proxy_port: u16,
}

#[derive(Deserialize)]
pub struct AgentWindowSshHostInput {
    pub host: String,
    #[serde(default)]
    pub local_only: bool,
}

#[derive(Serialize)]
pub struct AgentWindowSshActionResult {
    pub settings: AgentWindowSettingsView,
    pub remote_applied: bool,
    pub manual_snippet: Option<String>,
}

async fn build_agent_window_view(
    service: &ControlService,
    settings: AgentWindowSettings,
) -> AgentWindowSettingsView {
    let mut configured = settings.configured_ssh_hosts;
    for host in crate::local_app::ssh_molten::list_managed_hosts() {
        if !configured
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&host))
        {
            configured.push(host);
        }
    }
    configured.sort();
    let known_ssh_hosts = discover_ssh_hosts(&configured);
    let local_proxy_port = service.active_or_saved_proxy_port().await;
    let ca_pem = service.cursor_harness().ca_cert_pem().ok();
    let ca_ready = ca_pem.is_some();
    let manual_setup_snippet = match (ca_pem.as_deref(), local_proxy_port) {
        (Some(pem), Some(local_port)) => {
            Some(crate::local_app::ssh_molten::build_manual_setup_snippet(
                known_ssh_hosts.first().map(String::as_str).unwrap_or(""),
                pem,
                settings.ssh_remote_proxy_port,
                local_port,
            ))
        }
        _ => None,
    };
    AgentWindowSettingsView {
        mode: settings.mode,
        ssh_remote_proxy_port: settings.ssh_remote_proxy_port,
        local_proxy_port,
        ca_ready,
        configured_ssh_hosts: configured,
        known_ssh_hosts,
        manual_setup_snippet,
    }
}

pub async fn get_agent_window(
    State(service): State<ControlService>,
) -> Result<Json<AgentWindowSettingsView>> {
    let settings = service.agent_window_settings().await?;
    Ok(Json(build_agent_window_view(&service, settings).await))
}

pub async fn update_agent_window(
    State(service): State<ControlService>,
    Json(input): Json<UpdateAgentWindowInput>,
) -> Result<Json<AgentWindowSettingsView>> {
    let saved = service
        .set_agent_window_settings(input.mode, input.ssh_remote_proxy_port)
        .await?;
    Ok(Json(build_agent_window_view(&service, saved).await))
}

pub async fn setup_agent_window_ssh(
    State(service): State<ControlService>,
    Json(input): Json<AgentWindowSshHostInput>,
) -> Result<Json<AgentWindowSshActionResult>> {
    let (saved, remote_applied, manual_snippet) = service
        .setup_agent_window_ssh(&input.host, input.local_only)
        .await?;
    let view = build_agent_window_view(&service, saved).await;
    Ok(Json(AgentWindowSshActionResult {
        settings: view,
        remote_applied,
        manual_snippet,
    }))
}

pub async fn remove_agent_window_ssh(
    State(service): State<ControlService>,
    Json(input): Json<AgentWindowSshHostInput>,
) -> Result<Json<AgentWindowSshActionResult>> {
    let (saved, remote_applied) = service.remove_agent_window_ssh(&input.host).await?;
    let view = build_agent_window_view(&service, saved).await;
    Ok(Json(AgentWindowSshActionResult {
        settings: view,
        remote_applied,
        manual_snippet: None,
    }))
}

fn discover_ssh_hosts(saved: &[String]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut hosts = Vec::new();
    let mut push = |host: &str| {
        let host = host.trim();
        if host.is_empty() {
            return;
        }
        if seen.insert(host.to_ascii_lowercase()) {
            hosts.push(host.to_owned());
        }
    };
    if let Ok(dir) = crate::config::managed_data_dir() {
        if let Ok(text) = std::fs::read_to_string(dir.join("ssh-agent-hosts.json")) {
            if let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(&text) {
                for entry in entries {
                    if let Some(host) = entry.get("host").and_then(serde_json::Value::as_str) {
                        push(host);
                    }
                }
            }
        }
    }
    for host in saved {
        push(host);
    }
    if let Some(home) = dirs::home_dir() {
        if let Ok(text) = std::fs::read_to_string(home.join(".ssh").join("config")) {
            for line in text.lines() {
                let line = line.split('#').next().unwrap_or("").trim();
                let mut parts = line.split_whitespace();
                let Some(keyword) = parts.next() else {
                    continue;
                };
                if !keyword.eq_ignore_ascii_case("host") {
                    continue;
                }
                for alias in parts {
                    if alias.contains('*')
                        || alias.contains('?')
                        || alias.starts_with('!')
                        || alias.ends_with("-byok-tunnel")
                    {
                        continue;
                    }
                    push(alias);
                }
            }
        }
    }
    hosts
}

pub async fn get_vision(
    State(service): State<ControlService>,
) -> Result<Json<crate::store::VisionSettings>> {
    Ok(Json(service.vision_settings().await?))
}
pub async fn update_vision(
    State(service): State<ControlService>,
    Json(settings): Json<crate::store::VisionSettings>,
) -> Result<Json<crate::store::VisionSettings>> {
    service.set_vision_settings(&settings).await?;
    Ok(Json(settings))
}

pub async fn get_desktop(State(service): State<ControlService>) -> Result<Json<DesktopSettings>> {
    Ok(Json(service.desktop_settings().await?))
}

pub async fn update_desktop(
    State(service): State<ControlService>,
    Json(settings): Json<DesktopSettings>,
) -> Result<Json<DesktopSettings>> {
    service.set_desktop_settings(settings).await?;
    get_desktop(State(service)).await
}

#[derive(Deserialize)]
pub struct DesktopLanguage {
    pub language: String,
}

/// The desktop app reports its interface language here, so prompts the server
/// writes into Cursor (the local_run approval) follow it.
pub async fn update_desktop_language(
    State(service): State<ControlService>,
    Json(body): Json<DesktopLanguage>,
) -> Result<Json<DesktopSettings>> {
    Ok(Json(service.set_desktop_language(&body.language).await?))
}

/// Settings view for commit message generation. Empty `model_id` means 直连
/// (forward the original Cursor RPC). A non-empty value is a configured
/// built-in or plugin model identifier. Empty `prompt` means "use the built-in default".
#[derive(Serialize)]
pub struct CommitSettingsView {
    pub model_id: String,
    pub prompt: String,
    pub prompt_locale: CommitPromptLocale,
    pub default_prompt: &'static str,
}

impl CommitSettingsView {
    fn new(settings: CommitSettings, default_locale: CommitPromptLocale) -> Self {
        Self {
            model_id: settings.model_id,
            prompt: settings.prompt,
            prompt_locale: settings.prompt_locale,
            default_prompt: default_locale.default_prompt(),
        }
    }
}

pub async fn get_commit(
    State(service): State<ControlService>,
    headers: HeaderMap,
) -> Result<Json<CommitSettingsView>> {
    let settings = service.commit_settings().await?;
    Ok(Json(CommitSettingsView::new(
        settings,
        requested_commit_locale(&headers),
    )))
}

pub async fn update_commit(
    State(service): State<ControlService>,
    Json(settings): Json<CommitSettings>,
) -> Result<Json<CommitSettingsView>> {
    let saved = service.set_commit_settings(settings).await?;
    let default_locale = saved.prompt_locale;
    Ok(Json(CommitSettingsView::new(saved, default_locale)))
}

fn requested_commit_locale(headers: &HeaderMap) -> CommitPromptLocale {
    headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|value| value.to_str().ok())
        .map(CommitPromptLocale::from_interface_language)
        .unwrap_or(CommitPromptLocale::EnUs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_default_prompt_locale_comes_from_interface_language() {
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT_LANGUAGE, "zh-CN".parse().unwrap());
        assert_eq!(requested_commit_locale(&headers), CommitPromptLocale::ZhCn);

        headers.insert(header::ACCEPT_LANGUAGE, "en-US".parse().unwrap());
        assert_eq!(requested_commit_locale(&headers), CommitPromptLocale::EnUs);

        headers.insert(header::ACCEPT_LANGUAGE, "pt-BR".parse().unwrap());
        assert_eq!(requested_commit_locale(&headers), CommitPromptLocale::EnUs);
    }
}
