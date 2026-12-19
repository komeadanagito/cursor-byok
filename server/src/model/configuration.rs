//! Defines model and provider configuration.
use std::{fmt, str::FromStr};

use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Error, Result};

pub const OPENAI_RESPONSES_ENDPOINT: &str = "/v1/responses";
pub const OPENAI_CHAT_ENDPOINT: &str = "/v1/chat/completions";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum ProviderType {
    #[serde(rename = "openai-chat")]
    OpenAiChat,
    #[serde(rename = "openai-responses")]
    OpenAiResponses,
    #[serde(rename = "anthropic")]
    Anthropic,
    /// 插件执行的调用;协议细节在插件内部,核心只按统一事件流记录。
    #[serde(rename = "plugin")]
    Plugin,
}

impl ProviderType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai-chat",
            Self::OpenAiResponses => "openai-responses",
            Self::Anthropic => "anthropic",
            Self::Plugin => "plugin",
        }
    }
}

impl fmt::Display for ProviderType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for ProviderType {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "openai-chat" => Ok(Self::OpenAiChat),
            "openai-responses" => Ok(Self::OpenAiResponses),
            "anthropic" => Ok(Self::Anthropic),
            "plugin" => Ok(Self::Plugin),
            _ => Err(Error::Config(format!("unsupported provider type: {value}"))),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ModelType {
    OpenAi,
    Anthropic,
}

impl ModelType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
        }
    }
}

