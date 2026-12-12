//! Queries official 5h/weekly usage and relay balance/quota for Claude Code and Codex.
use std::{fs, path::Path};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use url::Url;

use super::agents::{AgentId, AgentProvider};
use crate::plugin::PluginDescriptor;

const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct QuotaWindow {
    pub label: String,
    pub used_percent: f64,
    pub remaining_percent: f64,
    pub reset_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProviderQuota {
    pub provider_id: String,
    pub status: String,
    pub plan_label: Option<String>,
    pub balance: Option<f64>,
    pub limit: Option<f64>,
    pub unit: Option<String>,
    pub windows: Vec<QuotaWindow>,
    pub message: Option<String>,
}

impl ProviderQuota {
    fn error(provider_id: &str, status: &str, message: impl Into<String>) -> Self {
        Self {
            provider_id: provider_id.to_owned(),
            status: status.to_owned(),
            plan_label: None,
            balance: None,
            limit: None,
            unit: None,
            windows: Vec::new(),
            message: Some(message.into()),
        }
    }
}

pub fn plugin_provider_quota(
    provider_id: &str,
    plugin: Option<&PluginDescriptor>,
) -> ProviderQuota {
    let Some(plugin) = plugin else {
        return ProviderQuota::error(provider_id, "error", "未找到对应的订阅插件");
    };
    let resources: Vec<_> = plugin
        .resources
        .iter()
        .flat_map(|group| group.resources.iter())
        .collect();
    if resources.is_empty() {
        return ProviderQuota::error(provider_id, "not_logged_in", "尚未添加插件订阅账号");
    }
    let now_ms = Utc::now().timestamp_millis();
    let selected = resources
        .iter()
        .copied()
        .find(|resource| resource.state.is_ready(now_ms))
        .unwrap_or(resources[0]);
    if let crate::plugin::ResourceState::Invalid { message } = &selected.state {
        return ProviderQuota::error(
            provider_id,
            "error",
            message
                .clone()
                .unwrap_or_else(|| "插件账号授权已失效，请重新登录".into()),
        );
    }
    let plan_label = localized_plugin_text(&selected.description);
    let windows = selected
        .metrics
        .iter()
        .filter(|metric| metric.unit == "percent")
        .map(|metric| {
            let remaining = metric.value.clamp(0.0, 100.0);
            let used = (100.0 - remaining).clamp(0.0, 100.0);
            let label = match metric.id.as_str() {
                "five-hour" | "5h" => "5h".to_owned(),
                "weekly" => "weekly".to_owned(),
                "daily" => "daily".to_owned(),
                "monthly" => "monthly".to_owned(),
                _ => localized_plugin_text(&metric.label).unwrap_or_else(|| metric.id.clone()),
            };
            let reset_at = metric
                .reset_at_ms
                .and_then(DateTime::<Utc>::from_timestamp_millis)
                .map(|dt| dt.to_rfc3339());
            QuotaWindow {
                label,
                used_percent: used,
                remaining_percent: remaining,
                reset_at,
            }
        })
        .collect();
    ProviderQuota {
        provider_id: provider_id.to_owned(),
        status: "ok".into(),
        plan_label,
        balance: None,
        limit: None,
        unit: None,
        windows,
        message: None,
    }
}

fn localized_plugin_text(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        let trimmed = text.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    let obj = value.as_object()?;
    for key in ["zh-CN", "en-US"] {
        if let Some(text) = obj.get(key).and_then(Value::as_str).map(str::trim) {
            if !text.is_empty() {
                return Some(text.to_owned());
            }
        }
    }
    obj.values()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|text| !text.is_empty())
        .map(str::to_owned)
}

pub async fn fetch_provider_quota(
    client: &reqwest::Client,
    agent_id: AgentId,
    provider: &AgentProvider,
) -> ProviderQuota {
    if provider.is_official {
        let Some(home) = dirs::home_dir() else {
            return ProviderQuota::error(&provider.id, "error", "cannot determine home directory");
        };
        return fetch_official_quota_in(client, &home, agent_id, &provider.id).await;
    }
    fetch_relay_quota(client, provider).await
}

