//! Builds T3-compatible Android FCM payloads and delivers them directly via FCM HTTP v1.
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::Client;
use ring::{
    rand::SystemRandom,
    signature::{RsaKeyPair, RSA_PKCS1_SHA256},
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use super::{
    aggregate::{aggregate_expires_at, AggregateState, Phase},
    alerts::AlertMessage,
};

const MAX_FCM_DATA_BYTES: usize = 3800;
const TOKEN_TTL: Duration = Duration::from_secs(50 * 60);
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Deserialize)]
pub struct FcmServiceAccount {
    pub project_id: String,
    pub client_email: String,
    pub private_key: String,
}

struct CachedToken {
    value: String,
    expires: Instant,
}

#[derive(Clone)]
pub(crate) struct FcmClient {
    account: FcmServiceAccount,
    key: Arc<RsaKeyPair>,
    http: Client,
    token_url: String,
    send_url: String,
    cached: Arc<Mutex<Option<CachedToken>>>,
}

#[derive(Debug)]
pub(crate) struct FcmSendResult {
    pub ok: bool,
    pub unregistered: bool,
}

impl FcmClient {
    pub(crate) fn from_service_account(
        account: FcmServiceAccount,
        token_url_override: Option<String>,
        send_url_override: Option<String>,
    ) -> Result<Self, String> {
        let parsed = pem::parse(&account.private_key)
            .map_err(|err| format!("invalid FCM service account PEM: {err}"))?;
        let key = RsaKeyPair::from_pkcs8(parsed.contents())
            .map_err(|_| "invalid FCM service account PKCS#8 RSA key".to_owned())?;
        let http = Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(HTTP_TIMEOUT)
            .build()
            .map_err(|err| format!("failed to construct FCM HTTP client: {err}"))?;
        let send_url = send_url_override.unwrap_or_else(|| {
            format!(
                "https://fcm.googleapis.com/v1/projects/{}/messages:send",
                url::form_urlencoded::byte_serialize(account.project_id.as_bytes())
                    .collect::<String>()
            )
        });
        let token_url =
            token_url_override.unwrap_or_else(|| "https://oauth2.googleapis.com/token".to_owned());
        Ok(Self {
            account,
            key: Arc::new(key),
            http,
            token_url,
            send_url,
            cached: Arc::new(Mutex::new(None)),
        })
    }

    fn sign_assertion(&self, now_secs: u64) -> Result<String, String> {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
        let claims = json!({
            "iss": self.account.client_email,
            "scope": "https://www.googleapis.com/auth/firebase.messaging",
            "aud": "https://oauth2.googleapis.com/token",
            "iat": now_secs,
            "exp": now_secs + 3600,
        });
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        let signing_input = format!("{header}.{payload}");
        let rng = SystemRandom::new();
        let mut sig = vec![0u8; self.key.public().modulus_len()];
        self.key
            .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut sig)
            .map_err(|_| "failed to sign FCM OAuth2 JWT".to_owned())?;
        Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig)))
    }

    async fn access_token(&self) -> Result<String, String> {
        let mut guard = self.cached.lock().await;
        if let Some(existing) = guard.as_ref() {
            if existing.expires > Instant::now() {
                return Ok(existing.value.clone());
            }
        }
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let assertion = self.sign_assertion(now_secs)?;
        let resp = self
            .http
            .post(&self.token_url)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", assertion.as_str()),
            ])
            .send()
            .await
            .map_err(|err| format!("FCM OAuth2 request failed: {err}"))?;
        if !resp.status().is_success() {
            return Err(format!("FCM OAuth2 rejected with {}", resp.status()));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|err| format!("invalid FCM OAuth2 JSON: {err}"))?;
        let token = body["access_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "missing access_token in FCM OAuth2 response".to_owned())?
            .to_owned();
        *guard = Some(CachedToken {
            value: token.clone(),
            expires: Instant::now() + TOKEN_TTL,
        });
        Ok(token)
    }

    pub(crate) async fn send(
        &self,
        device_token: &str,
        package_name: Option<&str>,
        data: &BTreeMap<String, String>,
        has_alert: bool,
    ) -> Result<FcmSendResult, String> {
        let access_token = self.access_token().await?;
        let mut android = json!({
            "priority": "HIGH",
            "ttl": "300s",
        });
        if !has_alert {
            android["collapse_key"] = json!("queryone-agent-activity");
        }
        if let Some(pkg) = package_name {
            android["restricted_package_name"] = json!(pkg);
        }
        let resp = self
            .http
            .post(&self.send_url)
            .bearer_auth(access_token)
            .json(&json!({
                "message": {
                    "token": device_token,
                    "data": data,
                    "android": android,
                }
            }))
            .send()
            .await
            .map_err(|err| format!("FCM send failed: {err}"))?;
        if resp.status().is_success() {
            return Ok(FcmSendResult {
                ok: true,
                unregistered: false,
            });
        }
        if resp.status().as_u16() == 401 {
            *self.cached.lock().await = None;
        }
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        let unregistered = body["error"]["details"].as_array().is_some_and(|details| {
            details
                .iter()
                .any(|item| item["errorCode"].as_str() == Some("UNREGISTERED"))
        });
        Ok(FcmSendResult {
            ok: false,
            unregistered,
        })
    }
}