impl FromStr for ModelType {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "openai" => Ok(Self::OpenAi),
            "anthropic" => Ok(Self::Anthropic),
            _ => Err(Error::Config(format!("unsupported model type: {value}"))),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ModelConfigInput {
    #[serde(default = "default_image_support")]
    pub supports_images: bool,
    #[serde(default)]
    pub sort_order: i64,
    pub display_name: String,
    /// 供应商分组的自定义显示名;同一 base_url 主机下的模型共享。
    #[serde(default)]
    pub group_name: Option<String>,
    #[serde(rename = "type")]
    pub model_type: ModelType,
    pub base_url: String,
    #[serde(default)]
    pub use_full_url: bool,
    #[serde(default)]
    pub api_key: String,
    pub tooltip_data: String,
    pub model_id: String,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub openai_endpoint: String,
    #[serde(default)]
    pub openai_extra_params_enabled: bool,
    #[serde(default = "empty_object")]
    pub openai_extra_params: serde_json::Value,
    #[serde(default)]
    pub custom_headers_enabled: bool,
    #[serde(default = "empty_object")]
    pub custom_headers: serde_json::Value,
    #[serde(default)]
    pub anthropic_extra_params_enabled: bool,
    #[serde(default = "empty_object")]
    pub anthropic_extra_params: serde_json::Value,
    pub context_window_tokens: Option<u64>,
    pub max_completion_tokens: Option<u64>,
    pub anthropic_max_tokens: Option<u64>,
    #[serde(default)]
    pub anthropic_thinking_effort: Option<String>,
    pub thinking_budget_tokens: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct GatewayCapabilities {
    pub thinking: bool,
    pub efforts: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ModelConfig {
    pub supports_images: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateway_capabilities: Option<GatewayCapabilities>,
    pub model_hash: String,
    pub sort_order: i64,
    pub display_name: String,
    pub group_name: Option<String>,
    #[serde(rename = "type")]
    pub model_type: ModelType,
    pub base_url: String,
    pub use_full_url: bool,
    pub api_key: String,
    pub tooltip_data: String,
    pub model_id: String,
    pub reasoning_effort: Option<String>,
    pub openai_endpoint: String,
    pub openai_extra_params_enabled: bool,
    pub openai_extra_params: serde_json::Value,
    pub custom_headers_enabled: bool,
    #[serde(skip_serializing)]
    pub custom_headers: serde_json::Value,
    pub anthropic_extra_params_enabled: bool,
    pub anthropic_extra_params: serde_json::Value,
    pub context_window_tokens: Option<u64>,
    pub max_completion_tokens: Option<u64>,
    pub anthropic_max_tokens: Option<u64>,
    pub anthropic_thinking_effort: Option<String>,
    pub thinking_budget_tokens: Option<u64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

fn default_image_support() -> bool {
    true
}

impl ModelConfig {
    pub fn provider_type(&self) -> ProviderType {
        if self.model_hash.starts_with(crate::provider::acp::PREFIX) {
            return ProviderType::Plugin;
        }
        match self.model_type {
            ModelType::Anthropic => ProviderType::Anthropic,
            ModelType::OpenAi if self.openai_endpoint == OPENAI_RESPONSES_ENDPOINT => {
                ProviderType::OpenAiResponses
            }
            ModelType::OpenAi => ProviderType::OpenAiChat,
        }
    }

    pub fn request_url(&self) -> Result<String> {
        if self.model_hash.starts_with(crate::provider::acp::PREFIX) {
            return Ok(crate::provider::acp::PROVIDER_URL.into());
        }
        resolve_request_url(
            self.model_type,
            &self.base_url,
            &self.openai_endpoint,
            self.use_full_url,
        )
    }

    pub fn max_output_tokens(&self) -> Option<u64> {
        match self.model_type {
            ModelType::OpenAi => self.max_completion_tokens,
            ModelType::Anthropic => self.anthropic_max_tokens.or(self.max_completion_tokens),
        }
    }

    pub fn extra_params(&self) -> &serde_json::Value {
        match self.model_type {
            ModelType::OpenAi if self.openai_extra_params_enabled => &self.openai_extra_params,
            ModelType::Anthropic if self.anthropic_extra_params_enabled => {
                &self.anthropic_extra_params
            }
            _ => empty_object_ref(),
        }
    }

    pub(crate) fn uses_ultrafast_by_default(&self) -> bool {
        self.provider_type() == ProviderType::OpenAiResponses
            && self
                .extra_params()
                .get("service_tier")
                .and_then(serde_json::Value::as_str)
                == Some("ultrafast")
    }

    pub fn configure(&self, model: &mut super::ModelSpec) {
        model.display_name = Some(self.display_name.clone());
        if model.latency == ModelLatency::Standard && self.uses_ultrafast_by_default() {
            model.latency = ModelLatency::Ultrafast;
        }
        // A request-selected context is authoritative.  Use the saved model
        // value only when Cursor did not send a context parameter.
        if model.context_window_tokens.is_none() {
            model.context_window_tokens = self.context_window_tokens;
        }
        // An effort belongs to thinking calls only. Internal calls such as
        // vision descriptions and compaction explicitly disable reasoning;
        // filling their effort from the model default would make a mechanical
        // subcall think, and image-plus-thinking requests are rejected or
        // truncated by several upstreams.
        if model.reasoning.enabled && model.reasoning.effort.is_none() {
            model.reasoning.effort = match self.model_type {
                ModelType::OpenAi => self.reasoning_effort.clone(),
                ModelType::Anthropic => self.anthropic_thinking_effort.clone(),
            };
        }
        model.reasoning.enabled |= model.reasoning.effort.is_some();
    }
}

pub fn normalize_model_input(input: &ModelConfigInput) -> Result<ModelConfigInput> {
    let display_name = required(&input.display_name, "model display name")?;
    let group_name = input
        .group_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(String::from);
    let base_url = normalize_request_url(&input.base_url)?;
    let api_key = required(&input.api_key, "model API key")?;
    let tooltip_data = required(&input.tooltip_data, "model tooltip")?;
    let model_id = required(&input.model_id, "model id")?;
    let reasoning_effort = normalize_effort(input.reasoning_effort.as_deref(), true)?;
    let anthropic_thinking_effort = match input.model_type {
        ModelType::Anthropic => Some(
            normalize_effort(
                input.anthropic_thinking_effort.as_deref().or(Some("xhigh")),
                false,
            )?
            .expect("Anthropic effort has a default"),
        ),
        ModelType::OpenAi => None,
    };
    let openai_endpoint = match input.model_type {
        ModelType::OpenAi => normalize_openai_endpoint(&input.openai_endpoint)?,
        ModelType::Anthropic => String::new(),
    };
    validate_object(&input.openai_extra_params, "OpenAI extra params")?;
    validate_object(&input.anthropic_extra_params, "Anthropic extra params")?;
    let custom_headers = if input.custom_headers.is_null() {
        empty_object()
    } else {
        input.custom_headers.clone()
    };
    validate_headers(&custom_headers)?;

    let normalized = ModelConfigInput {
        supports_images: input.supports_images,
        sort_order: input.sort_order.max(0),
        display_name,
        group_name,
        model_type: input.model_type,
        base_url,
        use_full_url: input.use_full_url,
        api_key,
        tooltip_data,
        model_id,
        reasoning_effort: (input.model_type == ModelType::OpenAi)
            .then_some(reasoning_effort)
            .flatten(),
        openai_endpoint,
        openai_extra_params_enabled: input.model_type == ModelType::OpenAi
            && input.openai_extra_params_enabled,
        openai_extra_params: if input.model_type == ModelType::OpenAi {
            input.openai_extra_params.clone()
        } else {
            empty_object()
        },
        custom_headers_enabled: input.custom_headers_enabled,
        custom_headers,
        anthropic_extra_params_enabled: input.model_type == ModelType::Anthropic
            && input.anthropic_extra_params_enabled,
        anthropic_extra_params: if input.model_type == ModelType::Anthropic {
            input.anthropic_extra_params.clone()
        } else {
            empty_object()
        },
        context_window_tokens: positive(input.context_window_tokens, "context window")?,
        max_completion_tokens: positive(input.max_completion_tokens, "max completion tokens")?,
        anthropic_max_tokens: positive(input.anthropic_max_tokens, "Anthropic max tokens")?,
        anthropic_thinking_effort,
        thinking_budget_tokens: positive(input.thinking_budget_tokens, "thinking budget")?,
    };
    resolve_request_url(
        normalized.model_type,
        &normalized.base_url,
        &normalized.openai_endpoint,
        normalized.use_full_url,
    )?;
    Ok(normalized)
}

impl From<&ModelConfig> for ModelConfigInput {
    fn from(model: &ModelConfig) -> Self {
        ModelConfigInput {
            supports_images: model.supports_images,
            sort_order: model.sort_order,
            display_name: model.display_name.clone(),
            group_name: model.group_name.clone(),
            model_type: model.model_type,
            base_url: model.base_url.clone(),
            use_full_url: model.use_full_url,
            api_key: model.api_key.clone(),
            tooltip_data: model.tooltip_data.clone(),
            model_id: model.model_id.clone(),
            reasoning_effort: model.reasoning_effort.clone(),
            openai_endpoint: model.openai_endpoint.clone(),
            openai_extra_params_enabled: model.openai_extra_params_enabled,
            openai_extra_params: model.openai_extra_params.clone(),
            custom_headers_enabled: model.custom_headers_enabled,
            custom_headers: model.custom_headers.clone(),
            anthropic_extra_params_enabled: model.anthropic_extra_params_enabled,
            anthropic_extra_params: model.anthropic_extra_params.clone(),
            context_window_tokens: model.context_window_tokens,
            max_completion_tokens: model.max_completion_tokens,
            anthropic_max_tokens: model.anthropic_max_tokens,
            anthropic_thinking_effort: model.anthropic_thinking_effort.clone(),
            thinking_budget_tokens: model.thinking_budget_tokens,
        }
    }
}

pub(crate) const MANUAL_MODEL_PREFIX: &str = "byok-";

pub(crate) fn is_manual_model_id(id: &str) -> bool {
    // Previously issued IDs are stored in Cursor checkpoints even after model deletion.
    id.starts_with(MANUAL_MODEL_PREFIX)
        || id.len() == 16
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn model_fingerprint(input: &ModelConfigInput) -> Result<String> {
    let normalized = normalize_model_input(input)?;
    let request_url = resolve_request_url(
        normalized.model_type,
        &normalized.base_url,
        &normalized.openai_endpoint,
        normalized.use_full_url,
    )?;
    let mut parts = vec![
        request_url,
        normalized.model_id,
        normalized.api_key,
        normalized.display_name,
    ];
    if normalized.model_type == ModelType::OpenAi {
        parts.push(normalized.openai_endpoint);
    }
    let digest = Sha256::digest(parts.join("\n").as_bytes());
    Ok(hex::encode(&digest[..8]))
}

pub fn normalize_request_url(value: &str) -> Result<String> {
    let value = value.trim();
    let url = Url::parse(value)
        .map_err(|error| Error::Config(format!("invalid model request URL: {error}")))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(Error::Config(
            "model request URL must be an HTTP(S) URL with a host".into(),
        ));
    }
    if url.fragment().is_some() {
        return Err(Error::Config(
            "model request URL cannot contain a fragment".into(),
        ));
    }
    Ok(value.into())
}

pub fn resolve_request_url(
    model_type: ModelType,
    base_url: &str,
    openai_endpoint: &str,
    use_full_url: bool,
) -> Result<String> {
    let base_url = normalize_request_url(base_url)?;
    let endpoint = match model_type {
        ModelType::OpenAi => normalize_openai_endpoint(openai_endpoint)?,
        ModelType::Anthropic => "/v1/messages".into(),
    };
    if use_full_url {
        return Ok(base_url);
    }
    append_standard_endpoint(&base_url, &endpoint)
}

fn append_standard_endpoint(base_url: &str, endpoint: &str) -> Result<String> {
    let mut url = Url::parse(base_url)
        .map_err(|error| Error::Config(format!("invalid model server URL: {error}")))?;
    let base_path = url.path().trim_end_matches('/').to_string();
    let endpoint = if has_trailing_version(&base_path) {
        endpoint.strip_prefix("/v1").unwrap_or(endpoint)
    } else {
        endpoint
    };
    url.set_path(&format!("{base_path}{endpoint}"));
    normalize_request_url(url.as_str())
}

fn has_trailing_version(path: &str) -> bool {
    let Some(segment) = path.rsplit('/').next() else {
        return false;
    };
    segment.strip_prefix('v').is_some_and(|digits| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

pub fn is_sensitive_header(name: &str) -> bool {
    name.to_ascii_lowercase()
        .split(['-', '_', '.'])
        .any(|part| {
            matches!(
                part,
                "token"
                    | "key"
                    | "secret"
                    | "auth"
                    | "authentication"
                    | "authorization"
                    | "cookie"
                    | "signature"
                    | "password"
                    | "credentials"
                    | "apikey"
                    | "accesstoken"
                    | "authtoken"
                    | "clientsecret"
                    | "oauth"
            )
        })
}

#[derive(Default)]
pub(crate) struct CredentialRedactor {
    secrets: Vec<String>,
}

impl CredentialRedactor {
    pub(crate) fn new<'a>(values: impl IntoIterator<Item = &'a str>) -> Self {
        let mut secrets = Vec::new();
        for value in values
            .into_iter()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            secrets.push(value.to_owned());
            if let Some((scheme, credential)) = value.split_once(char::is_whitespace) {
                if scheme.eq_ignore_ascii_case("Bearer") || scheme.eq_ignore_ascii_case("Basic") {
                    secrets.push(credential.trim().to_owned());
                }
            }
        }
        // Error responses and stream events can quote a credential as JSON.
        let escaped = secrets
            .iter()
            .filter_map(|secret| {
                let quoted = serde_json::to_string(secret).expect("strings are JSON values");
                let escaped = &quoted[1..quoted.len() - 1];
                (escaped != secret).then(|| escaped.to_owned())
            })
            .collect::<Vec<_>>();
        secrets.extend(escaped);
        secrets.retain(|value| !value.is_empty());
        secrets.sort_unstable();
        secrets.dedup();
        Self { secrets }
    }

    pub(crate) fn redact(&self, text: &str, truncated: bool) -> String {
        let mut text_out = String::with_capacity(text.len());
        let mut start = 0;
        for range in self.ranges(text, truncated) {
            text_out.push_str(&text[start..range.start]);
            text_out.push_str("[redacted]");
            start = range.end;
        }
        text_out.push_str(&text[start..]);
        text_out
    }

    pub(crate) fn ranges(&self, text: &str, truncated: bool) -> Vec<std::ops::Range<usize>> {
        use std::sync::LazyLock;

        static TOKENS: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r#"(?i)\b(?:bearer|basic)[ \t]+[^\s"'<>,;{}\[\]]+|\b(?:sk-|rk-|gh[pousr]_|github_pat_|xox[baprs]-|AIza)[a-z0-9_-]+"#)
                .expect("static credential pattern")
        });
        static FIELDS: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r#"(?ix)
                \b(?:[a-z0-9]+[-_])*(?:api[-_]?key|token|secret|authorization|auth|cookie|signature|password)["']?
                [ \t]*[:=][ \t]*
                ("(?:[^"\\]|\\.)*(?:"|$)|'[^']*(?:'|$)|[^\s"',;&\#{}\[\]<>]+)
            "#).expect("static credential field pattern")
        });
        let mut ranges = TOKENS
            .find_iter(text)
            .map(|matched| matched.range())
            .collect::<Vec<_>>();
        ranges.extend(
            FIELDS
                .captures_iter(text)
                .filter_map(|entry| {
                    entry.get(1).map(|matched| {
                        let value = matched.as_str();
                        let start = matched.start() + usize::from(value.starts_with(['"', '\'']));
                        let end = matched.end()
                            - usize::from(value.ends_with(['"', '\'']) && value.len() > 1);
                        start..end
                    })
                })
                .filter(|range| !range.is_empty()),
        );
        for secret in &self.secrets {
            ranges.extend(
                text.match_indices(secret)
                    .map(|(start, _)| start..start + secret.len()),
            );
            if truncated {
                // The last bytes can contain only the start of a request credential.
                let overlap = (1..secret.len().min(text.len() + 1)).rev().find(|end| {
                    secret
                        .get(..*end)
                        .is_some_and(|prefix| text.ends_with(prefix))
                });
                if let Some(overlap) = overlap {
                    ranges.push(text.len() - overlap..text.len());
                }
            }
        }
        ranges.sort_unstable_by_key(|range| range.start);
        let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
        for range in ranges {
            match merged.last_mut() {
                Some(last) if last.end >= range.start => last.end = last.end.max(range.end),
                _ => merged.push(range),
            }
        }
        merged
    }
}

fn normalize_openai_endpoint(value: &str) -> Result<String> {
    match value.trim() {
        "" | OPENAI_RESPONSES_ENDPOINT => Ok(OPENAI_RESPONSES_ENDPOINT.into()),
        OPENAI_CHAT_ENDPOINT => Ok(OPENAI_CHAT_ENDPOINT.into()),
        value => Err(Error::Config(format!(
            "unsupported OpenAI endpoint: {value}"
        ))),
    }
}

fn normalize_effort(value: Option<&str>, allow_empty: bool) -> Result<Option<String>> {
    let value = value.unwrap_or_default().trim().to_ascii_lowercase();
    if value.is_empty() && allow_empty {
        return Ok(None);
    }
    if matches!(value.as_str(), "low" | "medium" | "high" | "xhigh" | "max") {
        Ok(Some(value))
    } else {
        Err(Error::Config(format!(
            "unsupported reasoning effort: {value}"
        )))
    }
}

fn positive(value: Option<u64>, label: &str) -> Result<Option<u64>> {
    match value {
        Some(0) => Err(Error::Config(format!("{label} must be greater than zero"))),
        value => Ok(value),
    }
}

fn required(value: &str, label: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() {
        Err(Error::Config(format!("{label} cannot be empty")))
    } else {
        Ok(value.into())
    }
}

fn validate_object(value: &serde_json::Value, label: &str) -> Result<()> {
    if value.is_object() {
        Ok(())
    } else {
        Err(Error::Config(format!("{label} must be a JSON object")))
    }
}

fn validate_headers(value: &serde_json::Value) -> Result<()> {
    validate_object(value, "custom headers")?;
    for (name, value) in value.as_object().expect("validated object") {
        if name.trim().is_empty() || !value.is_string() {
            return Err(Error::Config(
                "custom headers must have non-empty names and string values".into(),
            ));
        }
    }
    Ok(())
}

fn empty_object() -> serde_json::Value {
    serde_json::json!({})
}

fn empty_object_ref() -> &'static serde_json::Value {
    static EMPTY: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    EMPTY.get_or_init(empty_object)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReasoningSpec {
    pub enabled: bool,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelLatency {
    #[default]
    Standard,
    DefaultTier,
    Fast,
    Ultrafast,
}

impl ModelLatency {
    pub(crate) fn responses_tier(&self) -> Option<&'static str> {
        match self {
            Self::Standard => None,
            Self::DefaultTier => Some("default"),
            Self::Fast => Some("priority"),
            Self::Ultrafast => Some("ultrafast"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelSpec {
    pub model_id: String,
    pub display_name: Option<String>,
    pub reasoning: ReasoningSpec,
    pub latency: ModelLatency,
    pub max_output_tokens: Option<u64>,
    pub context_window_tokens: Option<u64>,
    #[serde(default)]
    pub supports_image_generation: bool,
    #[serde(default)]
    pub extra_params: serde_json::Value,
}

impl ModelSpec {
    pub fn new(model_id: impl Into<String>) -> Self {
        Self {
            model_id: model_id.into(),
            display_name: None,
            reasoning: ReasoningSpec::default(),
            latency: ModelLatency::Standard,
            max_output_tokens: None,
            context_window_tokens: None,
            supports_image_generation: false,
            extra_params: serde_json::json!({}),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_header_names_are_safe_to_exclude_from_call_records() {
        for name in [
            "x-api-token",
            "Private-Token",
            "openai-api-key",
            "x-goog-api-key",
            "x-client-secret",
            "x-amz-security-token",
            "x-auth",
            "x-hub-signature-256",
            "set-cookie",
            "proxy-authorization",
            "access_token",
            "apikey",
            "x-apiKey",
        ] {
            assert!(is_sensitive_header(name), "{name} must not be recorded");
        }
        for name in [
            "content-type",
            "accept",
            "anthropic-version",
            "x-request-id",
            "x-ratelimit-limit-tokens",
        ] {
            assert!(!is_sensitive_header(name), "{name} is useful metadata");
        }
    }

    #[test]
    fn configure_does_not_inject_reasoning_into_calls_that_disabled_it() {
        let input = normalize_model_input(&ModelConfigInput {
            supports_images: true,
            sort_order: 0,
            display_name: "vision".into(),
            group_name: None,
            model_type: ModelType::Anthropic,
            base_url: "https://example.com".into(),
            use_full_url: false,
            api_key: "key".into(),
            tooltip_data: "vision".into(),
            model_id: "vision-model".into(),
            reasoning_effort: None,
            openai_endpoint: String::new(),
            openai_extra_params_enabled: false,
            openai_extra_params: serde_json::json!({}),
            custom_headers_enabled: false,
            custom_headers: serde_json::json!({}),
            anthropic_extra_params_enabled: false,
            anthropic_extra_params: serde_json::json!({}),
            context_window_tokens: None,
            max_completion_tokens: None,
            anthropic_max_tokens: None,
            anthropic_thinking_effort: None,
            thinking_budget_tokens: None,
        })
        .unwrap();
        assert_eq!(input.anthropic_thinking_effort.as_deref(), Some("xhigh"));
        let config = ModelConfig {
            supports_images: input.supports_images,
            gateway_capabilities: None,
            model_hash: "hash".into(),
            sort_order: input.sort_order,
            display_name: input.display_name,
            group_name: input.group_name,
            model_type: input.model_type,
            base_url: input.base_url,
            use_full_url: input.use_full_url,
            api_key: input.api_key,
            tooltip_data: input.tooltip_data,
            model_id: input.model_id,
            reasoning_effort: input.reasoning_effort,
            openai_endpoint: input.openai_endpoint,
            openai_extra_params_enabled: input.openai_extra_params_enabled,
            openai_extra_params: input.openai_extra_params,
            custom_headers_enabled: input.custom_headers_enabled,
            custom_headers: input.custom_headers,
            anthropic_extra_params_enabled: input.anthropic_extra_params_enabled,
            anthropic_extra_params: input.anthropic_extra_params,
            context_window_tokens: input.context_window_tokens,
            max_completion_tokens: input.max_completion_tokens,
            anthropic_max_tokens: input.anthropic_max_tokens,
            anthropic_thinking_effort: input.anthropic_thinking_effort,
            thinking_budget_tokens: input.thinking_budget_tokens,
            created_at_ms: 0,
            updated_at_ms: 0,
        };

        let mut internal = ModelSpec::new("hash");
        internal.reasoning.enabled = false;
        config.configure(&mut internal);
        assert!(
            internal.reasoning.effort.is_none(),
            "an internal call that disabled reasoning must stay without it"
        );

        let mut user = ModelSpec::new("hash");
        user.reasoning.enabled = true;
        config.configure(&mut user);
        assert_eq!(user.reasoning.effort.as_deref(), Some("xhigh"));
    }
}