async fn fetch_official_quota_in(
    client: &reqwest::Client,
    home: &Path,
    agent_id: AgentId,
    provider_id: &str,
) -> ProviderQuota {
    match agent_id {
        AgentId::Codex => fetch_codex_official(client, home, provider_id).await,
        AgentId::ClaudeCode => fetch_claude_official(client, home, provider_id).await,
        AgentId::Antigravity => {
            ProviderQuota::error(provider_id, "unsupported", "Antigravity uses plugin quotas")
        }
    }
}

async fn fetch_codex_official(
    client: &reqwest::Client,
    home: &Path,
    provider_id: &str,
) -> ProviderQuota {
    let auth_path = home.join(".codex").join("auth.json");
    let Ok(raw) = fs::read_to_string(&auth_path) else {
        return ProviderQuota::error(provider_id, "not_logged_in", "未检测到 Codex 本地登录凭证");
    };
    let Ok(json) = serde_json::from_str::<Value>(&raw) else {
        return ProviderQuota::error(provider_id, "error", "Codex auth.json 格式无效");
    };
    let tokens = json.get("tokens");
    let access_token = tokens
        .and_then(|t| t.get("access_token"))
        .and_then(Value::as_str)
        .or_else(|| json.get("access_token").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(token) = access_token else {
        return ProviderQuota::error(provider_id, "not_logged_in", "未检测到 Codex OAuth 登录");
    };
    let account_id = tokens
        .and_then(|t| t.get("account_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| extract_chatgpt_account_id(token));

    let mut req = client
        .get(CODEX_USAGE_URL)
        .header("accept", "application/json")
        .header("originator", "codex_cli_rs")
        .bearer_auth(token);
    if let Some(id) = account_id {
        req = req.header("ChatGPT-Account-Id", id);
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(err) => return ProviderQuota::error(provider_id, "error", format!("请求失败: {err}")),
    };
    let status = resp.status();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return ProviderQuota::error(provider_id, "not_logged_in", "Codex 登录已过期，请重新登录");
    }
    let body: Value = match resp.json().await {
        Ok(v) => v,
        Err(err) => return ProviderQuota::error(provider_id, "error", format!("解析失败: {err}")),
    };
    if !status.is_success() {
        return ProviderQuota::error(provider_id, "error", format!("HTTP {status}"));
    }
    parse_codex_official_usage(provider_id, &body, Utc::now().timestamp_millis())
}

async fn fetch_claude_official(
    client: &reqwest::Client,
    home: &Path,
    provider_id: &str,
) -> ProviderQuota {
    let cred_path = home.join(".claude").join(".credentials.json");
    let Ok(raw) = fs::read_to_string(&cred_path) else {
        return ProviderQuota::error(
            provider_id,
            "not_logged_in",
            "未检测到 Claude Code 本地登录凭证",
        );
    };
    let Ok(json) = serde_json::from_str::<Value>(&raw) else {
        return ProviderQuota::error(provider_id, "error", "Claude .credentials.json 格式无效");
    };
    let oauth = json.get("claudeAiOauth").unwrap_or(&json);
    let access_token = oauth
        .get("accessToken")
        .or_else(|| oauth.get("access_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(token) = access_token else {
        return ProviderQuota::error(
            provider_id,
            "not_logged_in",
            "未检测到 Claude Code OAuth 登录",
        );
    };
    let subscription_type = oauth
        .get("subscriptionType")
        .or_else(|| oauth.get("subscription_type"))
        .and_then(Value::as_str);

    let resp = match client
        .get(CLAUDE_USAGE_URL)
        .header("accept", "application/json")
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("user-agent", "claude-code/2.1.0")
        .bearer_auth(token)
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => return ProviderQuota::error(provider_id, "error", format!("请求失败: {err}")),
    };
    let status = resp.status();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return ProviderQuota::error(
            provider_id,
            "not_logged_in",
            "Claude Code 登录已过期，请重新登录",
        );
    }
    let body: Value = match resp.json().await {
        Ok(v) => v,
        Err(err) => return ProviderQuota::error(provider_id, "error", format!("解析失败: {err}")),
    };
    if !status.is_success() {
        return ProviderQuota::error(provider_id, "error", format!("HTTP {status}"));
    }
    parse_claude_official_usage(provider_id, subscription_type, &body)
}

async fn fetch_relay_quota(client: &reqwest::Client, provider: &AgentProvider) -> ProviderQuota {
    let base = provider.base_url.trim();
    let key = provider.api_key.trim();
    if base.is_empty() || key.is_empty() {
        return ProviderQuota::error(&provider.id, "unsupported", "缺少接口地址或 API Key");
    }
    let Some(roots) = relay_root_candidates(base) else {
        return ProviderQuota::error(&provider.id, "error", "无效的服务器地址");
    };

    for root in &roots {
        if let Some(quota) = try_sub2api_usage(client, root, key, &provider.id).await {
            return quota;
        }
    }
    for root in &roots {
        if let Some(quota) = try_new_api_billing(client, root, key, &provider.id).await {
            return quota;
        }
    }
    for root in &roots {
        if let Some(quota) = try_generic_balance(client, root, key, &provider.id).await {
            return quota;
        }
    }

    ProviderQuota::error(&provider.id, "unsupported", "该中转站暂不支持余额查询")
}

async fn try_sub2api_usage(
    client: &reqwest::Client,
    root: &str,
    api_key: &str,
    provider_id: &str,
) -> Option<ProviderQuota> {
    let url = format!("{root}/v1/usage");
    let resp = client
        .get(&url)
        .header("accept", "application/json")
        .bearer_auth(api_key)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: Value = resp.json().await.ok()?;
    parse_sub2api_usage(provider_id, &body)
}

async fn try_new_api_billing(
    client: &reqwest::Client,
    root: &str,
    api_key: &str,
    provider_id: &str,
) -> Option<ProviderQuota> {
    let sub_url = format!("{root}/dashboard/billing/subscription");
    let resp = client
        .get(&sub_url)
        .header("accept", "application/json")
        .bearer_auth(api_key)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let sub_body: Value = resp.json().await.ok()?;
    let fetched_usage = if sub_body.get("balance").and_then(Value::as_f64).is_none() {
        let now = Utc::now();
        let start = (now - chrono::Duration::days(90)).format("%Y-%m-%d");
        let end = (now + chrono::Duration::days(1)).format("%Y-%m-%d");
        let usage_url = format!("{root}/dashboard/billing/usage?start_date={start}&end_date={end}");
        match client
            .get(&usage_url)
            .header("accept", "application/json")
            .bearer_auth(api_key)
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
            _ => None,
        }
    } else {
        None
    };
    parse_new_api_subscription(provider_id, &sub_body, fetched_usage.as_ref())
}

