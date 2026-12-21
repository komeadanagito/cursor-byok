//! Orchestrates T3-aligned agent activity rows, aggregate snapshots, FCM/APNs push, and SSE.
pub(crate) mod aggregate;
pub(crate) mod alerts;
pub(crate) mod apns;
pub(crate) mod fcm;
pub(crate) mod stream;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::Value;
use sqlx::SqlitePool;
use tokio::sync::{broadcast, mpsc};

use crate::{environments::Hash, Reject};

use aggregate::{
    counts_from_wire, make_aggregate, now_ms, truncate_text, AggregateState, Counts, Phase,
    StoredActivityRow, WireRow, MAX_ROWS, MAX_SUMMARY_TEXT_LENGTH, TERMINAL_TTL_MS,
};
use alerts::{row_phases_changed, transition_alert, Preferences};
use apns::{ApnsClient, ApnsConfig, FRESHLY_ARMED_GRACE_MS, MIN_LIVE_ACTIVITY_UPDATE_INTERVAL_MS};
use fcm::{build_android_payload, FcmClient, FcmServiceAccount};
use stream::{ActivityEvent, EventBus};

const MAX_PER_SECOND: u8 = 4;
const WORKER_QUEUE_CAPACITY: usize = 256;

#[derive(Clone, Default)]
pub(crate) struct PushConfig {
    pub fcm: Option<FcmServiceAccount>,
    pub fcm_token_url: Option<String>,
    pub fcm_send_url: Option<String>,
    pub apns: Option<ApnsConfig>,
}

/// Per-tunnel live rate limiter and anonymous count cache (matches legacy activity.rs semantics).
#[derive(Default)]
pub(crate) struct TunnelActivity {
    rows: Vec<WireRow>,
    reset: Option<Instant>,
    received: u8,
}

impl TunnelActivity {
    pub(crate) fn update(&mut self, snapshot: Value) -> Option<Vec<WireRow>> {
        let now = Instant::now();
        if self.reset.is_none_or(|reset| now >= reset) {
            self.reset = Some(now + Duration::from_secs(1));
            self.received = 0;
        }
        if self.received >= MAX_PER_SECOND {
            return None;
        }
        self.received += 1;
        if !snapshot
            .as_array()
            .is_some_and(|rows| rows.len() <= MAX_ROWS)
        {
            return None;
        }
        // Reject a malformed update as a whole so it never erases the last valid snapshot.
        let Ok(rows) = serde_json::from_value::<Vec<WireRow>>(snapshot) else {
            return None;
        };
        let latest = now_ms() + 60_000;
        if !rows.iter().all(|row| row.valid(latest)) {
            return None;
        }
        self.rows = rows.clone();
        Some(rows)
    }

