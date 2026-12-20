//! Persists application settings.
use serde::{Deserialize, Deserializer, Serialize};

use crate::Result;

use super::{now_ms, Store};

const PORT_SETTINGS_KEY: &str = "network_ports";
const PROXY_SETTINGS_KEY: &str = "outbound_proxy";
const TAB_SETTINGS_KEY: &str = "cursor_tab";
const DESKTOP_SETTINGS_KEY: &str = "desktop_lifecycle";
const COMMIT_SETTINGS_KEY: &str = "commit_settings";
const CURSOR_TAKEOVER_ENABLED_KEY: &str = "cursor_takeover_enabled";
const EXTERNAL_API_SETTINGS_KEY: &str = "external_api";
const HOST_REQUEST_KEY: &str = "remote_host_request";
const WEB_TUNNEL_SETTINGS_KEY: &str = "remote_web_tunnel";
const REMOTE_ENABLED_KEY: &str = "remote_enabled";
const REMOTE_IDENTITY_KEY: &str = "remote_identity";
const REMOTE_DEVICES_KEY: &str = "remote_devices";
const SEMANTIC_SEARCH_ENABLED_KEY: &str = "semantic_search_enabled";
const CACHE_WARMUP_ENABLED_KEY: &str = "cache_warmup_enabled";
const MINIMAL_MODE_KEY: &str = "minimal_mode";
const RETENTION_SETTINGS_KEY: &str = "retention";
const LOCAL_RUN_SETTINGS_KEY: &str = "local_run";
const ZED_HARNESS_SETTINGS_KEY: &str = "zed_harness";
const AGENT_WINDOW_SETTINGS_KEY: &str = "cursor_agent_window";

pub const DEFAULT_SSH_REMOTE_PROXY_PORT: u16 = 18080;

/// Embedded default system prompts for commit message generation.
pub const DEFAULT_COMMIT_PROMPT_ZH_CN: &str = include_str!("../../prompt/cursor/commit/zh-CN.md");
pub const DEFAULT_COMMIT_PROMPT_EN_US: &str = include_str!("../../prompt/cursor/commit/en-US.md");

pub const PUBLIC_TAB_SERVICE_URL: &str = "https://tab.leokun.cn";

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct PortSettings {
    pub proxy_port: u16,
    pub service_port: u16,
    #[serde(default)]
    pub inference_port: u16,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct ExternalApiSettings {
    pub enabled: bool,
    pub api_key: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct ZedHarnessSettings {
    pub enabled: bool,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub effort: String,
    #[serde(default)]
    pub saved_zed_default_model: Option<serde_json::Value>,
}

/// Default self-hosted web tunnel relay for browser remote control.
pub const PUBLIC_WEB_TUNNEL_URL: &str = "https://remote.queryone.casa";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HostRequestStatus {
    Pending,
    Approved,
    Linked,
    Denied,
    Cancelled,
    Expired,
    Failed,
}

/// The local receipt carries only a masked address. Host proofs and link
/// challenges are single-use and never become part of a durable receipt.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct RemoteHostRequest {
    pub request_id: String,
    pub code: String,
    pub server_url: String,
    pub email: String,
    pub status: HostRequestStatus,
    pub expires_at_ms: i64,
}

/// Credentials binding this computer to a web tunnel relay server.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct WebTunnelSettings {
    pub server_url: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub machine_id: String,
}

impl Default for WebTunnelSettings {
    fn default() -> Self {
        Self {
            server_url: PUBLIC_WEB_TUNNEL_URL.into(),
            token: String::new(),
            email: String::new(),
            machine_id: String::new(),
        }
    }
}

impl WebTunnelSettings {
    pub fn trimmed(self) -> Self {
        Self {
            server_url: self.server_url.trim().trim_end_matches('/').to_owned(),
            token: self.token.trim().to_owned(),
            email: self.email.trim().to_owned(),
            machine_id: self.machine_id.trim().to_owned(),
        }
    }

    pub fn is_bound(&self) -> bool {
        !self.server_url.is_empty() && !self.token.is_empty()
    }
}

/// What makes this computer the one its remote browsers paired with.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct RemoteIdentity {
    pub key: [u8; 32],
    pub port: u16,
}

/// A phone that paired; its token itself is kept only there.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct RemoteDevice {
    pub id: String,
    pub name: String,
    pub paired_at_ms: i64,
    pub token_hash: [u8; 32],
    /// The install id the phone reports at pairing, by which a re-pairing
    /// finds this entry instead of adding the same phone again; absent in
    /// what was kept before there was one.
    #[serde(default)]
    pub device_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    #[default]
    Default,
    Custom,
}

impl ProxyMode {
    pub fn is_custom(self) -> bool {
        self == Self::Custom
    }
}