/// Computes T3-compatible recipient hash so FCM never learns the raw account identity.
pub(crate) fn user_hash(account_hex: &str, device_id: &str) -> String {
    hex::encode(Sha256::digest(
        format!("{account_hex}:{device_id}").as_bytes(),
    ))
}

/// Builds the exact `Map<String, String>` expected by Android `AgentNotifications.kt`.
pub(crate) fn build_android_payload(
    account_hex: &str,
    device_id: &str,
    aggregate: Option<&AggregateState>,
    alert: Option<&AlertMessage>,
    now_ms: i64,
) -> BTreeMap<String, String> {
    let mut data = BTreeMap::new();
    data.insert("t3_kind".into(), "agent_activity".into());
    data.insert("device_id".into(), device_id.to_owned());
    data.insert("user_hash".into(), user_hash(account_hex, device_id));
    data.insert("updated_at".into(), now_ms.to_string());

    let mut rows = aggregate
        .map(|agg| agg.activities.clone())
        .unwrap_or_default();
    rows.sort_by_key(|row| row.phase.priority());

    let active_count = aggregate.map_or(0, |agg| agg.active_count);
    let attention_count = rows.iter().filter(|r| r.phase.priority() == 0).count();
    let failed = rows.iter().any(|r| r.phase == Phase::Failed);
    let hero = rows.first();
    let title = if active_count > 0 {
        let base = format!(
            "{active_count} active agent{}",
            if active_count == 1 { "" } else { "s" }
        );
        if attention_count > 0 {
            format!(
                "{base} · {attention_count} need{} attention",
                if attention_count == 1 { "s" } else { "" }
            )
        } else {
            base
        }
    } else if failed {
        "Agent work failed".to_owned()
    } else {
        "Agent work completed".to_owned()
    };

    let clean = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let expires_at = aggregate.map_or(0, aggregate_expires_at);

    data.insert("active".into(), (active_count > 0).to_string());
    data.insert(
        "activity_chip".into(),
        if active_count > 0 {
            if attention_count > 0 {
                "Review".into()
            } else {
                "Active".into()
            }
        } else {
            String::new()
        },
    );
    data.insert("activity_title".into(), title);
    data.insert(
        "activity_phase".into(),
        hero.map_or_else(String::new, |r| r.phase.as_str().to_owned()),
    );
    data.insert("activity_active_count".into(), active_count.to_string());
    data.insert(
        "activity_attention_count".into(),
        attention_count.to_string(),
    );
    data.insert(
        "activity_body".into(),
        hero.map_or_else(String::new, |r| {
            format!(
                "{}: {} · {}",
                r.status,
                clean(&r.thread_title),
                clean(&r.project_title)
            )
        }),
    );
    for (index, row) in rows.iter().take(5).enumerate() {
        data.insert(
            format!("activity_line_{index}"),
            format!(
                "{}\t{}\t{}",
                row.status,
                clean(&row.thread_title),
                clean(&row.project_title)
            ),
        );
    }
    data.insert(
        "activity_path".into(),
        hero.map_or_else(|| "/".to_owned(), |r| r.deep_link.clone()),
    );
    data.insert("activity_expires_at".into(), expires_at.to_string());

    if let Some(alert) = alert {
        let digest = hex::encode(Sha256::digest(alert.alert_id_seed.as_bytes()));
        data.insert("alert_id".into(), digest);
        if let Some(group) = &alert.alert_group {
            data.insert("alert_group".into(), group.clone());
        }
        data.insert("alert_title".into(), alert.title.clone());
        data.insert("alert_body".into(), alert.body.clone());
        data.insert("alert_path".into(), alert.deep_link.clone());
    }

    fit_fcm_data(data)
}

