//! Detects and writes live config files for Claude Code, Codex, and Antigravity (OAuth-only) using cc-switch schemas.
use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{Error, Result};

const CODEX_PROVIDER_ID: &str = "custom";
const LEGACY_CODEX_PROVIDER_ID: &str = "queryone";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentId {
    ClaudeCode,
    Codex,
    Antigravity,
}

impl AgentId {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "claude" | "claude_code" => Ok(Self::ClaudeCode),
            "codex" => Ok(Self::Codex),
            "antigravity" | "agy" => Ok(Self::Antigravity),
            other => Err(Error::Config(format!("unknown agent id: {other}"))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
        }
    }

    pub fn default_wire_protocol(self) -> &'static str {
        match self {
            Self::ClaudeCode => "anthropic",
            Self::Codex => "responses",
            Self::Antigravity => "oauth",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    #[default]
    Direct,
    Gateway,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeModelSlot {
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub support_1m: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeSlots {
    #[serde(default)]
    pub sonnet: ClaudeModelSlot,
    #[serde(default)]
    pub opus: ClaudeModelSlot,
    #[serde(default)]
    pub fable: ClaudeModelSlot,
    #[serde(default)]
    pub haiku: ClaudeModelSlot,
    #[serde(default)]
    pub subagent: ClaudeModelSlot,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeFlags {
    #[serde(default)]
    pub hide_attribution: bool,
    #[serde(default)]
    pub enable_tool_search: bool,
    #[serde(default)]
    pub disable_autoupdater: bool,
    #[serde(default)]
    pub disable_artifact: bool,
    #[serde(default)]
    pub disable_auto_mode_server: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProvider {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub is_official: bool,
    #[serde(default)]
    pub plugin_id: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    /// Auth env var for Claude Code: `ANTHROPIC_AUTH_TOKEN` (default) or `ANTHROPIC_API_KEY`.
    #[serde(default)]
    pub auth_field: String,
    /// Primary model: `ANTHROPIC_MODEL` for Claude Code, `model` for Codex.
    #[serde(default)]
    pub model_id: String,
    /// Full cc-switch 5-role model mapping for Claude Code.
    #[serde(default)]
    pub claude_slots: ClaudeSlots,
    #[serde(default)]
    pub claude_flags: ClaudeFlags,
    /// Codex `model_reasoning_effort` (`low` | `medium` | `high` | `xhigh`).
    #[serde(default)]
    pub reasoning_effort: String,
    /// Codex 1M context window (`model_context_window = 1000000`).
    #[serde(default)]
    pub codex_1m: bool,
    #[serde(default)]
    pub codex_compact_limit: Option<u64>,
    #[serde(default)]
    pub wire_protocol: String,
    #[serde(default)]
    pub notes: String,
    /// Optional raw `settings.json` (Claude) or `config.toml` (Codex) edited by the user.
    #[serde(default)]
    pub raw_config: String,
}

impl AgentProvider {
    pub fn plugin_provider_id(plugin_id: &str) -> String {
        format!("plugin:{}", plugin_id.trim())
    }

    pub fn is_plugin(&self) -> bool {
        !self.plugin_id.trim().is_empty()
    }

    pub fn is_configured_for(&self, agent_id: AgentId) -> bool {
        if self.is_official || !self.is_plugin() {
            return true;
        }
        match agent_id {
            AgentId::ClaudeCode => [
                self.model_id.as_str(),
                self.claude_slots.sonnet.model_id.as_str(),
                self.claude_slots.opus.model_id.as_str(),
                self.claude_slots.fable.model_id.as_str(),
                self.claude_slots.haiku.model_id.as_str(),
                self.claude_slots.subagent.model_id.as_str(),
            ]
            .into_iter()
            .any(|value| !strip_1m_suffix(value).is_empty()),
            AgentId::Codex | AgentId::Antigravity => !strip_1m_suffix(&self.model_id).is_empty(),
        }
    }

    pub fn fallback_plugin_model(&self, agent_id: AgentId, requested: &str) -> Option<String> {
        if !self.is_plugin() {
            return None;
        }
        match agent_id {
            AgentId::ClaudeCode => {
                let lower = requested.to_ascii_lowercase();
                let candidates: [&str; 6] = if lower.contains("haiku") {
                    [
                        &self.claude_slots.haiku.model_id,
                        &self.claude_slots.subagent.model_id,
                        &self.claude_slots.sonnet.model_id,
                        &self.model_id,
                        &self.claude_slots.opus.model_id,
                        &self.claude_slots.fable.model_id,
                    ]
                } else if lower.contains("opus") {
                    [
                        &self.claude_slots.opus.model_id,
                        &self.claude_slots.sonnet.model_id,
                        &self.model_id,
                        &self.claude_slots.haiku.model_id,
                        &self.claude_slots.subagent.model_id,
                        &self.claude_slots.fable.model_id,
                    ]
                } else if lower.contains("fable") {
                    [
                        &self.claude_slots.fable.model_id,
                        &self.claude_slots.opus.model_id,
                        &self.claude_slots.sonnet.model_id,
                        &self.model_id,
                        &self.claude_slots.haiku.model_id,
                        &self.claude_slots.subagent.model_id,
                    ]
                } else {
                    [
                        &self.model_id,
                        &self.claude_slots.sonnet.model_id,
                        &self.claude_slots.opus.model_id,
                        &self.claude_slots.haiku.model_id,
                        &self.claude_slots.subagent.model_id,
                        &self.claude_slots.fable.model_id,
                    ]
                };
                candidates
                    .into_iter()
                    .map(strip_1m_suffix)
                    .find(|value| !value.is_empty())
                    .map(str::to_owned)
            }
            AgentId::Codex | AgentId::Antigravity => {
                let model = strip_1m_suffix(&self.model_id);
                (!model.is_empty()).then(|| model.to_owned())
            }
        }
    }
}

fn strip_1m_suffix(model: &str) -> &str {
    let trimmed = model.trim();
    if trimmed.len() > 4 && trimmed[trimmed.len() - 4..].eq_ignore_ascii_case("[1m]") {
        trimmed[..trimmed.len() - 4].trim_end()
    } else {
        trimmed
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAgentConfig {
    pub providers: Vec<AgentProvider>,
    pub active_id: String,
    #[serde(default)]
    pub mode: AgentMode,
}

impl StoredAgentConfig {
    pub fn default_for(id: AgentId) -> Self {
        let official_name = match id {
            AgentId::ClaudeCode => "Anthropic Official",
            AgentId::Codex => "OpenAI Official",
            AgentId::Antigravity => "Google Official",
        };
        Self {
            providers: vec![AgentProvider {
                id: "official".into(),
                name: official_name.into(),
                is_official: true,
                plugin_id: String::new(),
                base_url: String::new(),
                api_key: String::new(),
                auth_field: "ANTHROPIC_AUTH_TOKEN".into(),
                model_id: String::new(),
                claude_slots: ClaudeSlots::default(),
                claude_flags: ClaudeFlags::default(),
                reasoning_effort: String::new(),
                codex_1m: false,
                codex_compact_limit: None,
                wire_protocol: id.default_wire_protocol().into(),
                notes: String::new(),
                raw_config: String::new(),
            }],
            active_id: "official".into(),
            mode: AgentMode::Direct,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentStatus {
    pub id: AgentId,
    pub installed: bool,
    pub config_path: Option<String>,
    pub live_model: Option<String>,
    pub live_base_url: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AntigravitySnapshot {
    pub installed: bool,
    pub config_path: String,
    pub config_json: String,
    pub default_model: String,
}

#[derive(Clone, Debug)]
pub struct LiveTarget {
    pub provider_name: String,
    pub base_url: String,
    pub api_key: String,
    pub auth_field: String,
    pub model_id: String,
    pub claude_slots: ClaudeSlots,
    pub claude_flags: ClaudeFlags,
    pub reasoning_effort: String,
    pub codex_1m: bool,
    pub codex_compact_limit: Option<u64>,
    pub wire_protocol: String,
    pub raw_config: String,
}

pub fn status_of(id: AgentId) -> Result<AgentStatus> {
    let home = user_home()?;
    Ok(status_of_in(&home, id))
}

pub fn apply_provider(id: AgentId, target: Option<&LiveTarget>) -> Result<()> {
    let home = user_home()?;
    apply_provider_in(&home, id, target)
}

pub fn apply_provider_in(home: &Path, id: AgentId, target: Option<&LiveTarget>) -> Result<()> {
    match (id, target) {
        (AgentId::ClaudeCode, Some(t)) => apply_claude_in(home, t),
        (AgentId::ClaudeCode, None) => reset_claude_in(home),
        (AgentId::Codex, Some(t)) => apply_codex_in(home, t),
        (AgentId::Codex, None) => reset_codex_in(home),
        (AgentId::Antigravity, Some(t)) => apply_antigravity_in(home, t),
        (AgentId::Antigravity, None) => reset_antigravity_in(home),
    }
}

pub fn has_non_official_live_residue(id: AgentId) -> bool {
    let Ok(home) = user_home() else {
        return false;
    };
    has_non_official_live_residue_in(&home, id)
}

pub fn has_non_official_live_residue_in(home: &Path, id: AgentId) -> bool {
    let status = status_of_in(home, id);
    if status.live_base_url.is_some()
        || status
            .live_model
            .as_deref()
            .is_some_and(|model| model.starts_with("plugin:") || model.contains('/'))
    {
        return true;
    }
    match id {
        AgentId::ClaudeCode => {
            let Ok(raw) = fs::read_to_string(claude_settings_path(home)) else {
                return false;
            };
            let Ok(json) = serde_json::from_str::<Value>(&raw) else {
                return false;
            };
            let Some(env) = json.get("env").and_then(Value::as_object) else {
                return false;
            };
            [
                "ANTHROPIC_BASE_URL",
                "ANTHROPIC_AUTH_TOKEN",
                "ANTHROPIC_DEFAULT_SONNET_MODEL",
                "ANTHROPIC_DEFAULT_OPUS_MODEL",
                "ANTHROPIC_DEFAULT_FABLE_MODEL",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                "CLAUDE_CODE_SUBAGENT_MODEL",
                "CLAUDE_CODE_AUTO_MODE_SERVER",
            ]
            .iter()
            .any(|key| env.contains_key(*key))
        }
        AgentId::Codex => {
            let Ok(raw) = fs::read_to_string(codex_config_path(home)) else {
                return false;
            };
            let mut in_section = false;
            for line in raw.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                if trimmed.starts_with('[') && trimmed.ends_with(']') {
                    in_section = true;
                    let section = trimmed[1..trimmed.len() - 1].trim();
                    if section == format!("model_providers.{CODEX_PROVIDER_ID}")
                        || section == format!("model_providers.{LEGACY_CODEX_PROVIDER_ID}")
                    {
                        return true;
                    }
                    continue;
                }
                if !in_section {
                    if let Some((key, _)) = parse_toml_kv(trimmed) {
                        if matches!(
                            key,
                            "model_provider"
                                | "disable_response_storage"
                                | "model_context_window"
                                | "model_auto_compact_token_limit"
                        ) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        AgentId::Antigravity => {
            let Ok(root) = read_json_object(&antigravity_config_path(home)) else {
                return false;
            };
            root.get("gateway").is_some()
        }
    }
}

pub fn antigravity_snapshot() -> Result<AntigravitySnapshot> {
    let home = user_home()?;
    antigravity_snapshot_in(&home)
}

pub fn save_antigravity_config(
    config_json: &str,
    default_model: &str,
) -> Result<AntigravitySnapshot> {
    let home = user_home()?;
    save_antigravity_config_in(&home, config_json, default_model)
}

fn user_home() -> Result<PathBuf> {
    dirs::home_dir().ok_or_else(|| Error::Config("cannot determine user home directory".into()))
}

fn status_of_in(home: &Path, id: AgentId) -> AgentStatus {
    match id {
        AgentId::ClaudeCode => claude_status_in(home),
        AgentId::Codex => codex_status_in(home),
        AgentId::Antigravity => {
            let cli_dir = home.join(".gemini").join("antigravity-cli");
            let path = antigravity_config_path(home);
            let live_model = read_json_object(&path).ok().and_then(|root| {
                root.get("models")
                    .and_then(|m| m.get("default"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            });
            AgentStatus {
                id: AgentId::Antigravity,
                installed: super::cli_tools::find_agy_executable().is_some() || cli_dir.is_dir(),
                config_path: Some(path.to_string_lossy().into_owned()),
                live_model,
                live_base_url: None,
            }
        }
    }
}

fn claude_settings_path(home: &Path) -> PathBuf {
    home.join(".claude").join("settings.json")
}

fn codex_config_path(home: &Path) -> PathBuf {
    home.join(".codex").join("config.toml")
}

#[cfg(test)]
fn codex_auth_path(home: &Path) -> PathBuf {
    home.join(".codex").join("auth.json")
}

fn antigravity_config_path(home: &Path) -> PathBuf {
    home.join(".gemini").join("config").join("config.json")
}

fn antigravity_snapshot_in(home: &Path) -> Result<AntigravitySnapshot> {
    let cli_dir = home.join(".gemini").join("antigravity-cli");
    let path = antigravity_config_path(home);
    let installed = super::cli_tools::find_agy_executable().is_some() || cli_dir.is_dir();
    let root = read_json_object(&path).unwrap_or_else(|_| Value::Object(Map::new()));
    let default_model = root
        .get("models")
        .and_then(|m| m.get("default"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let config_json = serde_json::to_string_pretty(&root)?;
    Ok(AntigravitySnapshot {
        installed,
        config_path: path.to_string_lossy().into_owned(),
        config_json,
        default_model,
    })
}

fn save_antigravity_config_in(
    home: &Path,
    config_json: &str,
    default_model: &str,
) -> Result<AntigravitySnapshot> {
    let path = antigravity_config_path(home);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut root: Value = if config_json.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(config_json)
            .map_err(|e| Error::Config(format!("config.json 格式错误: {e}")))?
    };
    let obj = root
        .as_object_mut()
        .ok_or_else(|| Error::Config("config.json 顶层必须是 JSON 对象".into()))?;
    // Ensure OAuth mode: never inject third-party API gateway.
    obj.remove("gateway");
    let model = default_model.trim();
    if !model.is_empty() {
        let models = obj
            .entry("models")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(m) = models.as_object_mut() {
            m.insert("default".into(), Value::String(model.to_owned()));
        }
    }
    fs::write(&path, serde_json::to_string_pretty(&root)? + "\n")?;
    antigravity_snapshot_in(home)
}

fn apply_antigravity_in(home: &Path, target: &LiveTarget) -> Result<()> {
    let path = antigravity_config_path(home);
    let mut existing = read_json_object(&path).unwrap_or_else(|_| Value::Object(Map::new()));
    if !target.raw_config.trim().is_empty() {
        let overlay: Value = serde_json::from_str(&target.raw_config)
            .map_err(|e| Error::Config(format!("config.json 格式错误: {e}")))?;
        if let (Some(dst), Some(src)) = (existing.as_object_mut(), overlay.as_object()) {
            for (k, v) in src {
                if k != "gateway" {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
    }
    let config_json = serde_json::to_string_pretty(&existing)?;
    save_antigravity_config_in(home, &config_json, &target.model_id)?;
    Ok(())
}

fn reset_antigravity_in(home: &Path) -> Result<()> {
    let path = antigravity_config_path(home);
    if !path.is_file() {
        return Ok(());
    }
    let mut root = read_json_object(&path)?;
    if let Some(obj) = root.as_object_mut() {
        obj.remove("gateway");
        if let Some(models) = obj.get_mut("models").and_then(Value::as_object_mut) {
            if models
                .get("default")
                .and_then(Value::as_str)
                .is_some_and(|m| m.starts_with("plugin:"))
            {
                models.remove("default");
            }
        }
    }
    fs::write(&path, serde_json::to_string_pretty(&root)? + "\n")?;
    Ok(())
}

fn claude_status_in(home: &Path) -> AgentStatus {
    let dir = home.join(".claude");
    let path = claude_settings_path(home);
    let installed = dir.is_dir() || command_exists("claude");
    let mut live_model = None;
    let mut live_base_url = None;
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(json) = serde_json::from_str::<Value>(&raw) {
            let env = json.get("env");
            live_model = env
                .and_then(|e| e.get("ANTHROPIC_MODEL"))
                .and_then(Value::as_str)
                .or_else(|| {
                    env.and_then(|e| e.get("ANTHROPIC_DEFAULT_SONNET_MODEL"))
                        .and_then(Value::as_str)
                })
                .or_else(|| json.get("model").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            live_base_url = env
                .and_then(|e| e.get("ANTHROPIC_BASE_URL"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
    }
    AgentStatus {
        id: AgentId::ClaudeCode,
        installed,
        config_path: Some(path.to_string_lossy().into_owned()),
        live_model,
        live_base_url,
    }
}

fn codex_status_in(home: &Path) -> AgentStatus {
    let dir = home.join(".codex");
    let path = codex_config_path(home);
    let installed = dir.is_dir() || command_exists("codex");
    let mut live_model = None;
    let mut active_provider = None;
    let mut live_base_url = None;
    if let Ok(raw) = fs::read_to_string(&path) {
        let mut current_section = String::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                current_section = trimmed[1..trimmed.len() - 1].trim().to_string();
                continue;
            }
            if let Some((key, value)) = parse_toml_kv(trimmed) {
                if current_section.is_empty() {
                    if key == "model" {
                        live_model = Some(value);
                    } else if key == "model_provider" {
                        active_provider = Some(value);
                    }
                } else if (current_section == format!("model_providers.{CODEX_PROVIDER_ID}")
                    || current_section == format!("model_providers.{LEGACY_CODEX_PROVIDER_ID}"))
                    && key == "base_url"
                {
                    live_base_url = Some(value);
                }
            }
        }
    }
    if !matches!(
        active_provider.as_deref(),
        Some(CODEX_PROVIDER_ID | LEGACY_CODEX_PROVIDER_ID)
    ) {
        live_base_url = None;
    }
    AgentStatus {
        id: AgentId::Codex,
        installed,
        config_path: Some(path.to_string_lossy().into_owned()),
        live_model,
        live_base_url,
    }
}

fn with_1m_suffix(model: &str, support_1m: bool) -> String {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if support_1m && !trimmed.ends_with("[1m]") {
        format!("{trimmed}[1m]")
    } else {
        trimmed.to_owned()
    }
}

/// Projects a Claude Code provider into `~/.claude/settings.json` following cc-switch's
/// 5-role model mapping (`Sonnet` / `Opus` / `Fable` / `Haiku` / `Subagent`) and env flags.
fn apply_claude_in(home: &Path, target: &LiveTarget) -> Result<()> {
    let path = claude_settings_path(home);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut root = read_json_object(&path)?;
    let obj = root
        .as_object_mut()
        .ok_or_else(|| Error::Config(format!("{} must be a JSON object", path.display())))?;
    if !target.raw_config.trim().is_empty() {
        let custom: Value = serde_json::from_str(&target.raw_config)
            .map_err(|e| Error::Config(format!("invalid Claude settings.json: {e}")))?;
        let custom_obj = custom
            .as_object()
            .ok_or_else(|| Error::Config("Claude settings.json must be a JSON object".into()))?;
        for (k, v) in custom_obj {
            if k == "env" {
                if let Some(custom_env) = v.as_object() {
                    let env_map = obj
                        .entry("env")
                        .or_insert_with(|| Value::Object(Map::new()))
                        .as_object_mut()
                        .ok_or_else(|| {
                            Error::Config(format!("env in {} must be an object", path.display()))
                        })?;
                    for (ek, ev) in custom_env {
                        env_map.insert(ek.clone(), ev.clone());
                    }
                }
            } else {
                obj.insert(k.clone(), v.clone());
            }
        }
    }
    let env = obj
        .entry("env")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| Error::Config(format!("env in {} must be an object", path.display())))?;

    env.insert(
        "ANTHROPIC_BASE_URL".into(),
        Value::String(target.base_url.trim().trim_end_matches('/').to_owned()),
    );
    let auth_key = match target.auth_field.trim() {
        "ANTHROPIC_API_KEY" => {
            env.remove("ANTHROPIC_AUTH_TOKEN");
            "ANTHROPIC_API_KEY"
        }
        _ => {
            env.remove("ANTHROPIC_API_KEY");
            "ANTHROPIC_AUTH_TOKEN"
        }
    };
    env.insert(auth_key.into(), Value::String(target.api_key.clone()));

    set_or_remove_env(env, "ANTHROPIC_MODEL", &target.model_id);
    write_claude_slot(
        env,
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        Some("ANTHROPIC_DEFAULT_SONNET_MODEL_NAME"),
        &target.claude_slots.sonnet,
    );
    write_claude_slot(
        env,
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        Some("ANTHROPIC_DEFAULT_OPUS_MODEL_NAME"),
        &target.claude_slots.opus,
    );
    write_claude_slot(
        env,
        "ANTHROPIC_DEFAULT_FABLE_MODEL",
        Some("ANTHROPIC_DEFAULT_FABLE_MODEL_NAME"),
        &target.claude_slots.fable,
    );
    write_claude_slot(
        env,
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        Some("ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME"),
        &target.claude_slots.haiku,
    );
    write_claude_slot(
        env,
        "CLAUDE_CODE_SUBAGENT_MODEL",
        None,
        &target.claude_slots.subagent,
    );

    set_flag_env(
        env,
        "CLAUDE_CODE_AUTO_MODE_SERVER",
        "0",
        target.claude_flags.disable_auto_mode_server,
    );
    set_flag_env(
        env,
        "ENABLE_TOOL_SEARCH",
        "true",
        target.claude_flags.enable_tool_search,
    );
    set_flag_env(
        env,
        "DISABLE_AUTOUPDATER",
        "1",
        target.claude_flags.disable_autoupdater,
    );
    set_flag_env(
        env,
        "CLAUDE_CODE_DISABLE_ARTIFACT",
        "1",
        target.claude_flags.disable_artifact,
    );
    obj.remove("includeCoAuthoredBy");
    if target.claude_flags.hide_attribution {
        obj.insert(
            "attribution".into(),
            serde_json::json!({ "commit": "", "pr": "", "sessionUrl": false }),
        );
    } else {
        obj.remove("attribution");
    }

    fs::write(&path, serde_json::to_string_pretty(&root)? + "\n")?;
    Ok(())
}

fn write_claude_slot(
    env: &mut Map<String, Value>,
    model_key: &str,
    name_key: Option<&str>,
    slot: &ClaudeModelSlot,
) {
    let resolved = with_1m_suffix(&slot.model_id, slot.support_1m);
    set_or_remove_env(env, model_key, &resolved);
    if let Some(nk) = name_key {
        set_or_remove_env(env, nk, &slot.display_name);
    }
}

fn set_flag_env(env: &mut Map<String, Value>, key: &str, value: &str, enabled: bool) {
    if enabled {
        env.insert(key.into(), Value::String(value.into()));
    } else {
        env.remove(key);
    }
}

fn set_or_remove_env(env: &mut Map<String, Value>, key: &str, value: &str) {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        env.remove(key);
    } else {
        env.insert(key.into(), Value::String(trimmed.to_owned()));
    }
}

fn reset_claude_in(home: &Path) -> Result<()> {
    let path = claude_settings_path(home);
    if !path.is_file() {
        return Ok(());
    }
    let mut root = read_json_object(&path)?;
    if let Some(obj) = root.as_object_mut() {
        obj.remove("model");
        obj.remove("attribution");
        obj.remove("includeCoAuthoredBy");
        let empty_env = if let Some(env) = obj.get_mut("env").and_then(Value::as_object_mut) {
            for key in [
                "ANTHROPIC_BASE_URL",
                "ANTHROPIC_AUTH_TOKEN",
                "ANTHROPIC_API_KEY",
                "ANTHROPIC_MODEL",
                "ANTHROPIC_DEFAULT_SONNET_MODEL",
                "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
                "ANTHROPIC_DEFAULT_OPUS_MODEL",
                "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME",
                "ANTHROPIC_DEFAULT_FABLE_MODEL",
                "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
                "CLAUDE_CODE_SUBAGENT_MODEL",
                "CLAUDE_CODE_AUTO_MODE_SERVER",
                "ENABLE_TOOL_SEARCH",
                "DISABLE_AUTOUPDATER",
                "CLAUDE_CODE_DISABLE_ARTIFACT",
            ] {
                env.remove(key);
            }
            env.is_empty()
        } else {
            false
        };
        if empty_env {
            obj.remove("env");
        }
    }
    fs::write(&path, serde_json::to_string_pretty(&root)? + "\n")?;
    Ok(())
}

fn apply_codex_in(home: &Path, target: &LiveTarget) -> Result<()> {
    let config_path = codex_config_path(home);
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let base = if !target.raw_config.trim().is_empty() {
        target.raw_config.clone()
    } else {
        fs::read_to_string(&config_path).unwrap_or_default()
    };
    let updated = update_codex_toml(&base, Some(target));
    fs::write(&config_path, updated)?;
    // Preserve ~/.codex/auth.json untouched so official ChatGPT OAuth sessions remain intact.
    Ok(())
}

fn reset_codex_in(home: &Path) -> Result<()> {
    let config_path = codex_config_path(home);
    if let Ok(existing) = fs::read_to_string(&config_path) {
        let updated = update_codex_toml(&existing, None);
        fs::write(&config_path, updated)?;
    }
    Ok(())
}

fn read_json_object(path: &Path) -> Result<Value> {
    match fs::read_to_string(path) {
        Ok(raw) if !raw.trim().is_empty() => serde_json::from_str::<Value>(&raw)
            .map_err(|e| Error::Config(format!("invalid {}: {e}", path.display()))),
        _ => Ok(Value::Object(Map::new())),
    }
}

/// Projects a Codex provider as `[model_providers.custom]` (matching cc-switch) while
/// preserving all unrelated TOML keys, comments, and sections.
fn update_codex_toml(existing: &str, target: Option<&LiveTarget>) -> String {
    let custom_section = format!("[model_providers.{CODEX_PROVIDER_ID}]");
    let legacy_section = format!("[model_providers.{LEGACY_CODEX_PROVIDER_ID}]");
    let mut top_lines: Vec<String> = Vec::new();
    let mut section_lines: Vec<String> = Vec::new();
    let mut in_section = false;
    let mut skip_section = false;

    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_section = true;
            skip_section = trimmed == custom_section || trimmed == legacy_section;
            if !skip_section {
                section_lines.push(line.to_string());
            }
            continue;
        }
        if !in_section {
            if let Some((key, _)) = parse_toml_kv(trimmed) {
                if matches!(
                    key,
                    "model_provider"
                        | "model"
                        | "model_reasoning_effort"
                        | "model_context_window"
                        | "model_auto_compact_token_limit"
                        | "disable_response_storage"
                ) {
                    continue;
                }
            }
            top_lines.push(line.to_string());
        } else if !skip_section {
            section_lines.push(line.to_string());
        }
    }

    let mut out: Vec<String> = Vec::new();
    if let Some(target) = target {
        out.push(format!(
            "model_provider = {}",
            toml_quote(CODEX_PROVIDER_ID)
        ));
        if !target.model_id.trim().is_empty() {
            out.push(format!("model = {}", toml_quote(target.model_id.trim())));
        }
        if !target.reasoning_effort.trim().is_empty() {
            out.push(format!(
                "model_reasoning_effort = {}",
                toml_quote(target.reasoning_effort.trim())
            ));
        }
        if target.codex_1m {
            out.push("model_context_window = 1000000".into());
            let limit = target.codex_compact_limit.unwrap_or(900_000);
            out.push(format!("model_auto_compact_token_limit = {limit}"));
        }
        out.push("disable_response_storage = true".into());
    }
    for line in top_lines {
        if !(out.is_empty() && line.trim().is_empty()) {
            out.push(line);
        }
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    if !section_lines.is_empty() {
        if !out.is_empty() {
            out.push(String::new());
        }
        out.extend(section_lines);
    }
    if let Some(target) = target {
        while out.last().is_some_and(|l| l.trim().is_empty()) {
            out.pop();
        }
        if !out.is_empty() {
            out.push(String::new());
        }
        let wire_api = match target.wire_protocol.trim() {
            "chat" => "chat",
            _ => "responses",
        };
        let display = if target.provider_name.trim().is_empty() {
            "custom"
        } else {
            target.provider_name.trim()
        };
        out.push(custom_section);
        out.push(format!("name = {}", toml_quote(display)));
        out.push(format!(
            "base_url = {}",
            toml_quote(target.base_url.trim().trim_end_matches('/'))
        ));
        out.push(format!("wire_api = {}", toml_quote(wire_api)));
        out.push("requires_openai_auth = false".into());
        if !target.api_key.trim().is_empty() {
            out.push(format!(
                "experimental_bearer_token = {}",
                toml_quote(target.api_key.trim())
            ));
        }
    }
    if out.is_empty() {
        String::new()
    } else {
        out.join("\n") + "\n"
    }
}

fn toml_quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}

fn parse_toml_kv(line: &str) -> Option<(&str, String)> {
    let (key, rest) = line.split_once('=')?;
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    let val = rest.trim();
    if val.starts_with('"') && val.ends_with('"') && val.len() >= 2 {
        let parsed = serde_json::from_str::<String>(val)
            .unwrap_or_else(|_| val[1..val.len() - 1].to_string());
        Some((key, parsed))
    } else {
        Some((key, val.to_string()))
    }
}

fn command_exists(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    #[cfg(windows)]
    let candidates = [
        format!("{name}.exe"),
        format!("{name}.cmd"),
        format!("{name}.ps1"),
        name.to_string(),
    ];
    #[cfg(not(windows))]
    let candidates = [name.to_string()];

    std::env::split_paths(&path).any(|dir| candidates.iter().any(|cand| dir.join(cand).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_writes_5_role_mapping_1m_and_flags_then_resets_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = claude_settings_path(dir.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"env":{"FOO":"bar"}}"#).unwrap();

        apply_claude_in(
            dir.path(),
            &LiveTarget {
                provider_name: "QueryOne API".into(),
                base_url: "https://queryone.casa".into(),
                api_key: "sk-test".into(),
                auth_field: "ANTHROPIC_AUTH_TOKEN".into(),
                model_id: String::new(),
                claude_slots: ClaudeSlots {
                    sonnet: ClaudeModelSlot {
                        display_name: "DeepSeek V4 Pro".into(),
                        model_id: "deepseek-v4-pro".into(),
                        support_1m: true,
                    },
                    opus: ClaudeModelSlot {
                        display_name: "Claude Opus".into(),
                        model_id: "claude-opus-4-6".into(),
                        support_1m: false,
                    },
                    fable: ClaudeModelSlot {
                        display_name: "Fable".into(),
                        model_id: "claude-fable".into(),
                        support_1m: false,
                    },
                    haiku: ClaudeModelSlot {
                        display_name: "Haiku".into(),
                        model_id: "claude-haiku-4-5".into(),
                        support_1m: false,
                    },
                    subagent: ClaudeModelSlot {
                        display_name: String::new(),
                        model_id: "claude-haiku-4-5".into(),
                        support_1m: false,
                    },
                },
                claude_flags: ClaudeFlags {
                    hide_attribution: true,
                    enable_tool_search: true,
                    disable_autoupdater: false,
                    disable_artifact: true,
                    disable_auto_mode_server: true,
                },
                reasoning_effort: String::new(),
                codex_1m: false,
                codex_compact_limit: None,
                wire_protocol: "anthropic".into(),
                raw_config: r#"{"alwaysThinkingEnabled":true,"env":{"CUSTOM_FLAG":"yes"}}"#.into(),
            },
        )
        .unwrap();

        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["alwaysThinkingEnabled"], true);
        assert_eq!(saved["env"]["CUSTOM_FLAG"], "yes");
        assert_eq!(
            saved["env"]["ANTHROPIC_DEFAULT_SONNET_MODEL"],
            "deepseek-v4-pro[1m]"
        );
        assert_eq!(
            saved["env"]["ANTHROPIC_DEFAULT_SONNET_MODEL_NAME"],
            "DeepSeek V4 Pro"
        );
        assert_eq!(
            saved["env"]["ANTHROPIC_DEFAULT_FABLE_MODEL"],
            "claude-fable"
        );
        assert_eq!(
            saved["env"]["CLAUDE_CODE_SUBAGENT_MODEL"],
            "claude-haiku-4-5"
        );
        assert_eq!(saved["env"]["CLAUDE_CODE_AUTO_MODE_SERVER"], "0");
        assert_eq!(saved["env"]["CLAUDE_CODE_DISABLE_ARTIFACT"], "1");
        assert_eq!(
            saved["attribution"],
            serde_json::json!({ "commit": "", "pr": "", "sessionUrl": false })
        );
        assert_eq!(saved["env"]["FOO"], "bar");

        reset_claude_in(dir.path()).unwrap();
        let after: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(after["env"].get("ANTHROPIC_DEFAULT_SONNET_MODEL").is_none());
        assert_eq!(after["env"]["FOO"], "bar");
    }

    #[test]
    fn codex_writes_custom_provider_with_1m_context_and_resets_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = codex_config_path(dir.path());
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        fs::write(&config_path, "[tui]\nscreen_reader_detection_done = true\n").unwrap();

        apply_codex_in(
            dir.path(),
            &LiveTarget {
                provider_name: "QueryOne API".into(),
                base_url: "https://queryone.casa/v1".into(),
                api_key: "sk-test".into(),
                auth_field: String::new(),
                model_id: "gpt-5.6-sol".into(),
                claude_slots: ClaudeSlots::default(),
                claude_flags: ClaudeFlags::default(),
                reasoning_effort: "high".into(),
                codex_1m: true,
                codex_compact_limit: Some(900_000),
                wire_protocol: "responses".into(),
                raw_config: String::new(),
            },
        )
        .unwrap();

        let content = fs::read_to_string(&config_path).unwrap();
        assert!(content.contains("model_provider = \"custom\""));
        assert!(content.contains("model = \"gpt-5.6-sol\""));
        assert!(content.contains("model_reasoning_effort = \"high\""));
        assert!(content.contains("model_context_window = 1000000"));
        assert!(content.contains("model_auto_compact_token_limit = 900000"));
        assert!(content.contains("[model_providers.custom]"));
        assert!(content.contains("requires_openai_auth = false"));
        assert!(content.contains("experimental_bearer_token = \"sk-test\""));

        reset_codex_in(dir.path()).unwrap();
        let after = fs::read_to_string(&config_path).unwrap();
        assert!(after.contains("[tui]"));
        assert!(!after.contains("[model_providers.custom]"));
        assert!(!after.contains("model_context_window"));
    }

    #[test]
    fn codex_preserves_official_oauth_auth_json_when_applying_custom_provider() {
        let dir = tempfile::tempdir().unwrap();
        let auth_path = codex_auth_path(dir.path());
        fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
        let original_auth =
            r#"{"auth_mode":"chatgpt","tokens":{"access_token":"oauth-tok","account_id":"acc-1"}}"#;
        fs::write(&auth_path, original_auth).unwrap();

        apply_codex_in(
            dir.path(),
            &LiveTarget {
                provider_name: "QueryOne API".into(),
                base_url: "https://queryone.casa/v1".into(),
                api_key: "sk-custom-key".into(),
                auth_field: String::new(),
                model_id: "gpt-6.2-sol".into(),
                claude_slots: ClaudeSlots::default(),
                claude_flags: ClaudeFlags::default(),
                reasoning_effort: String::new(),
                codex_1m: false,
                codex_compact_limit: None,
                wire_protocol: "responses".into(),
                raw_config: String::new(),
            },
        )
        .unwrap();

        assert_eq!(fs::read_to_string(&auth_path).unwrap(), original_auth);
        let config = fs::read_to_string(codex_config_path(dir.path())).unwrap();
        assert!(!config.contains("requires_openai_auth = true"));
        assert!(config.contains("requires_openai_auth = false"));
        assert!(config.contains("experimental_bearer_token = \"sk-custom-key\""));
    }

    #[test]
    fn antigravity_oauth_config_saves_user_settings_without_gateway() {
        let dir = tempfile::tempdir().unwrap();
        let snap = save_antigravity_config_in(
            dir.path(),
            r#"{"userSettings":{"themeMode":"THEME_MODE_LIGHT"},"gateway":{"enabled":true}}"#,
            "Gemini 3.8 Flash (High)",
        )
        .unwrap();
        assert_eq!(snap.default_model, "Gemini 3.8 Flash (High)");
        let saved: Value = serde_json::from_str(&snap.config_json).unwrap();
        assert!(saved.get("gateway").is_none());
        assert_eq!(saved["userSettings"]["themeMode"], "THEME_MODE_LIGHT");
    }

    #[test]
    fn plugin_provider_requires_model_configuration_and_resolves_role_fallbacks() {
        let mut provider = AgentProvider {
            id: AgentProvider::plugin_provider_id("dev.cursorbyok.plugins.zcode"),
            name: "ZCode".into(),
            is_official: false,
            plugin_id: "dev.cursorbyok.plugins.zcode".into(),
            base_url: String::new(),
            api_key: String::new(),
            auth_field: "ANTHROPIC_AUTH_TOKEN".into(),
            model_id: String::new(),
            claude_slots: ClaudeSlots::default(),
            claude_flags: ClaudeFlags::default(),
            reasoning_effort: String::new(),
            codex_1m: false,
            codex_compact_limit: None,
            wire_protocol: "anthropic".into(),
            notes: String::new(),
            raw_config: String::new(),
        };
        assert!(!provider.is_configured_for(AgentId::ClaudeCode));
        assert!(!provider.is_configured_for(AgentId::Codex));

        provider.claude_slots.sonnet.model_id =
            "plugin:dev.cursorbyok.plugins.zcode/zcode/glm-5.3[1m]".into();
        provider.claude_slots.opus.model_id =
            "plugin:dev.cursorbyok.plugins.zcode/zcode/glm-5.3".into();
        assert!(provider.is_configured_for(AgentId::ClaudeCode));
        assert!(!provider.is_configured_for(AgentId::Codex));

        // Background Claude Code haiku call falls back to configured sonnet slot (stripped of [1m]) when haiku/subagent unset.
        assert_eq!(
            provider
                .fallback_plugin_model(AgentId::ClaudeCode, "claude-haiku-4-5-20251001")
                .as_deref(),
            Some("plugin:dev.cursorbyok.plugins.zcode/zcode/glm-5.3")
        );

        provider.claude_slots.haiku.model_id =
            "plugin:dev.cursorbyok.plugins.zcode/zcode/glm-5.3-flash[1m]".into();
        assert_eq!(
            provider
                .fallback_plugin_model(AgentId::ClaudeCode, "claude-haiku-4-5-20251001")
                .as_deref(),
            Some("plugin:dev.cursorbyok.plugins.zcode/zcode/glm-5.3-flash")
        );
    }

    #[test]
    fn codex_reset_clears_plugin_model_reasoning_effort_and_response_storage_flag() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = codex_config_path(dir.path());
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();

        apply_codex_in(
            dir.path(),
            &LiveTarget {
                provider_name: "Codex".into(),
                base_url: "http://127.0.0.1:60042/byok/v1".into(),
                api_key: "q1-secret".into(),
                auth_field: String::new(),
                model_id: "plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-6.3-astra".into(),
                claude_slots: ClaudeSlots::default(),
                claude_flags: ClaudeFlags::default(),
                reasoning_effort: "high".into(),
                codex_1m: false,
                codex_compact_limit: None,
                wire_protocol: "responses".into(),
                raw_config: concat!(
                    "model_provider = \"custom\"\n",
                    "model = \"plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-6.3-astra\"\n",
                    "disable_response_storage = true\n\n",
                    "[tui]\nscreen_reader_detection_done = true\n\n",
                    "[windows]\nsandbox = \"elevated\"\n"
                )
                .into(),
            },
        )
        .unwrap();

        reset_codex_in(dir.path()).unwrap();
        let after = fs::read_to_string(&config_path).unwrap();
        assert!(
            !after.contains("model ="),
            "switching back to OpenAI Official must remove injected plugin/BYOK model, got:\n{after}"
        );
        assert!(
            !after.contains("model_reasoning_effort"),
            "switching back to OpenAI Official must remove injected model_reasoning_effort, got:\n{after}"
        );
        assert!(
            !after.contains("disable_response_storage"),
            "switching back to OpenAI Official must remove injected disable_response_storage, got:\n{after}"
        );
        assert!(!after.contains("model_provider"));
        assert!(!after.contains("[model_providers.custom]"));
        assert!(after.contains("[tui]"));
        assert!(after.contains("[windows]"));
    }

    #[test]
    fn claude_reset_clears_all_injected_flags_attribution_and_empty_env() {
        let dir = tempfile::tempdir().unwrap();
        let path = claude_settings_path(dir.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"theme":"auto","model":"fable"}"#).unwrap();

        apply_claude_in(
            dir.path(),
            &LiveTarget {
                provider_name: "Codex".into(),
                base_url: "http://127.0.0.1:60042/byok".into(),
                api_key: "q1-secret".into(),
                auth_field: "ANTHROPIC_AUTH_TOKEN".into(),
                model_id: String::new(),
                claude_slots: ClaudeSlots {
                    sonnet: ClaudeModelSlot {
                        display_name: "GPT-6.2-Sol".into(),
                        model_id: "plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-6.2-sol"
                            .into(),
                        support_1m: false,
                    },
                    ..ClaudeSlots::default()
                },
                claude_flags: ClaudeFlags {
                    hide_attribution: true,
                    enable_tool_search: true,
                    disable_autoupdater: true,
                    disable_artifact: true,
                    disable_auto_mode_server: true,
                },
                reasoning_effort: String::new(),
                codex_1m: false,
                codex_compact_limit: None,
                wire_protocol: "anthropic".into(),
                raw_config: String::new(),
            },
        )
        .unwrap();

        reset_claude_in(dir.path()).unwrap();
        let after: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(after["theme"], "auto");
        assert!(after.get("model").is_none());
        assert!(
            after.get("attribution").is_none(),
            "switching back to Anthropic Official must clear injected attribution, got: {after}"
        );
        assert!(
            after.get("env").is_none(),
            "switching back to Anthropic Official must clear all injected flag env vars and remove empty env object, got: {after}"
        );
    }
}
