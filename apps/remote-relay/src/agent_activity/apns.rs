//! Builds T3-compatible APNs HTTP/2 requests for iOS alerts and Dynamic Island Live Activities.
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::Client;
use ring::{
    rand::SystemRandom,
    signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING},
};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use super::{
    aggregate::{
        aggregate_expires_at, truncate_text, AggregateState, Phase, MAX_SUMMARY_TEXT_LENGTH,
    },
    alerts::AlertMessage,
};

const LIVE_ACTIVITY_NAME: &str = "AgentActivity";
const STALE_AFTER_SECONDS: i64 = 10 * 60;
const DISMISS_AFTER_SECONDS: i64 = 5 * 60;
const CONTENTLESS_DISMISS_AFTER_SECONDS: i64 = 15;
const MAX_LIVE_ACTIVITY_PAYLOAD_BYTES: usize = 4096;
const MIN_FITTED_TEXT_LENGTH: usize = 8;
const JWT_TTL: Duration = Duration::from_secs(50 * 60);
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) const MIN_LIVE_ACTIVITY_UPDATE_INTERVAL_MS: i64 = 15_000;
pub(crate) const FRESHLY_ARMED_GRACE_MS: i64 = 2 * 60 * 1_000;

#[derive(Clone)]
pub(crate) struct ApnsConfig {
    pub key_id: String,
    pub team_id: String,
    pub default_bundle_id: String,
    pub default_sandbox: bool,
    pub key_pem: String,
    pub host_override: Option<String>,
}

struct CachedJwt {
    token: String,
    expires: Instant,
}

#[derive(Clone)]
pub(crate) struct ApnsClient {
    config: ApnsConfig,
    key: Arc<EcdsaKeyPair>,
    http: Client,
    cached: Arc<Mutex<Option<CachedJwt>>>,
}

#[derive(Debug)]
pub(crate) struct ApnsResult {
    pub ok: bool,
    pub invalid_token: bool,
}

pub(crate) struct LiveActivityRequest<'a> {
    pub device_token: &'a str,
    pub bundle_id: Option<&'a str>,
    pub sandbox: Option<bool>,
    pub event: &'a str,
    pub state: Option<&'a AggregateState>,
    pub alert: Option<&'a AlertMessage>,
    pub now_secs: i64,
}

impl ApnsClient {
    pub(crate) fn new(config: ApnsConfig) -> Result<Self, String> {
        let parsed =
            pem::parse(&config.key_pem).map_err(|err| format!("invalid APNs .p8 PEM: {err}"))?;
        let rng = SystemRandom::new();
        let key =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, parsed.contents(), &rng)
                .map_err(|_| "invalid APNs .p8 P-256 PKCS#8 private key".to_owned())?;
        let http = Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(HTTP_TIMEOUT)
            .build()
            .map_err(|err| format!("failed to build APNs HTTP/2 client: {err}"))?;
        Ok(Self {
            config,
            key: Arc::new(key),
            http,
            cached: Arc::new(Mutex::new(None)),
        })
    }

    async fn provider_jwt(&self) -> Result<String, String> {
        let mut guard = self.cached.lock().await;
        if let Some(existing) = guard.as_ref() {
            if existing.expires > Instant::now() {
                return Ok(existing.token.clone());
            }
        }
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let header = URL_SAFE_NO_PAD.encode(
            json!({
                "alg": "ES256",
                "kid": self.config.key_id,
            })
            .to_string(),
        );
        let claims = URL_SAFE_NO_PAD.encode(
            json!({
                "iss": self.config.team_id,
                "iat": now_secs,
            })
            .to_string(),
        );
        let input = format!("{header}.{claims}");
        let rng = SystemRandom::new();
        let sig = self
            .key
            .sign(&rng, input.as_bytes())
            .map_err(|_| "failed to sign APNs ES256 JWT".to_owned())?;
        let token = format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()));
        *guard = Some(CachedJwt {
            token: token.clone(),
            expires: Instant::now() + JWT_TTL,
        });
        Ok(token)
    }

    fn host(&self, sandbox: Option<bool>) -> &str {
        if let Some(override_host) = &self.config.host_override {
            return override_host;
        }
        if sandbox.unwrap_or(self.config.default_sandbox) {
            "https://api.sandbox.push.apple.com"
        } else {
            "https://api.push.apple.com"
        }
    }

    pub(crate) async fn send_live_activity(
        &self,
        req: LiveActivityRequest<'_>,
    ) -> Result<ApnsResult, String> {
        let jwt = self.provider_jwt().await?;
        let payload = fit_live_activity_payload(req.event, req.state, req.alert, req.now_secs);
        let priority = if req.event == "update" && req.alert.is_none() {
            "5"
        } else {
            "10"
        };
        let topic = format!(
            "{}.push-type.liveactivity",
            req.bundle_id.unwrap_or(&self.config.default_bundle_id)
        );
        self.post_apns(
            req.device_token,
            req.sandbox,
            &jwt,
            "liveactivity",
            &topic,
            priority,
            &payload,
        )
        .await
    }

    pub(crate) async fn send_alert(
        &self,
        device_token: &str,
        bundle_id: Option<&str>,
        sandbox: Option<bool>,
        alert: &AlertMessage,
    ) -> Result<ApnsResult, String> {
        let jwt = self.provider_jwt().await?;
        let topic = bundle_id.unwrap_or(&self.config.default_bundle_id);
        let payload = json!({
            "aps": {
                "alert": {
                    "title": alert.title,
                    "body": alert.body,
                },
                "sound": "default",
                "thread-id": alert.alert_group.as_deref().unwrap_or("queryone-agent-alerts"),
            },
            "deepLink": alert.deep_link,
        });
        self.post_apns(device_token, sandbox, &jwt, "alert", topic, "10", &payload)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn post_apns(
        &self,
        device_token: &str,
        sandbox: Option<bool>,
        jwt: &str,
        push_type: &str,
        topic: &str,
        priority: &str,
        payload: &Value,
    ) -> Result<ApnsResult, String> {
        let url = format!("{}/3/device/{device_token}", self.host(sandbox));
        let resp = self
            .http
            .post(url)
            .header("authorization", format!("bearer {jwt}"))
            .header("apns-push-type", push_type)
            .header("apns-topic", topic)
            .header("apns-priority", priority)
            .json(payload)
            .send()
            .await
            .map_err(|err| format!("APNs {push_type} send failed: {err}"))?;
        let status = resp.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(ApnsResult {
                ok: true,
                invalid_token: false,
            });
        }
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        let reason = body["reason"].as_str().unwrap_or_default();
        let invalid_token = status == 410
            || (status == 400
                && matches!(
                    reason,
                    "BadDeviceToken" | "DeviceTokenNotForTopic" | "Unregistered"
                ));
        Ok(ApnsResult {
            ok: false,
            invalid_token,
        })
    }
}