/// How long model call records are kept. Requests, responses and trace
/// artifacts go with their call; conversations are never touched.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RetentionPolicy {
    #[default]
    #[serde(rename = "90_days")]
    Days90,
    #[serde(rename = "180_days")]
    Days180,
    /// Keep forever; `custom_days` is ignored.
    Unlimited,
    #[serde(rename = "custom")]
    Custom,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct RetentionSettings {
    #[serde(default)]
    pub policy: RetentionPolicy,
    /// Days kept under `Custom`; always present so switching back restores it.
    #[serde(default = "default_custom_days")]
    pub custom_days: u32,
}

pub const MIN_CUSTOM_DAYS: u32 = 1;
pub const MAX_CUSTOM_DAYS: u32 = 3650;

fn default_custom_days() -> u32 {
    90
}

impl Default for RetentionSettings {
    fn default() -> Self {
        Self {
            policy: RetentionPolicy::default(),
            custom_days: default_custom_days(),
        }
    }
}

impl RetentionSettings {
    /// Validates and normalizes a user input.
    pub fn checked(mut self) -> crate::Result<Self> {
        if self.policy == RetentionPolicy::Custom
            && !(MIN_CUSTOM_DAYS..=MAX_CUSTOM_DAYS).contains(&self.custom_days)
        {
            return Err(crate::Error::Config(format!(
                "custom retention must be {MIN_CUSTOM_DAYS}-{MAX_CUSTOM_DAYS} days"
            )));
        }
        self.custom_days = self.custom_days.clamp(MIN_CUSTOM_DAYS, MAX_CUSTOM_DAYS);
        Ok(self)
    }

