//! Coordinates local CLI agent drivers (Claude Code, Codex, Antigravity) for phone remote control.
pub(super) mod antigravity;
pub(super) mod claude;
pub(super) mod codex;
pub(super) mod process;
mod prompt;
pub(super) mod rewind;
pub(super) use prompt::Prompt;

use std::{
    cell::Cell,
    collections::{BTreeMap, HashMap},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use crate::{Error, Result};

use super::{
    checkpoint::{self, TurnCheckpoint},
    sessions::Verdict,
    transcript::{AskedItem, Row, Transcript},
};

const REFRESH_INTERVAL: Duration = Duration::from_secs(12);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AgentKind {
    ClaudeCode,
    Codex,
    Antigravity,
}

impl AgentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "claude" | "claude_code" => Some(Self::ClaudeCode),
            "codex" => Some(Self::Codex),
            "antigravity" | "agy" => Some(Self::Antigravity),
            _ => None,
        }
    }

    pub fn prefix(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude:",
            Self::Codex => "codex:",
            Self::Antigravity => "antigravity:",
        }
    }

    pub fn parse_session_id(session_id: &str) -> Option<(Self, &str)> {
        for kind in [Self::ClaudeCode, Self::Codex, Self::Antigravity] {
            if let Some(rest) = session_id.strip_prefix(kind.prefix()) {
                return Some((kind, rest));
            }
        }
        None
    }

    pub fn format_session_id(self, raw_id: &str) -> String {
        format!("{}{raw_id}", self.prefix())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentAvailability {
    pub id: &'static str,
    pub available: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentSessionSummary {
    pub id: String,
    pub agent: AgentKind,
    pub workspace: String,
    pub title: String,
    pub state: &'static str,
    pub updated_ms: i64,
}

#[derive(Clone, Debug)]
pub(crate) struct AgentChatSnapshot {
    pub rows: Vec<Row>,
    pub status: Value,
    pub mode: Option<String>,
    pub model: Option<String>,
    pub(super) selected_model: Option<super::models::Model>,
    pub effort: Option<String>,
    pub open: bool,
    pub checkpoint_rev: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TurnOutcome {
    Completed,
    Failed,
}

pub(crate) struct AgentSessionState {
    pub(super) last_outcome: Option<TurnOutcome>,
    pub id: String,
    pub agent: AgentKind,
    pub workspace: String,
    pub title: String,
    pub updated_ms: i64,
    pub transcript: Transcript,
    pub mode: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub open: bool,
    observing_codex: bool,
    pub(super) selected_model: Option<super::models::Model>,
    pub available_models: Vec<Value>,
    pub available_modes: Vec<Value>,
    pub available_efforts: Vec<Value>,
    pub model_config_id: Option<String>,
    pub thought_config_id: Option<String>,
    pub pending_responders: HashMap<String, mpsc::UnboundedSender<Verdict>>,
    pub pending_checkpoint: Option<TurnCheckpoint>,
    restored: Option<rewind::Boundary>,
    pub(super) claude_stream: claude::StreamState,
    capturing: Arc<AtomicBool>,
    pub checkpoint_rev: Arc<AtomicU64>,
    pub notify: watch::Sender<u64>,
    overview: Option<watch::Sender<u64>>,
    phase: Cell<Option<super::activity::Phase>>,
    #[cfg(test)]
    pub(super) snapshots: Cell<usize>,
}

impl AgentSessionState {
    pub fn new(id: String, agent: AgentKind, workspace: String, title: String) -> Self {
        Self {
            id,
            agent,
            workspace,
            title,
            updated_ms: now_ms(),
            last_outcome: None,
            transcript: Transcript::default(),
            mode: None,
            model: None,
            effort: None,
            open: false,
            observing_codex: false,
            selected_model: None,
            available_models: Vec::new(),
            available_modes: Vec::new(),
            available_efforts: Vec::new(),
            model_config_id: None,
            thought_config_id: None,
            pending_responders: HashMap::new(),
            pending_checkpoint: None,
            restored: None,
            claude_stream: claude::StreamState::default(),
            capturing: Arc::default(),
            checkpoint_rev: Arc::new(AtomicU64::new(0)),
            notify: watch::channel(0).0,
            overview: None,
            phase: Cell::default(),
            #[cfg(test)]
            snapshots: Cell::default(),
        }
    }

    pub fn bump(&self) {
        self.notify
            .send_modify(|version| *version = version.wrapping_add(1));
        // A background approval must wake every tab, but streaming text should
        // only wake subscribers of the open thread.
        if let Some(overview) = &self.overview {
            let next = super::activity::Row::local(self).map(|row| row.phase);
            if self.phase.replace(next) != next {
                overview.send_modify(|version| *version = version.wrapping_add(1));
            }
        }
    }

    pub fn record_first_checkpoint(&mut self, baseline: TurnCheckpoint) {
        // A driver can settle the first turn before it returns a new session id.
        self.set_pending_checkpoint(baseline);
        if self.transcript.running().is_none() {
            self.finalize_pending_checkpoint();
        }
    }

    pub fn set_pending_checkpoint(&mut self, baseline: TurnCheckpoint) {
        self.pending_checkpoint = Some(baseline);
        self.checkpoint_rev.fetch_add(1, Ordering::Relaxed);
        self.bump();
    }

    pub fn cancel_turn(&mut self) {
        self.finish_turn(None);
        self.last_outcome = None;
    }

    pub fn finish_turn(&mut self, error: Option<String>) {
        // Imported history and never-started sessions are idle too. Only a live
        // turn with an actual settlement can produce a terminal activity.
        self.last_outcome = self.transcript.running().map(|_| {
            if error.is_some() {
                TurnOutcome::Failed
            } else {
                TurnOutcome::Completed
            }
        });
        self.pending_responders.clear();
        self.claude_stream.reset();
        self.transcript.finish_turn(error);
        self.updated_ms = now_ms();
        self.finalize_pending_checkpoint();
        self.bump();
    }

    fn finalize_pending_checkpoint(&mut self) {
        let Some(baseline) = self.pending_checkpoint.take() else {
            return;
        };
        let workspace = self.workspace.clone();
        let session_id = self.id.clone();
        let notify = self.notify.clone();
        let rev = Arc::clone(&self.checkpoint_rev);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let capturing = self.capturing.clone();
            capturing.store(true, Ordering::Release);
            handle.spawn(async move {
                match checkpoint::capture_after(
                    std::path::Path::new(&workspace),
                    &session_id,
                    baseline,
                )
                .await
                {
                    Ok(_) => {
                        rev.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(error) => {
                        tracing::debug!(%error, session_id, "capture after-turn checkpoint failed");
                    }
                }
                capturing.store(false, Ordering::Release);
                notify.send_modify(|rev| *rev = rev.wrapping_add(1));
            });
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.state_label() != "idle" || self.capturing.load(Ordering::Acquire)
    }

    pub fn state_label(&self) -> &'static str {
        if !self.pending_responders.is_empty() {
            "waiting"
        } else if self.transcript.running().is_some() {
            "running"
        } else {
            "idle"
        }
    }

    pub fn snapshot(&mut self) -> AgentChatSnapshot {
        #[cfg(test)]
        self.snapshots.set(self.snapshots.get() + 1);
        self.transcript.flush_markdown();
        let mut status = self.visible_status();
        if self.observing_codex && self.transcript.running().is_some() {
            status["externalRunning"] = Value::Bool(true);
        }
        AgentChatSnapshot {
            rows: self.visible_rows().to_vec(),
            status,
            mode: self.mode.clone(),
            model: self.model.clone(),
            selected_model: self.selected_model.clone(),
            effort: self.effort.clone(),
            open: self.open,
            checkpoint_rev: self.checkpoint_rev.load(Ordering::Relaxed),
        }
    }

    pub fn push_approval(&mut self, item: AskedItem, responder: mpsc::UnboundedSender<Verdict>) {
        self.pending_responders.insert(item.id.clone(), responder);
        self.transcript.push_asked(item);
        self.updated_ms = now_ms();
        self.bump();
    }

    pub fn resolve_approval(&mut self, id: &str, verdict: Verdict) -> bool {
        let Some(tx) = self.pending_responders.remove(id) else {
            return false;
        };
        self.transcript.resolve_asked(id);
        self.updated_ms = now_ms();
        self.bump();
        tx.send(verdict).is_ok()
    }
}

pub(crate) type SharedSession = Arc<Mutex<AgentSessionState>>;

#[derive(Clone)]
pub(crate) struct AgentHub {
    inner: Arc<HubInner>,
}

struct HubInner {
    enabled: bool,
    sessions: Mutex<BTreeMap<String, SharedSession>>,
    discovered: Mutex<HashMap<AgentKind, Vec<AgentSessionSummary>>>,
    overview_tx: watch::Sender<u64>,
    claude: claude::ClaudeDriver,
    codex: codex::CodexDriver,
    antigravity: antigravity::AntigravityDriver,
}

#[cfg(test)]
impl Default for AgentHub {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentHub {
    pub fn with_store(store: crate::store::Store) -> Self {
        Self::with_enabled(true, Some(store))
    }

    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_enabled(true, None)
    }

    #[cfg(test)]
    pub fn disabled() -> Self {
        Self::with_enabled(false, None)
    }

    fn with_enabled(enabled: bool, store: Option<crate::store::Store>) -> Self {
        let (overview_tx, _) = watch::channel(0);
        Self {
            inner: Arc::new(HubInner {
                enabled,
                sessions: Mutex::new(BTreeMap::new()),
                discovered: Mutex::default(),
                overview_tx,
                claude: claude::ClaudeDriver::default(),
                codex: codex::CodexDriver::default(),
                antigravity: antigravity::AntigravityDriver::new(store),
            }),
        }
    }

    pub fn subscribe_overview(&self) -> watch::Receiver<u64> {
        self.inner.overview_tx.subscribe()
    }

    pub async fn availability(&self) -> Vec<AgentAvailability> {
        if !self.inner.enabled {
            return Vec::new();
        }
        vec![
            AgentAvailability {
                id: AgentKind::ClaudeCode.as_str(),
                available: self.inner.claude.is_available(),
            },
            AgentAvailability {
                id: AgentKind::Codex.as_str(),
                available: self.inner.codex.is_available(),
            },
            AgentAvailability {
                id: AgentKind::Antigravity.as_str(),
                available: self.inner.antigravity.is_available().await,
            },
        ]
    }

    pub fn bump_overview(&self) {
        self.inner
            .overview_tx
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    pub async fn shutdown(&self) {
        tokio::join!(
            self.inner.claude.shutdown(),
            self.inner.codex.shutdown(),
            self.inner.antigravity.shutdown(),
        );
    }

    pub async fn follow(&self) {
        if !self.inner.enabled {
            return std::future::pending().await;
        }
        // T3 ProviderRegistry.refreshOneSource publishes each independent driver
        // as it becomes ready. Dropping the workspace cancels all three loops.
        tokio::join!(
            self.follow_agent(AgentKind::ClaudeCode),
            self.follow_agent(AgentKind::Codex),
            self.inner.codex.follow_history(),
            self.follow_agent(AgentKind::Antigravity),
        );
    }

    async fn follow_agent(&self, kind: AgentKind) {
        if kind == AgentKind::ClaudeCode {
            let inner = Arc::clone(&self.inner);
            let _ = self
                .inner
                .claude
                .effort_choices_cached(Some(Arc::new(move || {
                    for session in inner.sessions.lock().values() {
                        let guard = session.lock();
                        if guard.agent == AgentKind::ClaudeCode {
                            guard.bump();
                        }
                    }
                })));
        }
        let mut installed = None;
        loop {
            let (available, rows) = match kind {
                AgentKind::ClaudeCode => (
                    self.inner.claude.is_available(),
                    self.inner.claude.list_sessions().await,
                ),
                AgentKind::Codex => (
                    self.inner.codex.is_available(),
                    self.inner.codex.list_sessions().await,
                ),
                AgentKind::Antigravity => (
                    self.inner.antigravity.is_available().await,
                    self.inner.antigravity.list_sessions().await,
                ),
            };
            let changed = {
                let mut discovered = self.inner.discovered.lock();
                let changed = discovered.get(&kind) != Some(&rows);
                if changed {
                    discovered.insert(kind, rows);
                }
                changed
            };
            if installed.replace(available) != Some(available) || changed {
                self.bump_overview();
            }
            tokio::time::sleep(REFRESH_INTERVAL).await;
        }
    }

    pub(super) fn discovering(&self) -> Vec<&'static str> {
        let discovered = self.inner.discovered.lock();
        [
            AgentKind::ClaudeCode,
            AgentKind::Codex,
            AgentKind::Antigravity,
        ]
        .into_iter()
        .filter(|kind| self.inner.enabled && !discovered.contains_key(kind))
        .map(AgentKind::as_str)
        .collect()
    }

    pub fn summaries(&self) -> Vec<AgentSessionSummary> {
        let mut by_id: BTreeMap<String, AgentSessionSummary> = BTreeMap::new();
        for item in self.inner.discovered.lock().values().flatten() {
            // Codex lists multiple rollouts for the same conversation.
            if by_id
                .get(&item.id)
                .is_none_or(|known| item.updated_ms > known.updated_ms)
            {
                by_id.insert(item.id.clone(), item.clone());
            }
        }
        for (id, shared) in self.inner.sessions.lock().iter() {
            let guard = shared.lock();
            if guard.observing_codex && guard.notify.receiver_count() == 0 && by_id.contains_key(id)
            {
                continue;
            }
            by_id.insert(
                id.clone(),
                AgentSessionSummary {
                    id: id.clone(),
                    agent: guard.agent,
                    workspace: guard.workspace.clone(),
                    title: guard.title.clone(),
                    state: guard.state_label(),
                    updated_ms: guard.updated_ms,
                },
            );
        }
        by_id.into_values().collect()
    }

    pub fn workspaces(&self) -> Vec<String> {
        let mut set = std::collections::BTreeSet::new();
        for item in self.summaries() {
            if !item.workspace.is_empty() {
                set.insert(item.workspace);
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            set.insert(cwd.to_string_lossy().into_owned());
        }
        set.into_iter().collect()
    }

    pub fn get_or_create_session(
        &self,
        id: &str,
        agent: AgentKind,
        workspace: String,
        title: String,
    ) -> SharedSession {
        let mut guard = self.inner.sessions.lock();
        if let Some(existing) = guard.get(id) {
            return Arc::clone(existing);
        }
        let mut session = AgentSessionState::new(id.to_owned(), agent, workspace, title);
        session.overview = Some(self.inner.overview_tx.clone());
        let shared = Arc::new(Mutex::new(session));
        guard.insert(id.to_owned(), Arc::clone(&shared));
        shared
    }

    pub(super) fn local_sessions(&self) -> Vec<SharedSession> {
        self.inner.sessions.lock().values().cloned().collect()
    }

    pub fn get_session(&self, id: &str) -> Option<SharedSession> {
        self.inner.sessions.lock().get(id).cloned()
    }

    pub async fn attach(&self, session_id: &str) -> Result<SharedSession> {
        let (kind, raw_id) = AgentKind::parse_session_id(session_id)
            .ok_or_else(|| Error::Config(format!("unknown agent session id: {session_id}")))?;
        let discovered = self
            .inner
            .discovered
            .lock()
            .get(&kind)
            .into_iter()
            .flatten()
            .find(|item| item.id == session_id)
            .cloned();
        let workspace = discovered
            .as_ref()
            .map(|d| d.workspace.clone())
            .unwrap_or_default();
        let title = discovered
            .as_ref()
            .map(|d| d.title.clone())
            .unwrap_or_default();
        let shared = self.get_or_create_session(session_id, kind, workspace, title);
        // The isolated protocol fixture owns its sessions. Never spawn a CLI
        // from the developer's PATH while attaching to an in-memory test chat.
        if !self.inner.enabled {
            shared.lock().open = true;
        } else {
            match kind {
                AgentKind::ClaudeCode => self.inner.claude.attach(raw_id, &shared).await?,
                AgentKind::Codex => self.inner.codex.attach(raw_id, &shared).await?,
                AgentKind::Antigravity => self.inner.antigravity.attach(raw_id, &shared).await?,
            }
        }
        rewind::hydrate(&shared).await?;
        Ok(shared)
    }

    pub(super) async fn create_and_send(
        &self,
        agent: AgentKind,
        workspace: &str,
        prompt: Prompt<'_>,
        model: Option<&str>,
        mode: Option<&str>,
        effort: Option<&str>,
    ) -> Result<SharedSession> {
        let shared = match agent {
            AgentKind::ClaudeCode => {
                self.inner
                    .claude
                    .create_and_send(self, workspace, prompt, model, mode, effort)
                    .await?
            }
            AgentKind::Codex => {
                self.inner
                    .codex
                    .create_and_send(self, workspace, prompt, model, mode, effort)
                    .await?
            }
            AgentKind::Antigravity => {
                self.inner
                    .antigravity
                    .create_and_send(self, workspace, prompt, model, mode, effort)
                    .await?
            }
        };
        self.bump_overview();
        Ok(shared)
    }

    pub(super) async fn send(
        &self,
        session_id: &str,
        prompt: Prompt<'_>,
        model: Option<&str>,
        mode: Option<&str>,
        effort: Option<&str>,
    ) -> Result<()> {
        let (kind, raw_id) = AgentKind::parse_session_id(session_id)
            .ok_or_else(|| Error::Config(format!("unknown agent session id: {session_id}")))?;
        let shared = self
            .get_session(session_id)
            .ok_or_else(|| Error::Config(format!("session not attached: {session_id}")))?;
        match kind {
            AgentKind::ClaudeCode => {
                self.inner
                    .claude
                    .send(self, raw_id, &shared, prompt, model, mode, effort)
                    .await
            }
            AgentKind::Codex => {
                self.inner
                    .codex
                    .send(self, raw_id, &shared, prompt, model, mode, effort)
                    .await
            }
            AgentKind::Antigravity => {
                self.inner
                    .antigravity
                    .send(self, raw_id, &shared, prompt, model, mode, effort)
                    .await
            }
        }
    }

    pub async fn stop(&self, session_id: &str) -> Result<()> {
        let (kind, raw_id) = AgentKind::parse_session_id(session_id)
            .ok_or_else(|| Error::Config(format!("unknown agent session id: {session_id}")))?;
        match kind {
            AgentKind::ClaudeCode => self.inner.claude.stop(raw_id).await,
            AgentKind::Codex => self.inner.codex.stop(raw_id).await,
            AgentKind::Antigravity => self.inner.antigravity.stop(raw_id).await,
        }
    }

    pub fn respond(&self, session_id: &str, interaction_id: &str, verdict: Verdict) -> bool {
        let Some(shared) = self.get_session(session_id) else {
            return false;
        };
        let ok = shared.lock().resolve_approval(interaction_id, verdict);
        if ok {
            self.bump_overview();
        }
        ok
    }

    pub(super) async fn model_choices(
        &self,
        models: &super::models::Models,
        agent: AgentKind,
        session: Option<&str>,
    ) -> Result<Vec<super::models::Model>> {
        if agent == AgentKind::Antigravity && session.is_none() {
            return models.antigravity_models().await;
        }
        if let Some(configured) = models.agent_models(agent).await? {
            return Ok(configured);
        }
        let items = match agent {
            AgentKind::ClaudeCode if self.inner.enabled => self.inner.claude.model_list().await?,
            AgentKind::Codex => return self.inner.codex.model_list().await,
            _ => self.menu_items(agent, session, "model"),
        };
        Ok(items
            .into_iter()
            .filter_map(|item| {
                let id = item["id"].as_str()?;
                let label = item["label"].as_str().unwrap_or(id);
                let name = item["name"].as_str().unwrap_or(id);
                Some(super::models::Model::named(
                    id.into(),
                    label.into(),
                    name.into(),
                ))
            })
            .collect())
    }

    /// Lock-free/synchronous effort choices for the 40ms publish loop; never spawns blocking probes inline.
    pub(super) fn effort_choices_now(
        &self,
        agent: AgentKind,
        session: Option<&str>,
        selected: Option<&super::models::Model>,
    ) -> Vec<Value> {
        if agent == AgentKind::ClaudeCode && self.inner.enabled {
            let inner = Arc::clone(&self.inner);
            return self
                .inner
                .claude
                .effort_choices_cached(Some(Arc::new(move || {
                    for shared in inner.sessions.lock().values() {
                        let guard = shared.lock();
                        if guard.agent == AgentKind::ClaudeCode {
                            guard.bump();
                        }
                    }
                })));
        }
        if (agent == AgentKind::Antigravity && session.is_none())
            || (agent == AgentKind::Codex && selected.is_some_and(|model| model.native_effort))
        {
            return selected
                .into_iter()
                .flat_map(|model| &model.effort.choices)
                .map(|(id, label)| json!({"id":id,"label":label}))
                .collect();
        }
        self.menu_items(agent, session, "effort")
    }

    pub(super) async fn effort_choices(
        &self,
        agent: AgentKind,
        session: Option<&str>,
        selected: Option<&super::models::Model>,
    ) -> Vec<Value> {
        if agent == AgentKind::ClaudeCode && self.inner.enabled {
            return self.inner.claude.effort_choices().await;
        }
        if (agent == AgentKind::Antigravity && session.is_none())
            || (agent == AgentKind::Codex && selected.is_some_and(|model| model.native_effort))
        {
            return selected
                .into_iter()
                .flat_map(|model| &model.effort.choices)
                .map(|(id, label)| json!({"id":id,"label":label}))
                .collect();
        }
        self.menu_items(agent, session, "effort")
    }

    pub fn menu_items(&self, agent: AgentKind, session_id: Option<&str>, kind: &str) -> Vec<Value> {
        let session_items = session_id.and_then(|id| {
            let shared = self.get_session(id)?;
            let guard = shared.lock();
            match kind {
                "mode" if !guard.available_modes.is_empty() => Some(guard.available_modes.clone()),
                "model" if !guard.available_models.is_empty() => {
                    Some(guard.available_models.clone())
                }
                "effort" if !guard.available_efforts.is_empty() => {
                    Some(guard.available_efforts.clone())
                }
                _ => None,
            }
        });
        if let Some(items) = session_items {
            return items;
        }
        match (agent, kind) {
            (AgentKind::ClaudeCode, "mode") => vec![
                json!({"id": "default", "name": "Default"}),
                json!({"id": "acceptEdits", "name": "Accept Edits"}),
                json!({"id": "plan", "name": "Plan"}),
                json!({"id": "bypassPermissions", "name": "Bypass Permissions"}),
            ],
            (AgentKind::Codex, "mode") => vec![
                json!({"id": "on-request", "name": "Ask on Request"}),
                json!({"id": "never", "name": "Full Access (Auto)"}),
                json!({"id": "plan", "name": "Plan"}),
            ],
            (AgentKind::Antigravity, "mode") => vec![
                json!({"id": "default", "name": "Default"}),
                json!({"id": "auto", "name": "Auto"}),
                json!({"id": "plan", "name": "Plan"}),
            ],
            (AgentKind::Codex, "effort") => codex::DEFAULT_EFFORTS
                .into_iter()
                .map(|id| json!({"id":id,"label":id}))
                .collect(),
            _ => Vec::new(),
        }
    }
}

pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::transcript::ToolView;

    #[test]
    fn older_rollouts_cannot_hide_a_running_conversation_in_the_sidebar() {
        let hub = AgentHub::new();
        let row = |state, updated_ms| AgentSessionSummary {
            id: "codex:t".into(),
            agent: AgentKind::Codex,
            workspace: "/repo".into(),
            title: "chat".into(),
            state,
            updated_ms,
        };
        for rows in [
            vec![row("running", 2), row("idle", 1)],
            vec![row("idle", 1), row("running", 2)],
        ] {
            hub.inner.discovered.lock().insert(AgentKind::Codex, rows);
            let chats = hub.summaries();
            assert_eq!(chats.len(), 1);
            assert_eq!(chats[0].state, "running");
        }
    }

    #[test]
    fn session_id_prefixes_roundtrip_all_three_agents() {
        for kind in [
            AgentKind::ClaudeCode,
            AgentKind::Codex,
            AgentKind::Antigravity,
        ] {
            let formatted = kind.format_session_id("abc-123");
            assert_eq!(
                AgentKind::parse_session_id(&formatted),
                Some((kind, "abc-123"))
            );
        }
        assert_eq!(AgentKind::parse_session_id("plain-cursor-uuid"), None);
    }

    #[tokio::test]
    async fn antigravity_offers_no_thinking_levels_until_the_session_reports_them() {
        assert!(AgentHub::new()
            .effort_choices(AgentKind::Antigravity, None, None)
            .await
            .is_empty());
    }

    #[test]
    fn model_menu_has_no_hardcoded_official_cli_models() {
        let hub = AgentHub::new();
        for agent in [
            AgentKind::ClaudeCode,
            AgentKind::Codex,
            AgentKind::Antigravity,
        ] {
            assert!(hub.menu_items(agent, None, "model").is_empty());
        }
    }

    #[tokio::test]
    async fn a_fast_first_reply_still_has_a_completed_turn_diff_when_the_baseline_arrives_late() {
        let repo = crate::remote::git::tests::init_temp_repo().await;
        let mut session = AgentSessionState::new(
            "codex:fast".into(),
            AgentKind::Codex,
            repo.path().to_string_lossy().into_owned(),
            String::new(),
        );
        let (root, tree) = checkpoint::capture_tree_baseline(repo.path())
            .await
            .unwrap()
            .unwrap();
        session.transcript.start_turn("instant".into());
        std::fs::write(repo.path().join("README.md"), "instant reply\n").unwrap();
        session.finish_turn(None);
        let baseline = checkpoint::commit_baseline(&root, &tree, &session.id, "first")
            .await
            .unwrap();
        let mut events = session.notify.subscribe();
        session.record_first_checkpoint(baseline);
        assert!(
            session.pending_checkpoint.is_none(),
            "a finished turn cannot leave its baseline for the next turn"
        );
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while session.checkpoint_rev.load(Ordering::Relaxed) < 2 {
                events.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        let items = checkpoint::list(repo.path(), &session.id).await;
        assert_eq!(items.len(), 1);
        assert!(items[0].completed_ms.is_some());
        assert_eq!(items[0].files_changed, 1);
    }

    #[test]
    fn cancelled_turn_drops_its_pending_approvals_before_the_next_turn() {
        let mut session = AgentSessionState::new(
            "antigravity:x".into(),
            AgentKind::Antigravity,
            "/tmp".into(),
            String::new(),
        );
        session.transcript.start_turn("first".into());
        let (tx, mut rx) = mpsc::unbounded_channel();
        session.push_approval(
            AskedItem {
                id: "old".into(),
                kind: "command",
                subject: "test".into(),
                why: String::new(),
                questions: Vec::new(),
            },
            tx,
        );
        session.finish_turn(None);
        assert_eq!(session.state_label(), "idle");
        assert!(rx.is_closed());
        session.transcript.start_turn("second".into());
        assert!(!session.resolve_approval("old", Verdict::Approve));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn agent_session_approval_resolves_pending_prompt_and_notifies() {
        let hub = AgentHub::new();
        let shared = hub.get_or_create_session(
            "codex:t1",
            AgentKind::Codex,
            "/tmp/repo".into(),
            "test".into(),
        );
        let (tx, mut rx) = mpsc::unbounded_channel();
        {
            let mut guard = shared.lock();
            guard.transcript.start_turn("turn-1".into());
            guard.transcript.push_text_delta("hello ");
            guard.transcript.push_text_delta("world");
            guard.transcript.upsert_tool(
                "cmd-1".into(),
                ToolView {
                    kind: "run",
                    title: "Run".into(),
                    command: "ls".into(),
                    ..ToolView::default()
                },
                Vec::new(),
                Some("loading"),
            );
            guard.push_approval(
                AskedItem {
                    id: "req-1".into(),
                    kind: "command",
                    subject: "rm -rf /tmp/x".into(),
                    why: "cleanup".into(),
                    questions: Vec::new(),
                },
                tx,
            );
            assert_eq!(guard.state_label(), "waiting");
        }

        assert!(hub.respond("codex:t1", "req-1", Verdict::Approve));
        assert!(matches!(rx.try_recv(), Ok(Verdict::Approve)));

        let guard = shared.lock();
        assert_eq!(guard.state_label(), "running");
        assert_eq!(guard.transcript.status()["asked"], json!([]));
        assert_eq!(guard.transcript.rows().len(), 2);
    }
}