fn stale_date_secs(state: &AggregateState, now_secs: i64) -> i64 {
    let stale_at = now_secs + STALE_AFTER_SECONDS;
    if state
        .activities
        .iter()
        .any(|row| matches!(row.phase, Phase::Running | Phase::Starting))
    {
        return stale_at;
    }
    let expires_secs = aggregate_expires_at(state) / 1_000;
    expires_secs.max(stale_at)
}

fn build_live_activity_payload(
    event: &str,
    state: Option<&AggregateState>,
    alert: Option<&AlertMessage>,
    now_secs: i64,
) -> Value {
    let mut aps = json!({
        "timestamp": now_secs,
        "event": event,
    });
    if let Some(state) = state {
        aps["content-state"] = json!({
            "name": LIVE_ACTIVITY_NAME,
            "props": serde_json::to_string(state).unwrap_or_default(),
        });
    }
    if let Some(alert) = alert {
        aps["alert"] = json!({
            "title": alert.title,
            "body": alert.body,
            "sound": "default",
        });
    }
    if event == "end" {
        aps["dismissal-date"] = json!(
            now_secs
                + if state.is_some() {
                    DISMISS_AFTER_SECONDS
                } else {
                    CONTENTLESS_DISMISS_AFTER_SECONDS
                }
        );
    } else if let Some(state) = state {
        aps["stale-date"] = json!(stale_date_secs(state, now_secs));
    }
    json!({ "aps": aps })
}

/// Keeps multibyte Live Activity JSON strictly under Apple's 4096-byte payload limit.
pub(crate) fn fit_live_activity_payload(
    event: &str,
    state: Option<&AggregateState>,
    alert: Option<&AlertMessage>,
    now_secs: i64,
) -> Value {
    let mut payload = build_live_activity_payload(event, state, alert, now_secs);
    let Some(base_state) = state else {
        return payload;
    };
    let mut row_count = base_state.activities.len();
    let mut max_text = MAX_SUMMARY_TEXT_LENGTH;
    while payload.to_string().len() > MAX_LIVE_ACTIVITY_PAYLOAD_BYTES
        && (row_count > 0 || max_text > MIN_FITTED_TEXT_LENGTH)
    {
        if max_text > MIN_FITTED_TEXT_LENGTH {
            max_text = (max_text * 4) / 5;
        } else {
            row_count -= 1;
            max_text = MAX_SUMMARY_TEXT_LENGTH;
        }
        let mut trimmed_state = base_state.clone();
        trimmed_state.activities.truncate(row_count);
        for row in &mut trimmed_state.activities {
            row.project_title = truncate_text(&row.project_title, max_text);
            row.thread_title = truncate_text(&row.thread_title, max_text);
            row.model_title = truncate_text(&row.model_title, max_text);
        }
        let trimmed_alert = alert.map(|a| AlertMessage {
            title: truncate_text(&a.title, max_text),
            body: truncate_text(&a.body, max_text),
            ..a.clone()
        });
        payload = build_live_activity_payload(
            event,
            Some(&trimmed_state),
            trimmed_alert.as_ref(),
            now_secs,
        );
    }
    payload
}