async fn try_generic_balance(
    client: &reqwest::Client,
    root: &str,
    api_key: &str,
    provider_id: &str,
) -> Option<ProviderQuota> {
    let url = format!("{root}/v1/balance");
    let resp = client
        .get(&url)
        .header("accept", "application/json")
        .bearer_auth(api_key)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: Value = resp.json().await.ok()?;
    let data = body.get("data").unwrap_or(&body);
    let balance = as_f64(
        data.get("balance")
            .or_else(|| data.get("remaining"))
            .or_else(|| data.get("available_balance")),
    )?;
    Some(ProviderQuota {
        provider_id: provider_id.to_owned(),
        status: "ok".into(),
        plan_label: data
            .get("planName")
            .or_else(|| data.get("plan_name"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        balance: Some(balance),
        limit: as_f64(data.get("limit").or_else(|| data.get("total"))),
        unit: Some(
            data.get("unit")
                .and_then(Value::as_str)
                .unwrap_or("USD")
                .to_owned(),
        ),
        windows: Vec::new(),
        message: None,
    })
}

fn relay_root_candidates(base_url: &str) -> Option<Vec<String>> {
    let mut url = Url::parse(base_url).ok()?;
    url.set_query(None);
    url.set_fragment(None);
    let path = url.path().trim_end_matches('/').to_owned();
    let stripped = path
        .strip_suffix("/chat/completions")
        .or_else(|| path.strip_suffix("/responses"))
        .or_else(|| path.strip_suffix("/messages"))
        .unwrap_or(&path)
        .trim_end_matches('/');
    let without_v1 = stripped
        .strip_suffix("/v1")
        .unwrap_or(stripped)
        .trim_end_matches('/');

    let mut out = Vec::new();
    let mut push_path = |p: &str| {
        let mut u = url.clone();
        u.set_path(p);
        let s = u.to_string().trim_end_matches('/').to_owned();
        if !out.contains(&s) {
            out.push(s);
        }
    };
    if !without_v1.is_empty() {
        push_path(without_v1);
    }
    push_path("");
    Some(out)
}

fn extract_chatgpt_account_id(access_token: &str) -> Option<String> {
    let payload_b64 = access_token.split('.').nth(1)?;
    let decoded = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    let payload: Value = serde_json::from_slice(&decoded).ok()?;
    payload
        .get("https://api.openai.com/auth")
        .and_then(|auth| auth.get("chatgpt_account_id"))
        .and_then(Value::as_str)
        .or_else(|| payload.get("chatgpt_account_id").and_then(Value::as_str))
        .map(str::to_owned)
}

fn codex_plan_label(plan: Option<&str>) -> Option<String> {
    let raw = plan?.trim();
    if raw.is_empty() {
        return None;
    }
    let mapped = match raw.to_ascii_lowercase().as_str() {
        "plus" => "ChatGPT Plus",
        "pro" => "ChatGPT Pro",
        "team" => "ChatGPT Team",
        "business" => "ChatGPT Business",
        "enterprise" => "ChatGPT Enterprise",
        "free" => "ChatGPT Free",
        "go" => "ChatGPT Go",
        _ => return Some(raw.to_owned()),
    };
    Some(mapped.to_owned())
}

fn claude_plan_label(plan: Option<&str>) -> Option<String> {
    let raw = plan?.trim();
    if raw.is_empty() {
        return None;
    }
    let mapped = match raw.to_ascii_lowercase().as_str() {
        "max" => "Claude Max",
        "pro" => "Claude Pro",
        "team" => "Claude Team",
        "enterprise" => "Claude Enterprise",
        _ => return Some(raw.to_owned()),
    };
    Some(mapped.to_owned())
}

pub(crate) fn parse_codex_official_usage(
    provider_id: &str,
    body: &Value,
    now_ms: i64,
) -> ProviderQuota {
    let rate_limit = body
        .get("rate_limit")
        .or_else(|| body.get("rateLimit"))
        .unwrap_or(body);
    let primary = rate_limit
        .get("primary_window")
        .or_else(|| rate_limit.get("primaryWindow"));
    let secondary = rate_limit
        .get("secondary_window")
        .or_else(|| rate_limit.get("secondaryWindow"));

    let mut windows = Vec::new();
    if secondary.is_some_and(|v| !v.is_null()) {
        if let Some(p) = primary.and_then(|v| parse_codex_window("5h", v, now_ms)) {
            windows.push(p);
        }
        if let Some(s) = secondary.and_then(|v| parse_codex_window("weekly", v, now_ms)) {
            windows.push(s);
        }
    } else if let Some(p) = primary {
        let window_secs = p
            .get("limit_window_seconds")
            .or_else(|| p.get("limitWindowSeconds"))
            .and_then(Value::as_i64)
            .unwrap_or(604_800);
        let label = if window_secs <= 21_600 {
            "5h"
        } else {
            "weekly"
        };
        if let Some(w) = parse_codex_window(label, p, now_ms) {
            windows.push(w);
        }
    }

    let plan_label = codex_plan_label(
        body.get("plan_type")
            .or_else(|| body.get("planType"))
            .and_then(Value::as_str),
    );

    ProviderQuota {
        provider_id: provider_id.to_owned(),
        status: "ok".into(),
        plan_label,
        balance: None,
        limit: None,
        unit: None,
        windows,
        message: None,
    }
}

fn parse_codex_window(label: &str, window: &Value, now_ms: i64) -> Option<QuotaWindow> {
    if window.is_null() {
        return None;
    }
    let used = as_f64(
        window
            .get("used_percent")
            .or_else(|| window.get("usedPercent")),
    );
    let remaining = as_f64(
        window
            .get("remaining_percent")
            .or_else(|| window.get("remainingPercent")),
    );
    let (used_percent, remaining_percent) = match (used, remaining) {
        (Some(u), _) => {
            let clamped = u.clamp(0.0, 100.0);
            (clamped, (100.0 - clamped).clamp(0.0, 100.0))
        }
        (None, Some(r)) => {
            let clamped = r.clamp(0.0, 100.0);
            ((100.0 - clamped).clamp(0.0, 100.0), clamped)
        }
        (None, None) => return None,
    };

    let reset_at = parse_reset_timestamp(
        window.get("reset_at").or_else(|| window.get("resetAt")),
        window
            .get("reset_after_seconds")
            .or_else(|| window.get("resetAfterSeconds")),
        now_ms,
    );

    Some(QuotaWindow {
        label: label.to_owned(),
        used_percent,
        remaining_percent,
        reset_at,
    })
}

pub(crate) fn parse_claude_official_usage(
    provider_id: &str,
    subscription_type: Option<&str>,
    body: &Value,
) -> ProviderQuota {
    let mut windows = Vec::new();
    for (key, label) in [("five_hour", "5h"), ("seven_day", "weekly")] {
        if let Some(w) = body.get(key).and_then(|v| parse_claude_window(label, v)) {
            windows.push(w);
        }
    }
    ProviderQuota {
        provider_id: provider_id.to_owned(),
        status: "ok".into(),
        plan_label: claude_plan_label(subscription_type),
        balance: None,
        limit: None,
        unit: None,
        windows,
        message: None,
    }
}

fn parse_claude_window(label: &str, window: &Value) -> Option<QuotaWindow> {
    let used = as_f64(window.get("utilization"))?.clamp(0.0, 100.0);
    let reset_at = window
        .get("resets_at")
        .or_else(|| window.get("reset_at"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some(QuotaWindow {
        label: label.to_owned(),
        used_percent: used,
        remaining_percent: (100.0 - used).clamp(0.0, 100.0),
        reset_at,
    })
}

pub(crate) fn parse_sub2api_usage(provider_id: &str, body: &Value) -> Option<ProviderQuota> {
    if body.get("isValid").and_then(Value::as_bool) == Some(false) {
        return Some(ProviderQuota::error(
            provider_id,
            "error",
            "API Key 无效或已过期",
        ));
    }
    let balance = as_f64(body.get("remaining").or_else(|| body.get("balance")));
    let plan_name = body
        .get("planName")
        .or_else(|| body.get("plan_name"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let unit = body
        .get("unit")
        .and_then(Value::as_str)
        .unwrap_or("USD")
        .to_owned();

    let mut windows = Vec::new();
    let sub = body.get("subscription").or_else(|| body.get("quota"));
    if let Some(sub_obj) = sub.and_then(Value::as_object) {
        for (key, label) in [
            ("five_hour", "5h"),
            ("fiveHour", "5h"),
            ("daily", "daily"),
            ("weekly", "weekly"),
            ("monthly", "monthly"),
        ] {
            if let Some(w) = sub_obj.get(key) {
                if let Some(parsed) = parse_relay_window(label, w) {
                    windows.push(parsed);
                }
            }
        }
    }

    if balance.is_none() && plan_name.is_none() && windows.is_empty() {
        return None;
    }

    let limit = sub.and_then(|s| as_f64(s.get("limit").or_else(|| s.get("total"))));
    Some(ProviderQuota {
        provider_id: provider_id.to_owned(),
        status: "ok".into(),
        plan_label: plan_name,
        balance,
        limit,
        unit: Some(unit),
        windows,
        message: None,
    })
}

fn parse_relay_window(label: &str, value: &Value) -> Option<QuotaWindow> {
    let used = as_f64(value.get("used"));
    let limit = as_f64(value.get("limit"));
    let used_percent = if let Some(p) = as_f64(
        value
            .get("used_percent")
            .or_else(|| value.get("utilization")),
    ) {
        p.clamp(0.0, 100.0)
    } else if let (Some(u), Some(l)) = (used, limit) {
        if l > 0.0 {
            ((u / l) * 100.0).clamp(0.0, 100.0)
        } else {
            return None;
        }
    } else {
        return None;
    };
    Some(QuotaWindow {
        label: label.to_owned(),
        used_percent,
        remaining_percent: (100.0 - used_percent).clamp(0.0, 100.0),
        reset_at: value
            .get("reset_at")
            .or_else(|| value.get("resets_at"))
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

pub(crate) fn parse_new_api_subscription(
    provider_id: &str,
    sub: &Value,
    usage: Option<&Value>,
) -> Option<ProviderQuota> {
    let hard_limit = as_f64(
        sub.get("hard_limit_usd")
            .or_else(|| sub.get("system_hard_limit_usd")),
    );
    let direct_balance = as_f64(sub.get("balance"));
    let computed_balance = match (direct_balance, hard_limit, usage) {
        (Some(b), _, _) => Some(b),
        (None, Some(limit), Some(u)) => {
            as_f64(u.get("total_usage")).map(|cents| (limit - cents / 100.0).max(0.0))
        }
        (None, Some(limit), None) => Some(limit),
        _ => None,
    };
    computed_balance?;
    Some(ProviderQuota {
        provider_id: provider_id.to_owned(),
        status: "ok".into(),
        plan_label: None,
        balance: computed_balance,
        limit: hard_limit,
        unit: Some("USD".into()),
        windows: Vec::new(),
        message: None,
    })
}

fn parse_reset_timestamp(
    reset_at: Option<&Value>,
    reset_after_secs: Option<&Value>,
    now_ms: i64,
) -> Option<String> {
    if let Some(v) = reset_at {
        if let Some(s) = v.as_str() {
            return Some(s.to_owned());
        }
        if let Some(n) = as_f64(Some(v)) {
            let ms = if n > 10_000_000_000.0 {
                n as i64
            } else {
                (n * 1000.0) as i64
            };
            return DateTime::<Utc>::from_timestamp_millis(ms).map(|dt| dt.to_rfc3339());
        }
    }
    if let Some(secs) = as_f64(reset_after_secs) {
        let ms = now_ms + (secs * 1000.0) as i64;
        return DateTime::<Utc>::from_timestamp_millis(ms).map(|dt| dt.to_rfc3339());
    }
    None
}

fn as_f64(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_official_usage_extracts_five_hour_and_weekly_windows() {
        let body = json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": { "used_percent": 52, "reset_at": 1_800_000_000 },
                "secondary_window": { "used_percent": 18, "reset_at": 1_800_500_000 }
            }
        });
        let quota = parse_codex_official_usage("official", &body, 1_799_990_000_000);
        assert_eq!(quota.status, "ok");
        assert_eq!(quota.plan_label.as_deref(), Some("ChatGPT Plus"));
        assert_eq!(quota.windows.len(), 2);
        assert_eq!(quota.windows[0].label, "5h");
        assert_eq!(quota.windows[0].used_percent, 52.0);
        assert_eq!(quota.windows[0].remaining_percent, 48.0);
        assert_eq!(quota.windows[1].label, "weekly");
        assert_eq!(quota.windows[1].used_percent, 18.0);
        assert_eq!(quota.windows[1].remaining_percent, 82.0);
    }

    #[test]
    fn claude_official_usage_extracts_five_hour_and_weekly_windows() {
        let body = json!({
            "five_hour": { "utilization": 33.0, "resets_at": "2026-12-04T07:00:00Z" },
            "seven_day": { "utilization": 13.0, "resets_at": "2026-12-10T00:00:00Z" }
        });
        let quota = parse_claude_official_usage("official", Some("max"), &body);
        assert_eq!(quota.status, "ok");
        assert_eq!(quota.plan_label.as_deref(), Some("Claude Max"));
        assert_eq!(quota.windows.len(), 2);
        assert_eq!(quota.windows[0].label, "5h");
        assert_eq!(quota.windows[0].remaining_percent, 67.0);
        assert_eq!(quota.windows[1].label, "weekly");
        assert_eq!(quota.windows[1].remaining_percent, 87.0);
    }

    #[test]
    fn sub2api_usage_extracts_balance_and_windows() {
        let body = json!({
            "isValid": true,
            "planName": "Pro Group",
            "remaining": 42.5,
            "unit": "USD",
            "subscription": {
                "weekly": { "used": 25.0, "limit": 100.0 }
            }
        });
        let quota = parse_sub2api_usage("p1", &body).unwrap();
        assert_eq!(quota.status, "ok");
        assert_eq!(quota.plan_label.as_deref(), Some("Pro Group"));
        assert_eq!(quota.balance, Some(42.5));
        assert_eq!(quota.unit.as_deref(), Some("USD"));
        assert_eq!(quota.windows.len(), 1);
        assert_eq!(quota.windows[0].label, "weekly");
        assert_eq!(quota.windows[0].used_percent, 25.0);
    }

    #[test]
    fn new_api_subscription_extracts_balance_and_limit() {
        let sub = json!({
            "object": "billing_subscription",
            "hard_limit_usd": 100.0,
            "balance": 23.8
        });
        let quota = parse_new_api_subscription("p2", &sub, None).unwrap();
        assert_eq!(quota.status, "ok");
        assert_eq!(quota.balance, Some(23.8));
        assert_eq!(quota.limit, Some(100.0));
        assert_eq!(quota.unit.as_deref(), Some("USD"));
    }

    #[test]
    fn relay_root_candidates_strips_v1_and_endpoint_suffixes() {
        let roots = relay_root_candidates("https://queryone.casa/sub/v1/responses").unwrap();
        assert_eq!(
            roots,
            vec![
                "https://queryone.casa/sub".to_string(),
                "https://queryone.casa".to_string()
            ]
        );
    }

    #[test]
    fn projects_plugin_resource_percent_metrics_and_plan_into_agent_quota_windows() {
        use crate::plugin::{
            PluginDescriptor, PluginResourceDescriptor, PluginResourceView, ResourceMetric,
            ResourceState,
        };

        let reset_ms = 1_800_000_000_000_i64;
        let plugin = PluginDescriptor {
            id: "dev.cursorbyok.examples.codex-auth".into(),
            name: "Codex".into(),
            version: "0.1.8".into(),
            author: None,
            icon: String::new(),
            providers: Vec::new(),
            resources: vec![PluginResourceDescriptor {
                resource_type: "account".into(),
                display_name: json!("Account"),
                add: Vec::new(),
                import: None,
                actions: Vec::new(),
                can_refresh: true,
                can_remove: true,
                resources: vec![PluginResourceView {
                    id: "res-1".into(),
                    state: ResourceState::Ready,
                    display_name: "dev@example.com".into(),
                    description: json!("PLUS"),
                    metrics: vec![
                        ResourceMetric {
                            id: "five-hour".into(),
                            label: json!({"en-US": "5-hour window", "zh-CN": "5 小时窗口"}),
                            unit: "percent".into(),
                            value: 74.0,
                            reset_at_ms: Some(reset_ms),
                        },
                        ResourceMetric {
                            id: "weekly".into(),
                            label: json!({"en-US": "Weekly quota", "zh-CN": "周额度"}),
                            unit: "percent".into(),
                            value: 88.0,
                            reset_at_ms: None,
                        },
                        ResourceMetric {
                            id: "reset-credits".into(),
                            label: json!("Reset cards"),
                            unit: "count".into(),
                            value: 2.0,
                            reset_at_ms: None,
                        },
                    ],
                    created_at_ms: 0,
                }],
            }],
        };

        let quota =
            plugin_provider_quota("plugin:dev.cursorbyok.examples.codex-auth", Some(&plugin));
        assert_eq!(quota.status, "ok");
        assert_eq!(quota.plan_label.as_deref(), Some("PLUS"));
        assert_eq!(quota.windows.len(), 2);
        assert_eq!(quota.windows[0].label, "5h");
        assert_eq!(quota.windows[0].remaining_percent, 74.0);
        assert_eq!(quota.windows[0].used_percent, 26.0);
        assert!(quota.windows[0].reset_at.is_some());
        assert_eq!(quota.windows[1].label, "weekly");
        assert_eq!(quota.windows[1].remaining_percent, 88.0);
    }
}