/// Trims text values so Unicode and grouped alerts always stay within FCM's 4 KB limit.
pub(crate) fn fit_fcm_data(mut data: BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut text_keys: Vec<String> = data
        .keys()
        .filter(|k| {
            k.ends_with("_body") || k.ends_with("_title") || k.starts_with("activity_line_")
        })
        .cloned()
        .collect();

    while serde_json::to_string(&data).map(|s| s.len()).unwrap_or(0) > MAX_FCM_DATA_BYTES {
        text_keys.sort_by_key(|k| std::cmp::Reverse(data.get(k).map_or(0, String::len)));
        let Some(key) = text_keys.first().cloned() else {
            break;
        };
        let value = data.get(&key).cloned().unwrap_or_default();
        if value.chars().count() <= 8 {
            text_keys.retain(|k| k != &key);
            continue;
        }
        if key.starts_with("activity_line_") {
            let mut parts: Vec<String> = value.split('\t').map(str::to_owned).collect();
            let target_idx = if parts.len() == 3 {
                if parts[1].len() > parts[2].len() {
                    1
                } else {
                    2
                }
            } else {
                0
            };
            let chars: Vec<char> = parts[target_idx].chars().collect();
            if chars.len() <= 5 {
                text_keys.retain(|k| k != &key);
                continue;
            }
            let keep = (chars.len() * 4) / 5;
            let trimmed: String = chars.into_iter().take(keep).collect();
            parts[target_idx] = format!("{}…", trimmed.trim_end());
            data.insert(key, parts.join("\t"));
        } else {
            let chars: Vec<char> = value.chars().collect();
            if chars.len() <= 5 {
                text_keys.retain(|k| k != &key);
                continue;
            }
            let keep = (chars.len() * 4) / 5;
            let trimmed: String = chars.into_iter().take(keep).collect();
            data.insert(key, format!("{}…", trimmed.trim_end()));
        }
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_activity::aggregate::AggregateRow;

    #[test]
    fn fit_fcm_data_trims_oversized_multibyte_payloads_under_3800_bytes() {
        let mut data = BTreeMap::new();
        for i in 0..5 {
            data.insert(
                format!("activity_line_{i}"),
                format!(
                    "Working\t{}\t{}",
                    "中文标题".repeat(80),
                    "项目名".repeat(40)
                ),
            );
        }
        let fitted = fit_fcm_data(data);
        let bytes = serde_json::to_string(&fitted).unwrap().len();
        assert!(bytes <= MAX_FCM_DATA_BYTES, "got {bytes} bytes");
    }

    #[test]
    fn build_android_payload_matches_t3_kotlin_keys_and_hashes_user() {
        let agg = AggregateState {
            title: "QueryOne".into(),
            subtitle: "Agent work in progress".into(),
            active_count: 1,
            updated_at_ms: 1_800_000_000_000,
            activities: vec![AggregateRow {
                environment_id: "m1".into(),
                thread_id: "t1".into(),
                project_title: "cursor-byok".into(),
                thread_title: "Fix mobile build".into(),
                model_title: "Codex".into(),
                phase: Phase::WaitingForApproval,
                status: "Approval".into(),
                updated_at_ms: 1_800_000_000_000,
                deep_link: "/m/m1/s/t1".into(),
            }],
        };
        let payload =
            build_android_payload("acct-hex", "dev-1", Some(&agg), None, 1_800_000_001_000);
        assert_eq!(payload["t3_kind"], "agent_activity");
        assert_eq!(payload["active"], "true");
        assert_eq!(payload["activity_phase"], "waiting_for_approval");
        assert_eq!(
            payload["activity_line_0"],
            "Approval\tFix mobile build\tcursor-byok"
        );
        assert_eq!(payload["user_hash"], user_hash("acct-hex", "dev-1"));
        assert!(!payload.values().any(|v| v.contains("acct-hex")));
    }
}