    /// The cutoff before which call records are deleted, or None to keep all.
    pub fn cutoff_ms(self, now: i64) -> Option<i64> {
        let days = match self.policy {
            RetentionPolicy::Days90 => 90,
            RetentionPolicy::Days180 => 180,
            RetentionPolicy::Unlimited => return None,
            RetentionPolicy::Custom => i64::from(self.custom_days),
        };
        Some(now - days * 24 * 60 * 60 * 1000)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentWindowMode {
    /// Keep Cursor's Molten Agents Window UI; SSH hosts use RemoteForward + remote env/CA.
    #[default]
    Molten,
    /// Pin Cursor's Agents Window back to Glass so Remote-SSH uses cursor-agent-host
    /// and obeys `cursorAgentHost.remoteInferenceRoute: "always"` automatically.
    Glass,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct AgentWindowSettings {
    #[serde(default)]
    pub mode: AgentWindowMode,
    #[serde(default = "default_ssh_remote_proxy_port")]
    pub ssh_remote_proxy_port: u16,
    #[serde(default)]
    pub configured_ssh_hosts: Vec<String>,
}

fn default_ssh_remote_proxy_port() -> u16 {
    DEFAULT_SSH_REMOTE_PROXY_PORT
}

impl Default for AgentWindowSettings {
    fn default() -> Self {
        Self {
            mode: AgentWindowMode::default(),
            ssh_remote_proxy_port: default_ssh_remote_proxy_port(),
            configured_ssh_hosts: Vec::new(),
        }
    }
}

impl AgentWindowSettings {
    pub fn checked(mut self) -> Result<Self> {
        if self.ssh_remote_proxy_port < 1024 {
            return Err(crate::Error::Config(
                "SSH remote proxy port must be between 1024 and 65535".into(),
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut hosts = Vec::new();
        for host in self.configured_ssh_hosts {
            let trimmed = host.trim();
            if trimmed.is_empty() {
                continue;
            }
            if seen.insert(trimmed.to_ascii_lowercase()) {
                hosts.push(trimmed.to_owned());
            }
        }
        hosts.sort();
        self.configured_ssh_hosts = hosts;
        Ok(self)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct LocalRunSettings {
    /// SSH host aliases whose conversations may invoke `local_run` directly
    /// without per-conversation approval.
    #[serde(default)]
    pub auto_allow_ssh_hosts: Vec<String>,
}

impl LocalRunSettings {
    pub fn normalized(self) -> Self {
        let mut seen = std::collections::BTreeSet::new();
        let mut hosts = Vec::new();
        for host in self.auto_allow_ssh_hosts {
            let trimmed = host.trim();
            if trimmed.is_empty() {
                continue;
            }
            if seen.insert(trimmed.to_ascii_lowercase()) {
                hosts.push(trimmed.to_owned());
            }
        }
        hosts.sort();
        Self {
            auto_allow_ssh_hosts: hosts,
        }
    }

    pub fn allows_ssh_host(&self, host: &str) -> bool {
        let host = host.trim();
        !host.is_empty()
            && self
                .auto_allow_ssh_hosts
                .iter()
                .any(|entry| entry.eq_ignore_ascii_case(host))
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TabMode {
    #[default]
    Public,
    Direct,
    Custom,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct TabSettings {
    pub mode: TabMode,
    pub address: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct DesktopSettings {
    #[serde(default)]
    pub silent_start: bool,
    #[serde(default = "default_true")]
    pub show_dock_icon: bool,
    /// The interface language the desktop app last reported, e.g. zh-CN;
    /// empty until the app reports one.
    #[serde(default)]
    pub language: String,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            silent_start: false,
            show_dock_icon: true,
            language: String::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

impl TabSettings {
    pub fn service_url(&self) -> Option<&str> {
        match self.mode {
            TabMode::Public => Some(PUBLIC_TAB_SERVICE_URL),
            TabMode::Direct => None,
            TabMode::Custom => Some(&self.address),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum CommitPromptLocale {
    #[default]
    #[serde(rename = "zh-CN")]
    ZhCn,
    #[serde(rename = "en-US")]
    EnUs,
}

impl CommitPromptLocale {
    pub fn from_interface_language(value: &str) -> Self {
        if value.eq_ignore_ascii_case("zh-CN") {
            Self::ZhCn
        } else {
            Self::EnUs
        }
    }

    pub fn default_prompt(self) -> &'static str {
        match self {
            Self::ZhCn => DEFAULT_COMMIT_PROMPT_ZH_CN.trim(),
            Self::EnUs => DEFAULT_COMMIT_PROMPT_EN_US.trim(),
        }
    }
}

impl<'de> Deserialize<'de> for CommitPromptLocale {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_interface_language(&value))
    }
}

/// User preferences for Git commit message generation.
///
/// Empty `model_id` means 直连: forward the original Cursor RPC unchanged.
/// A non-empty value is the stable identifier of a configured built-in or
/// plugin model, and the request is generated locally through that model.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct CommitSettings {
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub prompt_locale: CommitPromptLocale,
}

impl CommitSettings {
    pub fn is_direct(&self) -> bool {
        self.model_id.trim().is_empty()
    }

    pub fn effective_prompt(&self) -> &str {
        let trimmed = self.prompt.trim();
        if trimmed.is_empty() {
            self.prompt_locale.default_prompt()
        } else {
            trimmed
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct ProxySettingsInput {
    pub mode: ProxyMode,
    pub address: String,
    pub auth_enabled: bool,
    pub username: String,
    pub password: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ProxySettings {
    pub mode: ProxyMode,
    pub address: String,
    pub auth_enabled: bool,
    pub username: String,
    pub has_password: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct ProxySettingsSecret {
    pub mode: ProxyMode,
    pub address: String,
    pub auth_enabled: bool,
    pub username: String,
    pub password: String,
}

/// Reads the persisted outbound proxy row, falling back to "no proxy" when it
/// no longer parses.
///
/// `mode` is a closed enum whose stored wire value has already changed once, so
/// a row written by an older build can be unreadable by this one. Propagating
/// that error would be unrecoverable rather than merely noisy: every outbound
/// client is built from this value, and `set_proxy_settings` reads the row
/// before it writes, so the settings page could neither load nor replace the
/// row that broke it.
fn read_proxy_settings(value: &str) -> ProxySettingsSecret {
    serde_json::from_str(value).unwrap_or_else(|error| {
        tracing::warn!(%error, "ignoring unreadable outbound proxy settings");
        ProxySettingsSecret::default()
    })
}

impl Store {
    pub async fn external_api_settings(&self) -> Result<ExternalApiSettings> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(EXTERNAL_API_SETTINGS_KEY)
        .fetch_optional(&self.pool)
        .await?;
        value
            .map(|value| serde_json::from_str(&value).map_err(Into::into))
            .unwrap_or_else(|| Ok(ExternalApiSettings::default()))
    }

    pub async fn set_external_api_settings(
        &self,
        mut settings: ExternalApiSettings,
    ) -> Result<ExternalApiSettings> {
        settings.api_key = settings.api_key.trim().to_owned();
        if settings.enabled && settings.api_key.is_empty() {
            return Err(crate::Error::Config(
                "external API key is required when enabled".into(),
            ));
        }
        let value_json = serde_json::to_string(&settings)?;
        let _write = self.writes.lock().await;
        sqlx::query("INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms")
            .bind(EXTERNAL_API_SETTINGS_KEY)
            .bind(value_json)
            .bind(now_ms())
            .execute(&self.pool)
            .await?;
        Ok(settings)
    }

    pub async fn web_tunnel_settings(&self) -> Result<WebTunnelSettings> {
        Ok(self
            .setting(WEB_TUNNEL_SETTINGS_KEY)
            .await?
            .unwrap_or_default())
    }

    pub(crate) async fn host_request(&self) -> Result<Option<RemoteHostRequest>> {
        self.setting(HOST_REQUEST_KEY).await
    }

    pub(crate) async fn set_host_request(&self, request: &RemoteHostRequest) -> Result<()> {
        self.set_setting(HOST_REQUEST_KEY, request).await
    }

    /// Device credentials belong to one account on one relay. Token rotation preserves them.
    pub(crate) async fn bind_web_tunnel(
        &self,
        settings: &WebTunnelSettings,
        approved: Option<&RemoteHostRequest>,
    ) -> Result<bool> {
        let _write = self.writes.lock().await;
        let mut transaction = self.pool.begin().await?;
        let previous = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(WEB_TUNNEL_SETTINGS_KEY)
        .fetch_optional(&mut *transaction)
        .await?
        .map(|value| serde_json::from_str::<WebTunnelSettings>(&value))
        .transpose()?;
        let keep_devices = previous.is_some_and(|old| {
            old.is_bound()
                && settings.is_bound()
                && old.server_url == settings.server_url
                && old.email.eq_ignore_ascii_case(&settings.email)
                && old.machine_id == settings.machine_id
        });
        sqlx::query("INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms")
            .bind(WEB_TUNNEL_SETTINGS_KEY)
            .bind(serde_json::to_string(settings)?)
            .bind(now_ms())
            .execute(&mut *transaction)
            .await?;
        if !keep_devices {
            sqlx::query("DELETE FROM service_settings WHERE setting_key = ?")
                .bind(REMOTE_DEVICES_KEY)
                .execute(&mut *transaction)
                .await?;
        }
        if let Some(request) = approved {
            // Consuming a still-current approval and installing the bearer are indivisible.
            // A cancelled or superseded request cannot be replayed after a restart.
            let now = now_ms();
            if request.status != HostRequestStatus::Approved
                || request.server_url != settings.server_url
                || request.expires_at_ms <= now
                || !settings.is_bound()
            {
                return Err(crate::Error::Config(
                    "web tunnel host approval is expired or does not match this binding".into(),
                ));
            }
            let linked = RemoteHostRequest {
                status: HostRequestStatus::Linked,
                ..request.clone()
            };
            let changed=sqlx::query("UPDATE service_settings SET value_json = ?, updated_at_ms = ? WHERE setting_key = ? AND value_json = ?")
                .bind(serde_json::to_string(&linked)?)
                .bind(now)
                .bind(HOST_REQUEST_KEY)
                .bind(serde_json::to_string(request)?)
                .execute(&mut *transaction).await?;
            if changed.rows_affected() != 1 {
                return Err(crate::Error::Config(
                    "web tunnel host approval was already used or replaced".into(),
                ));
            }
        } else {
            sqlx::query("DELETE FROM service_settings WHERE setting_key = ?")
                .bind(HOST_REQUEST_KEY)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(!keep_devices)
    }

    pub async fn agent_config(
        &self,
        id: crate::local_app::agents::AgentId,
    ) -> Result<crate::local_app::agents::StoredAgentConfig> {
        let key = format!("agent_config_{}", id.as_str());
        Ok(self
            .setting(&key)
            .await?
            .unwrap_or_else(|| crate::local_app::agents::StoredAgentConfig::default_for(id)))
    }

    pub async fn set_agent_config(
        &self,
        id: crate::local_app::agents::AgentId,
        config: &crate::local_app::agents::StoredAgentConfig,
    ) -> Result<()> {
        let key = format!("agent_config_{}", id.as_str());
        self.set_setting(&key, config).await
    }

    /// Whether phones were let in when the app last ran.
    pub(crate) async fn remote_enabled(&self) -> Result<bool> {
        Ok(self.setting(REMOTE_ENABLED_KEY).await?.unwrap_or(false))
    }

    pub(crate) async fn set_remote_enabled(&self, enabled: bool) -> Result<()> {
        self.set_setting(REMOTE_ENABLED_KEY, &enabled).await
    }

    pub(crate) async fn remote_identity(&self) -> Result<Option<RemoteIdentity>> {
        self.setting(REMOTE_IDENTITY_KEY).await
    }

    pub(crate) async fn set_remote_identity(&self, identity: &RemoteIdentity) -> Result<()> {
        self.set_setting(REMOTE_IDENTITY_KEY, identity).await
    }

    pub(crate) async fn remote_devices(&self) -> Result<Vec<RemoteDevice>> {
        Ok(self.setting(REMOTE_DEVICES_KEY).await?.unwrap_or_default())
    }

    pub(crate) async fn set_remote_devices(&self, devices: &[RemoteDevice]) -> Result<()> {
        self.set_setting(REMOTE_DEVICES_KEY, devices).await
    }

    async fn setting<T: serde::de::DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(key)
        .fetch_optional(&self.pool)
        .await?;
        Ok(value
            .map(|value| serde_json::from_str(&value))
            .transpose()?)
    }

    async fn set_setting<T: Serialize + ?Sized>(&self, key: &str, value: &T) -> Result<()> {
        let value_json = serde_json::to_string(value)?;
        let _write = self.writes.lock().await;
        sqlx::query("INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms")
            .bind(key)
            .bind(value_json)
            .bind(now_ms())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// SemanticSearch is on unless the user turned it off; a missing row is the default.
    pub async fn semantic_search_enabled(&self) -> Result<bool> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(SEMANTIC_SEARCH_ENABLED_KEY)
        .fetch_optional(&self.pool)
        .await?;
        value
            .map(|value| serde_json::from_str(&value).map_err(Into::into))
            .unwrap_or(Ok(true))
    }

    pub async fn set_semantic_search_enabled(&self, enabled: bool) -> Result<()> {
        self.set_setting(SEMANTIC_SEARCH_ENABLED_KEY, &enabled)
            .await
    }

    pub(crate) async fn cursor_takeover_enabled(&self) -> Result<bool> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(CURSOR_TAKEOVER_ENABLED_KEY)
        .fetch_optional(&self.pool)
        .await?;
        value
            .map(|value| serde_json::from_str(&value).map_err(Into::into))
            .unwrap_or(Ok(false))
    }

    pub(crate) async fn set_cursor_takeover_enabled(&self, enabled: bool) -> Result<()> {
        let value_json = serde_json::to_string(&enabled)?;
        let _write = self.writes.lock().await;
        sqlx::query(
            "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms",
        )
        .bind(CURSOR_TAKEOVER_ENABLED_KEY)
        .bind(value_json)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn zed_harness_settings(&self) -> Result<ZedHarnessSettings> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(ZED_HARNESS_SETTINGS_KEY)
        .fetch_optional(&self.pool)
        .await?;
        Ok(value
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default())
    }

    pub async fn set_zed_harness_settings(
        &self,
        settings: &ZedHarnessSettings,
    ) -> Result<ZedHarnessSettings> {
        self.set_setting(ZED_HARNESS_SETTINGS_KEY, settings).await?;
        Ok(settings.clone())
    }

    pub(crate) async fn proxy_settings_secret(&self) -> Result<ProxySettingsSecret> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(PROXY_SETTINGS_KEY)
        .fetch_optional(&self.pool)
        .await?;
        Ok(value
            .as_deref()
            .map_or_else(ProxySettingsSecret::default, read_proxy_settings))
    }

    pub async fn proxy_settings(&self) -> Result<ProxySettings> {
        let settings = self.proxy_settings_secret().await?;
        Ok(ProxySettings {
            mode: settings.mode,
            address: settings.address,
            auth_enabled: settings.auth_enabled,
            username: settings.username,
            has_password: !settings.password.is_empty(),
        })
    }

    pub async fn set_proxy_settings(&self, input: ProxySettingsInput) -> Result<ProxySettings> {
        let existing = self.proxy_settings_secret().await?;
        let address = input.address.trim().to_owned();
        if input.mode.is_custom() {
            let parsed = url::Url::parse(&address)
                .map_err(|error| crate::Error::Config(format!("invalid proxy address: {error}")))?;
            if !matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h") {
                return Err(crate::Error::Config(
                    "proxy address must use http, https, socks5, or socks5h".into(),
                ));
            }
            reqwest::Proxy::all(&address)?;
        }
        let password = if input.auth_enabled {
            input
                .password
                .filter(|password| !password.is_empty())
                .unwrap_or(existing.password)
        } else {
            String::new()
        };
        let settings = ProxySettingsSecret {
            mode: input.mode,
            address,
            auth_enabled: input.auth_enabled,
            username: input.username.trim().to_owned(),
            password,
        };
        let value_json = serde_json::to_string(&settings)?;
        let _write = self.writes.lock().await;
        sqlx::query("INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms")
            .bind(PROXY_SETTINGS_KEY)
            .bind(value_json)
            .bind(now_ms())
            .execute(&self.pool)
            .await?;
        self.proxy_settings().await
    }

    pub async fn tab_settings(&self) -> Result<TabSettings> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(TAB_SETTINGS_KEY)
        .fetch_optional(&self.pool)
        .await?;
        value
            .map(|value| serde_json::from_str(&value).map_err(Into::into))
            .unwrap_or_else(|| Ok(TabSettings::default()))
    }

    pub async fn set_tab_settings(&self, mut settings: TabSettings) -> Result<TabSettings> {
        settings.address = settings.address.trim().trim_end_matches('/').to_owned();
        if settings.mode == TabMode::Custom {
            let parsed = url::Url::parse(&settings.address).map_err(|error| {
                crate::Error::Config(format!("invalid TAB service address: {error}"))
            })?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(crate::Error::Config(
                    "TAB service address must use http or https".into(),
                ));
            }
            if parsed.host_str().is_none()
                || parsed.query().is_some()
                || parsed.fragment().is_some()
            {
                return Err(crate::Error::Config(
                    "TAB service address must be a base URL without a query or fragment".into(),
                ));
            }
        }
        let value_json = serde_json::to_string(&settings)?;
        let _write = self.writes.lock().await;
        sqlx::query("INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms")
            .bind(TAB_SETTINGS_KEY)
            .bind(value_json)
            .bind(now_ms())
            .execute(&self.pool)
            .await?;
        Ok(settings)
    }

    pub async fn port_settings(&self) -> Result<PortSettings> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(PORT_SETTINGS_KEY)
        .fetch_optional(&self.pool)
        .await?;
        value
            .map(|value| serde_json::from_str(&value).map_err(Into::into))
            .unwrap_or_else(|| Ok(PortSettings::default()))
    }

    pub async fn set_port_settings(&self, settings: PortSettings) -> Result<()> {
        let value_json = serde_json::to_string(&settings)?;
        let _write = self.writes.lock().await;
        sqlx::query(
            "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms",
        )
        .bind(PORT_SETTINGS_KEY)
        .bind(value_json)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_proxy_port(&self, port: u16) -> Result<()> {
        let mut settings = self.port_settings().await?;
        settings.proxy_port = port;
        self.set_port_settings(settings).await
    }

    pub async fn retention_settings(&self) -> Result<RetentionSettings> {
        Ok(self
            .setting::<RetentionSettings>(RETENTION_SETTINGS_KEY)
            .await?
            .unwrap_or_default())
    }

    pub async fn set_retention_settings(
        &self,
        settings: RetentionSettings,
    ) -> Result<RetentionSettings> {
        let settings = settings.checked()?;
        self.set_setting(RETENTION_SETTINGS_KEY, &settings).await?;
        Ok(settings)
    }

    pub async fn minimal_mode_enabled(&self) -> Result<bool> {
        Ok(self.setting(MINIMAL_MODE_KEY).await?.unwrap_or(false))
    }

    pub async fn set_minimal_mode_enabled(&self, enabled: bool) -> Result<()> {
        self.set_setting(MINIMAL_MODE_KEY, &enabled).await
    }

    pub async fn cache_warmup_enabled(&self) -> Result<bool> {
        Ok(self
            .setting(CACHE_WARMUP_ENABLED_KEY)
            .await?
            .unwrap_or(false))
    }

    pub async fn set_cache_warmup_enabled(&self, enabled: bool) -> Result<()> {
        self.set_setting(CACHE_WARMUP_ENABLED_KEY, &enabled).await
    }

    pub async fn local_run_settings(&self) -> Result<LocalRunSettings> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(LOCAL_RUN_SETTINGS_KEY)
        .fetch_optional(&self.pool)
        .await?;
        Ok(value
            .and_then(|value| serde_json::from_str::<LocalRunSettings>(&value).ok())
            .map(LocalRunSettings::normalized)
            .unwrap_or_default())
    }

    pub async fn set_local_run_settings(
        &self,
        settings: LocalRunSettings,
    ) -> Result<LocalRunSettings> {
        let settings = settings.normalized();
        let value_json = serde_json::to_string(&settings)?;
        let _write = self.writes.lock().await;
        sqlx::query("INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms")
            .bind(LOCAL_RUN_SETTINGS_KEY)
            .bind(value_json)
            .bind(now_ms())
            .execute(&self.pool)
            .await?;
        Ok(settings)
    }

    pub async fn agent_window_settings(&self) -> Result<AgentWindowSettings> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(AGENT_WINDOW_SETTINGS_KEY)
        .fetch_optional(&self.pool)
        .await?;
        Ok(value
            .and_then(|value| serde_json::from_str::<AgentWindowSettings>(&value).ok())
            .and_then(|settings| settings.checked().ok())
            .unwrap_or_default())
    }

    pub async fn set_agent_window_settings(
        &self,
        settings: AgentWindowSettings,
    ) -> Result<AgentWindowSettings> {
        let settings = settings.checked()?;
        self.set_setting(AGENT_WINDOW_SETTINGS_KEY, &settings)
            .await?;
        Ok(settings)
    }

    pub async fn desktop_settings(&self) -> Result<DesktopSettings> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(DESKTOP_SETTINGS_KEY)
        .fetch_optional(&self.pool)
        .await?;
        value
            .map(|value| serde_json::from_str(&value).map_err(Into::into))
            .unwrap_or_else(|| Ok(DesktopSettings::default()))
    }

    pub async fn set_desktop_settings(&self, settings: DesktopSettings) -> Result<()> {
        let value_json = serde_json::to_string(&settings)?;
        let _write = self.writes.lock().await;
        sqlx::query(
            "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms",
        )
        .bind(DESKTOP_SETTINGS_KEY)
        .bind(value_json)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Records the language the desktop interface is in, merging it into the
    /// saved desktop settings so a partial write cannot drop the others.
    pub async fn set_desktop_language(&self, language: &str) -> Result<DesktopSettings> {
        let mut settings = self.desktop_settings().await?;
        settings.language = language.into();
        self.set_desktop_settings(settings.clone()).await?;
        Ok(settings)
    }

    pub async fn commit_settings(&self) -> Result<CommitSettings> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(COMMIT_SETTINGS_KEY)
        .fetch_optional(&self.pool)
        .await?;
        value
            .map(|value| serde_json::from_str(&value).map_err(Into::into))
            .unwrap_or_else(|| Ok(CommitSettings::default()))
    }

    pub async fn set_commit_settings(&self, settings: CommitSettings) -> Result<CommitSettings> {
        let settings = CommitSettings {
            model_id: settings.model_id.trim().to_owned(),
            prompt: settings.prompt.trim().to_owned(),
            prompt_locale: settings.prompt_locale,
        };
        let value_json = serde_json::to_string(&settings)?;
        let _write = self.writes.lock().await;
        sqlx::query(
            "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms",
        )
        .bind(COMMIT_SETTINGS_KEY)
        .bind(value_json)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        read_proxy_settings, CommitPromptLocale, CommitSettings, ExternalApiSettings, ProxyMode,
        ProxySettingsInput, ProxySettingsSecret, Store, DEFAULT_COMMIT_PROMPT_EN_US,
        DEFAULT_COMMIT_PROMPT_ZH_CN, PROXY_SETTINGS_KEY,
    };

    /// The `outbound_proxy` row exactly as builds before the `system` -> `default`
    /// rename wrote it.
    const LEGACY_PROXY_ROW: &str =
        r#"{"mode":"system","address":"","auth_enabled":false,"username":"","password":""}"#;

    #[test]
    fn commit_prompt_locale_maps_unknown_interface_languages_to_english() {
        assert_eq!(
            serde_json::from_str::<CommitPromptLocale>(r#""zh-CN""#).unwrap(),
            CommitPromptLocale::ZhCn
        );
        assert_eq!(
            serde_json::from_str::<CommitPromptLocale>(r#""en-US""#).unwrap(),
            CommitPromptLocale::EnUs
        );
        assert_eq!(
            serde_json::from_str::<CommitPromptLocale>(r#""pt-BR""#).unwrap(),
            CommitPromptLocale::EnUs
        );
        assert_eq!(
            serde_json::to_string(&CommitPromptLocale::EnUs).unwrap(),
            r#""en-US""#
        );
    }

    #[test]
    fn default_commit_prompt_follows_its_saved_locale() {
        for (prompt_locale, expected) in [
            (CommitPromptLocale::ZhCn, DEFAULT_COMMIT_PROMPT_ZH_CN),
            (CommitPromptLocale::EnUs, DEFAULT_COMMIT_PROMPT_EN_US),
        ] {
            let settings = CommitSettings {
                prompt_locale,
                ..CommitSettings::default()
            };
            assert_eq!(settings.effective_prompt(), expected.trim());
        }
    }

    #[test]
    fn custom_commit_prompt_does_not_change_with_locale() {
        for prompt_locale in [CommitPromptLocale::ZhCn, CommitPromptLocale::EnUs] {
            let settings = CommitSettings {
                prompt: "custom prompt".into(),
                prompt_locale,
                ..CommitSettings::default()
            };
            assert_eq!(settings.effective_prompt(), "custom prompt");
        }
    }

    #[test]
    fn default_proxy_mode_uses_the_default_wire_value() {
        assert_eq!(ProxyMode::default(), ProxyMode::Default);
        assert_eq!(
            serde_json::to_string(&ProxyMode::default()).unwrap(),
            "\"default\""
        );
        assert_eq!(
            serde_json::from_str::<ProxyMode>("\"default\"").unwrap(),
            ProxyMode::Default
        );
        assert!(serde_json::from_str::<ProxyMode>("\"system\"").is_err());
    }

    #[test]
    fn an_unreadable_proxy_row_reads_as_no_proxy() {
        assert!(serde_json::from_str::<ProxySettingsSecret>(LEGACY_PROXY_ROW).is_err());

        let settings = read_proxy_settings(LEGACY_PROXY_ROW);
        assert_eq!(settings.mode, ProxyMode::Default);
        assert!(settings.address.is_empty());
        assert!(!settings.auth_enabled);
    }

    #[tokio::test]
    async fn a_proxy_row_from_an_older_build_stays_replaceable() {
        let directory = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", directory.path().join("test.db").display());
        let store = Store::connect(&url).await.unwrap();
        sqlx::query(
            "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, 0)",
        )
        .bind(PROXY_SETTINGS_KEY)
        .bind(LEGACY_PROXY_ROW)
        .execute(store.pool())
        .await
        .unwrap();

        // Reading must not fail: every outbound client is built from this value.
        assert_eq!(
            store.proxy_settings().await.unwrap().mode,
            ProxyMode::Default
        );

        // And the settings page must be able to overwrite the row that broke it.
        let saved = store
            .set_proxy_settings(ProxySettingsInput {
                mode: ProxyMode::Custom,
                address: "http://127.0.0.1:7890".into(),
                auth_enabled: false,
                username: String::new(),
                password: None,
            })
            .await
            .unwrap();
        assert_eq!(saved.mode, ProxyMode::Custom);
        assert_eq!(saved.address, "http://127.0.0.1:7890");
    }

    #[tokio::test]
    async fn startup_restores_only_an_explicitly_enabled_local_proxy() {
        let directory = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", directory.path().join("test.db").display());
        let store = Store::connect(&url).await.unwrap();
        assert!(!store.cursor_takeover_enabled().await.unwrap());
        store.set_cursor_takeover_enabled(true).await.unwrap();
        assert!(Store::connect(&url)
            .await
            .unwrap()
            .cursor_takeover_enabled()
            .await
            .unwrap());
        store.set_cursor_takeover_enabled(false).await.unwrap();
        assert!(!store.cursor_takeover_enabled().await.unwrap());
    }

    #[tokio::test]
    async fn external_api_requires_a_key_and_persists_its_switch() {
        let directory = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", directory.path().join("test.db").display());
        let store = Store::connect(&url).await.unwrap();

        assert_eq!(
            store.external_api_settings().await.unwrap(),
            ExternalApiSettings::default()
        );
        assert!(store
            .set_external_api_settings(ExternalApiSettings {
                enabled: true,
                api_key: String::new(),
            })
            .await
            .is_err());
        let settings = ExternalApiSettings {
            enabled: true,
            api_key: "local-test-key".into(),
        };
        assert_eq!(
            store
                .set_external_api_settings(settings.clone())
                .await
                .unwrap(),
            settings
        );
        assert_eq!(
            Store::connect(&url)
                .await
                .unwrap()
                .external_api_settings()
                .await
                .unwrap(),
            settings
        );
    }

    #[tokio::test]
    async fn default_remote_relay_uses_queryone_web_tunnel() {
        let directory = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", directory.path().join("test.db").display());
        let store = Store::connect(&url).await.unwrap();
        let tunnel = store.web_tunnel_settings().await.unwrap();
        assert_eq!(tunnel.server_url, super::PUBLIC_WEB_TUNNEL_URL);
        assert!(!tunnel.is_bound());
    }

    #[tokio::test]
    async fn agent_window_settings_default_to_molten_validate_port_and_persist() {
        use super::{AgentWindowMode, AgentWindowSettings, DEFAULT_SSH_REMOTE_PROXY_PORT};

        let directory = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", directory.path().join("test.db").display());
        let store = Store::connect(&url).await.unwrap();

        let defaults = store.agent_window_settings().await.unwrap();
        assert_eq!(defaults.mode, AgentWindowMode::Molten);
        assert_eq!(
            defaults.ssh_remote_proxy_port,
            DEFAULT_SSH_REMOTE_PROXY_PORT
        );
        assert!(defaults.configured_ssh_hosts.is_empty());

        assert!(store
            .set_agent_window_settings(AgentWindowSettings {
                mode: AgentWindowMode::Molten,
                ssh_remote_proxy_port: 80,
                configured_ssh_hosts: vec![],
            })
            .await
            .is_err());

        let saved = store
            .set_agent_window_settings(AgentWindowSettings {
                mode: AgentWindowMode::Glass,
                ssh_remote_proxy_port: 18999,
                configured_ssh_hosts: vec![
                    " prod-b ".into(),
                    "prod-a".into(),
                    "PROD-A".into(),
                    "".into(),
                ],
            })
            .await
            .unwrap();
        assert_eq!(saved.mode, AgentWindowMode::Glass);
        assert_eq!(saved.ssh_remote_proxy_port, 18999);
        assert_eq!(saved.configured_ssh_hosts, vec!["prod-a", "prod-b"]);

        let reloaded = Store::connect(&url)
            .await
            .unwrap()
            .agent_window_settings()
            .await
            .unwrap();
        assert_eq!(reloaded, saved);
    }
}