    pub(crate) fn counts(&self) -> Counts {
        counts_from_wire(&self.rows, now_ms())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeviceRegistrationRequest {
    pub device_id: String,
    pub platform: String,
    pub os_version: i64,
    #[serde(default)]
    pub app_version: Option<String>,
    pub bundle_id: String,
    #[serde(default)]
    pub aps_environment: Option<String>,
    #[serde(default)]
    pub push_token: Option<String>,
    #[serde(default)]
    pub push_to_start_token: Option<String>,
    #[serde(default)]
    pub preferences: Preferences,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveActivityRegistrationRequest {
    pub device_id: String,
    pub activity_push_token: String,
}

enum WorkItem {
    TunnelUpdate {
        env_id: String,
        account: Hash,
        machine_name: String,
        rows: Vec<WireRow>,
    },
    ClearEnvironment {
        env_id: String,
        account: Hash,
    },
    ReplaySession {
        session_id: String,
        account: Hash,
    },
    EndIdleLiveActivities,
}

#[derive(Clone)]
pub(crate) struct AgentActivity {
    pool: SqlitePool,
    bus: Arc<EventBus>,
    tx: mpsc::Sender<WorkItem>,
    fcm: Option<FcmClient>,
    apns: Option<ApnsClient>,
    _guard: Arc<Mutex<()>>,
}

impl AgentActivity {
    pub(crate) fn start(pool: SqlitePool, config: PushConfig) -> Result<Self, String> {
        let fcm = match config.fcm {
            Some(account) => Some(FcmClient::from_service_account(
                account,
                config.fcm_token_url,
                config.fcm_send_url,
            )?),
            None => None,
        };
        let apns = match config.apns {
            Some(apns_cfg) => Some(ApnsClient::new(apns_cfg)?),
            None => None,
        };
        let bus = Arc::new(EventBus::default());
        let (tx, rx) = mpsc::channel(WORKER_QUEUE_CAPACITY);
        let service = Self {
            pool,
            bus,
            tx: tx.clone(),
            fcm,
            apns,
            _guard: Arc::new(Mutex::new(())),
        };
        let worker = service.clone();
        tokio::spawn(async move {
            worker.run_worker(rx).await;
        });
        tokio::spawn(async move {
            let mut sweep = tokio::time::interval(Duration::from_secs(5 * 60));
            sweep.tick().await;
            loop {
                sweep.tick().await;
                if tx.try_send(WorkItem::EndIdleLiveActivities).is_err() && tx.is_closed() {
                    break;
                }
            }
        });
        Ok(service)
    }

    pub(crate) fn subscribe(&self, account: Hash) -> broadcast::Receiver<ActivityEvent> {
        self.bus.subscribe(account)
    }

    pub(crate) fn enqueue_tunnel_update(
        &self,
        env_id: String,
        account: Hash,
        machine_name: String,
        rows: Vec<WireRow>,
    ) {
        let _ = self.tx.try_send(WorkItem::TunnelUpdate {
            env_id,
            account,
            machine_name,
            rows,
        });
    }

    pub(crate) async fn clear_environment(&self, env_id: &str, account: Hash) {
        let _ = self
            .tx
            .send(WorkItem::ClearEnvironment {
                env_id: env_id.to_owned(),
                account,
            })
            .await;
    }

    pub(crate) async fn snapshot(
        &self,
        account: Hash,
        hide_titles: bool,
    ) -> Result<Option<AggregateState>, Reject> {
        let rows = self.load_rows(account).await?;
        Ok(make_aggregate(&rows, now_ms(), hide_titles))
    }

    pub(crate) async fn register_device(
        &self,
        session_id: &str,
        account: Hash,
        req: DeviceRegistrationRequest,
    ) -> Result<(), Reject> {
        let device_id = req.device_id.trim();
        let bundle_id = req.bundle_id.trim();
        if !(8..=128).contains(&device_id.len())
            || bundle_id.is_empty()
            || !matches!(req.platform.as_str(), "android" | "ios")
            || req
                .aps_environment
                .as_deref()
                .is_some_and(|env| !matches!(env, "sandbox" | "production"))
        {
            return Err(Reject(
                StatusCode::BAD_REQUEST,
                "invalid mobile push registration fields",
            ));
        }
        let push_token = req
            .push_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let push_to_start_token = req
            .push_to_start_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let prefs_json = serde_json::to_string(&req.preferences)
            .map_err(|_| Reject(StatusCode::BAD_REQUEST, "invalid push preferences"))?;
        let now = now_ms();

        let mut tx = self.pool.begin().await?;
        // A push token rotated onto a new session must be released from any stale row first.
        if let Some(token) = &push_token {
            sqlx::query(
                "UPDATE mobile_push_devices SET push_token = NULL, updated_at_ms = ?
                 WHERE push_token = ? AND session_id <> ?",
            )
            .bind(now)
            .bind(token)
            .bind(session_id)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "DELETE FROM mobile_push_devices
             WHERE account_hash = ? AND device_id = ? AND session_id <> ?",
        )
        .bind(account.as_slice())
        .bind(device_id)
        .bind(session_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO mobile_push_devices(
                session_id, account_hash, device_id, platform, os_version, app_version,
                bundle_id, aps_environment, push_token, push_to_start_token, preferences_json, updated_at_ms
             ) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(session_id) DO UPDATE SET
                device_id = excluded.device_id,
                platform = excluded.platform,
                os_version = excluded.os_version,
                app_version = excluded.app_version,
                bundle_id = excluded.bundle_id,
                aps_environment = excluded.aps_environment,
                push_token = COALESCE(excluded.push_token, mobile_push_devices.push_token),
                push_to_start_token = COALESCE(excluded.push_to_start_token, mobile_push_devices.push_to_start_token),
                preferences_json = excluded.preferences_json,
                updated_at_ms = excluded.updated_at_ms",
        )
        .bind(session_id)
        .bind(account.as_slice())
        .bind(device_id)
        .bind(&req.platform)
        .bind(req.os_version)
        .bind(req.app_version.as_deref())
        .bind(bundle_id)
        .bind(req.aps_environment.as_deref())
        .bind(push_token.as_deref())
        .bind(push_to_start_token.as_deref())
        .bind(&prefs_json)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        let _ = self.tx.try_send(WorkItem::ReplaySession {
            session_id: session_id.to_owned(),
            account,
        });
        Ok(())
    }

    pub(crate) async fn unregister_device(&self, session_id: &str) -> Result<(), Reject> {
        sqlx::query("DELETE FROM mobile_push_devices WHERE session_id = ?")
            .bind(session_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub(crate) async fn register_live_activity(
        &self,
        session_id: &str,
        account: Hash,
        req: LiveActivityRegistrationRequest,
    ) -> Result<(), Reject> {
        let token = req.activity_push_token.trim();
        let device_id = req.device_id.trim();
        if token.is_empty() || device_id.is_empty() {
            return Err(Reject(
                StatusCode::BAD_REQUEST,
                "invalid live activity registration",
            ));
        }
        let exists: Option<(String,)> = sqlx::query_as(
            "SELECT session_id FROM mobile_push_devices
             WHERE session_id = ? AND account_hash = ? AND device_id = ?",
        )
        .bind(session_id)
        .bind(account.as_slice())
        .bind(device_id)
        .fetch_optional(&self.pool)
        .await?;
        if exists.is_none() {
            return Err(Reject(
                StatusCode::NOT_FOUND,
                "mobile device must be registered before registering a live activity",
            ));
        }
        let now = now_ms();
        let mut tx = self.pool.begin().await?;
        let current: Option<(Option<String>, Option<i64>)> = sqlx::query_as(
            "SELECT activity_push_token, armed_at_ms FROM mobile_live_activities WHERE session_id = ?",
        )
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await?;
        // Preserve original arming timestamp on token refresh so grace cannot swallow owed end events.
        let armed_at = current
            .and_then(|(tok, armed)| (tok.as_deref() == Some(token)).then_some(armed).flatten())
            .unwrap_or(now);

        sqlx::query(
            "UPDATE mobile_live_activities
             SET activity_push_token = NULL, armed_at_ms = NULL, ended_at_ms = ?, updated_at_ms = ?
             WHERE activity_push_token = ? AND session_id <> ?",
        )
        .bind(now)
        .bind(now)
        .bind(token)
        .bind(session_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO mobile_live_activities(
                session_id, account_hash, activity_push_token, armed_at_ms, ended_at_ms,
                last_aggregate_json, last_delivery_at_ms, updated_at_ms
             ) VALUES(?, ?, ?, ?, NULL, NULL, NULL, ?)
             ON CONFLICT(session_id) DO UPDATE SET
                activity_push_token = excluded.activity_push_token,
                armed_at_ms = excluded.armed_at_ms,
                ended_at_ms = NULL,
                last_aggregate_json = NULL,
                last_delivery_at_ms = NULL,
                updated_at_ms = excluded.updated_at_ms",
        )
        .bind(session_id)
        .bind(account.as_slice())
        .bind(token)
        .bind(armed_at)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        let _ = self.tx.try_send(WorkItem::ReplaySession {
            session_id: session_id.to_owned(),
            account,
        });
        Ok(())
    }

    async fn run_worker(self, mut rx: mpsc::Receiver<WorkItem>) {
        while let Some(item) = rx.recv().await {
            match item {
                WorkItem::TunnelUpdate {
                    env_id,
                    account,
                    machine_name,
                    rows,
                } => {
                    if let Err(err) = self
                        .process_tunnel_update(&env_id, account, &machine_name, &rows)
                        .await
                    {
                        eprintln!("agent activity tunnel update failed: {err:?}");
                    }
                }
                WorkItem::ClearEnvironment { env_id, account } => {
                    if let Err(err) = self.process_clear_environment(&env_id, account).await {
                        eprintln!("agent activity clear failed: {err:?}");
                    }
                }
                WorkItem::ReplaySession {
                    session_id,
                    account,
                } => {
                    if let Err(err) = self.process_replay(&session_id, account).await {
                        eprintln!("agent activity replay failed: {err:?}");
                    }
                }
                WorkItem::EndIdleLiveActivities => {
                    if let Err(err) = self.process_end_idle().await {
                        eprintln!("idle live activity sweep failed: {err:?}");
                    }
                }
            }
        }
    }

    async fn process_tunnel_update(
        &self,
        env_id: &str,
        account: Hash,
        machine_name: &str,
        rows: &[WireRow],
    ) -> Result<(), Reject> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM agent_activity_rows WHERE environment_id = ?")
            .bind(env_id)
            .execute(&mut *tx)
            .await?;

        for (index, row) in rows.iter().enumerate() {
            let thread_id = row
                .thread_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("anon:{index}"));
            let project_title = row
                .project_title
                .as_deref()
                .map(|s| truncate_text(s, MAX_SUMMARY_TEXT_LENGTH))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| truncate_text(machine_name, MAX_SUMMARY_TEXT_LENGTH));
            let thread_title = row
                .thread_title
                .as_deref()
                .map(|s| truncate_text(s, MAX_SUMMARY_TEXT_LENGTH))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("{} · {}", row.phase.status_label(), machine_name));
            let agent = row.agent.as_deref().unwrap_or("cursor");
            sqlx::query(
                "INSERT INTO agent_activity_rows(
                    environment_id, account_hash, thread_id, project_title, thread_title, agent, phase, updated_at_ms
                 ) VALUES(?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(environment_id, thread_id) DO UPDATE SET
                    project_title = excluded.project_title,
                    thread_title = excluded.thread_title,
                    agent = excluded.agent,
                    phase = excluded.phase,
                    updated_at_ms = excluded.updated_at_ms",
            )
            .bind(env_id)
            .bind(account.as_slice())
            .bind(&thread_id)
            .bind(&project_title)
            .bind(&thread_title)
            .bind(agent)
            .bind(row.phase.as_str())
            .bind(row.updated_at_ms)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        self.fan_out(account, None, false).await
    }

    async fn process_clear_environment(&self, env_id: &str, account: Hash) -> Result<(), Reject> {
        sqlx::query("DELETE FROM agent_activity_rows WHERE environment_id = ?")
            .bind(env_id)
            .execute(&self.pool)
            .await?;
        self.fan_out(account, None, false).await
    }

    async fn process_replay(&self, session_id: &str, account: Hash) -> Result<(), Reject> {
        self.fan_out(account, Some(session_id), true).await
    }

    async fn process_end_idle(&self) -> Result<(), Reject> {
        let now = now_ms();
        let cutoff = now.saturating_sub(TERMINAL_TTL_MS);
        let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(
            "SELECT session_id, account_hash FROM mobile_live_activities
             WHERE activity_push_token IS NOT NULL
               AND COALESCE(last_delivery_at_ms, armed_at_ms, updated_at_ms) < ?",
        )
        .bind(cutoff)
        .fetch_all(&self.pool)
        .await?;
        for (session_id, account_bytes) in rows {
            let Ok(account) = <[u8; 32]>::try_from(account_bytes.as_slice()) else {
                continue;
            };
            let _ = self.fan_out(account, Some(&session_id), true).await;
        }
        Ok(())
    }

    async fn load_rows(&self, account: Hash) -> Result<Vec<StoredActivityRow>, Reject> {
        let rows: Vec<(String, String, String, String, String, String, i64)> = sqlx::query_as(
            "SELECT environment_id, thread_id, project_title, thread_title, agent, phase, updated_at_ms
             FROM agent_activity_rows
             WHERE account_hash = ?",
        )
        .bind(account.as_slice())
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(
                |(env_id, thread_id, project_title, thread_title, agent, phase_raw, ts)| {
                    Some(StoredActivityRow {
                        environment_id: env_id,
                        thread_id,
                        project_title,
                        thread_title,
                        agent,
                        phase: Phase::parse(&phase_raw)?,
                        updated_at_ms: ts,
                    })
                },
            )
            .collect())
    }

    async fn fan_out(
        &self,
        account: Hash,
        only_session: Option<&str>,
        replay: bool,
    ) -> Result<(), Reject> {
        let now = now_ms();
        let rows = self.load_rows(account).await?;
        let account_hex = hex::encode(account);

        #[allow(clippy::type_complexity)]
        let targets: Vec<(
            String,
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            String,
            Option<String>,
            Option<i64>,
            Option<String>,
            Option<i64>,
        )> = sqlx::query_as(
            "SELECT d.session_id, d.device_id, d.platform, d.bundle_id, d.aps_environment,
                    d.push_token, d.preferences_json,
                    la.activity_push_token, la.armed_at_ms, la.last_aggregate_json, la.last_delivery_at_ms
             FROM mobile_push_devices d
             LEFT JOIN mobile_live_activities la ON la.session_id = d.session_id
             WHERE d.account_hash = ?",
        )
        .bind(account.as_slice())
        .fetch_all(&self.pool)
        .await?;

        // Publish on the account-wide SSE bus even when no FCM device is registered (no-GMS Android).
        let sse_aggregate = make_aggregate(&rows, now, false);
        if targets.is_empty() && !replay {
            let sse_data =
                build_android_payload(&account_hex, "sse", sse_aggregate.as_ref(), None, now);
            self.bus.publish(account, sse_data);
        }

        for (
            session_id,
            device_id,
            platform,
            bundle_id,
            aps_env,
            push_token,
            prefs_json,
            activity_token,
            armed_at_ms,
            last_agg_json,
            last_delivery_ms,
        ) in targets
        {
            if only_session.is_some_and(|only| only != session_id) {
                continue;
            }
            let prefs: Preferences = serde_json::from_str(&prefs_json).unwrap_or_default();
            let next_agg = make_aggregate(&rows, now, prefs.hide_titles);
            let prev_agg: Option<AggregateState> = last_agg_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok());
            let empty_baseline = AggregateState {
                title: "QueryOne".into(),
                subtitle: String::new(),
                active_count: 0,
                updated_at_ms: 0,
                activities: Vec::new(),
            };
            let effective_prev = match (&prev_agg, last_delivery_ms.is_some()) {
                (Some(prev), _) => Some(prev),
                (None, true) => Some(&empty_baseline),
                (None, false) => None,
            };

            let alert = if replay {
                None
            } else {
                next_agg
                    .as_ref()
                    .and_then(|next| transition_alert(effective_prev, next, &prefs, now))
            };

            if platform == "android" {
                let displayed = prefs
                    .live_activities_enabled
                    .then_some(next_agg.as_ref())
                    .flatten();
                if displayed.is_none() && alert.is_none() && prev_agg.is_none() && !replay {
                    continue;
                }
                let payload =
                    build_android_payload(&account_hex, &device_id, displayed, alert.as_ref(), now);
                // Always emit on the SSE bus for Android no-GMS keep-alive subscribers.
                self.bus.publish(account, payload.clone());

                let mut delivered = true;
                if let (Some(fcm), Some(token)) = (&self.fcm, push_token.as_deref()) {
                    match fcm
                        .send(token, Some(&bundle_id), &payload, alert.is_some())
                        .await
                    {
                        Ok(res) if res.unregistered => {
                            let _ = sqlx::query(
                                "UPDATE mobile_push_devices SET push_token = NULL, updated_at_ms = ? WHERE session_id = ?",
                            )
                            .bind(now)
                            .bind(&session_id)
                            .execute(&self.pool)
                            .await;
                            delivered = false;
                        }
                        Ok(res) => delivered = res.ok,
                        Err(err) => {
                            eprintln!("FCM delivery failed for device {device_id}: {err}");
                            delivered = false;
                        }
                    }
                }
                if delivered {
                    self.mark_delivery(
                        &session_id,
                        account,
                        displayed,
                        displayed.is_some_and(|a| a.active_count > 0),
                        now,
                    )
                    .await;
                }
            } else if platform == "ios" {
                let Some(apns) = &self.apns else {
                    continue;
                };
                let sandbox = aps_env.as_deref().map(|env| env == "sandbox");
                let now_secs = now / 1_000;

                if let Some(la_token) = activity_token.as_deref() {
                    if !prefs.live_activities_enabled || next_agg.is_none() {
                        let within_grace = armed_at_ms.is_some_and(|armed| {
                            now.saturating_sub(armed) < FRESHLY_ARMED_GRACE_MS
                        });
                        if prefs.live_activities_enabled && within_grace {
                            continue;
                        }
                        if let Ok(res) = apns
                            .send_live_activity(apns::LiveActivityRequest {
                                device_token: la_token,
                                bundle_id: Some(&bundle_id),
                                sandbox,
                                event: "end",
                                state: None,
                                alert: None,
                                now_secs,
                            })
                            .await
                        {
                            if res.invalid_token {
                                self.invalidate_live_activity_token(&session_id, now).await;
                            } else if res.ok {
                                self.mark_delivery(&session_id, account, None, false, now)
                                    .await;
                            }
                        }
                        continue;
                    }
                    let next = next_agg.as_ref().unwrap();
                    let should_send = match &prev_agg {
                        None => true,
                        Some(prev) if prev == next => false,
                        Some(prev)
                            if prev.active_count != next.active_count
                                || next.activities.iter().any(|r| r.phase.is_attention())
                                || row_phases_changed(prev, next) =>
                        {
                            true
                        }
                        Some(_) => last_delivery_ms.is_none_or(|last| {
                            now.saturating_sub(last) >= MIN_LIVE_ACTIVITY_UPDATE_INTERVAL_MS
                        }),
                    };
                    if !should_send {
                        continue;
                    }
                    let event = if next.active_count == 0 {
                        "end"
                    } else {
                        "update"
                    };
                    if let Ok(res) = apns
                        .send_live_activity(apns::LiveActivityRequest {
                            device_token: la_token,
                            bundle_id: Some(&bundle_id),
                            sandbox,
                            event,
                            state: Some(next),
                            alert: alert.as_ref(),
                            now_secs,
                        })
                        .await
                    {
                        if res.invalid_token {
                            self.invalidate_live_activity_token(&session_id, now).await;
                        } else if res.ok {
                            self.mark_delivery(
                                &session_id,
                                account,
                                Some(next),
                                event == "update",
                                now,
                            )
                            .await;
                        }
                    }
                } else if let (Some(token), Some(alert_msg)) =
                    (push_token.as_deref(), alert.as_ref())
                {
                    if let Ok(res) = apns
                        .send_alert(token, Some(&bundle_id), sandbox, alert_msg)
                        .await
                    {
                        if res.invalid_token {
                            let _ = sqlx::query(
                                "UPDATE mobile_push_devices SET push_token = NULL, updated_at_ms = ? WHERE session_id = ?",
                            )
                            .bind(now)
                            .bind(&session_id)
                            .execute(&self.pool)
                            .await;
                        } else if res.ok {
                            self.mark_delivery(&session_id, account, next_agg.as_ref(), false, now)
                                .await;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    async fn mark_delivery(
        &self,
        session_id: &str,
        account: Hash,
        aggregate: Option<&AggregateState>,
        keep_live_token: bool,
        now: i64,
    ) {
        let agg_json = aggregate.and_then(|agg| serde_json::to_string(agg).ok());
        let ended_at = (!keep_live_token).then_some(now);
        let _ = sqlx::query(
            "INSERT INTO mobile_live_activities(
                session_id, account_hash, activity_push_token, armed_at_ms, ended_at_ms,
                last_aggregate_json, last_delivery_at_ms, updated_at_ms
             ) VALUES(?, ?, NULL, NULL, ?, ?, ?, ?)
             ON CONFLICT(session_id) DO UPDATE SET
                activity_push_token = CASE WHEN ? THEN mobile_live_activities.activity_push_token ELSE NULL END,
                ended_at_ms = COALESCE(excluded.ended_at_ms, mobile_live_activities.ended_at_ms),
                last_aggregate_json = excluded.last_aggregate_json,
                last_delivery_at_ms = excluded.last_delivery_at_ms,
                updated_at_ms = excluded.updated_at_ms",
        )
        .bind(session_id)
        .bind(account.as_slice())
        .bind(ended_at)
        .bind(agg_json.as_deref())
        .bind(now)
        .bind(now)
        .bind(keep_live_token)
        .execute(&self.pool)
        .await;
    }

    async fn invalidate_live_activity_token(&self, session_id: &str, now: i64) {
        let _ = sqlx::query(
            "UPDATE mobile_live_activities
             SET activity_push_token = NULL, armed_at_ms = NULL, ended_at_ms = ?, updated_at_ms = ?
             WHERE session_id = ?",
        )
        .bind(now)
        .bind(now)
        .bind(session_id)
        .execute(&self.pool)
        .await;
    }
}
