//! Coordinates local CLI agent drivers (Claude Code, Codex, Antigravity) for phone remote control.
pub(super) mod antigravity;
pub(super) mod claude;
pub(super) mod codex;
pub(super) mod process;

use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        atomic::{AtomicU64, Ordering},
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
    pub model_name: Option<String>,
    pub effort: Option<String>,
    pub open: bool,
    pub checkpoint_rev: u64,
}

pub(crate) struct AgentSessionState {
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
    pub available_models: Vec<Value>,
    pub available_modes: Vec<Value>,
    pub available_efforts: Vec<Value>,
    pub thought_config_id: Option<String>,
    pub pending_responders: HashMap<String, mpsc::UnboundedSender<Verdict>>,
    pub pending_checkpoint: Option<TurnCheckpoint>,
    pub checkpoint_rev: Arc<AtomicU64>,
    pub notify: watch::Sender<u64>,
}

impl AgentSessionState {
    pub fn new(id: String, agent: AgentKind, workspace: String, title: String) -> Self {
        Self {
            id,
            agent,
            workspace,
            title,
            updated_ms: now_ms(),
            transcript: Transcript::default(),
            mode: None,
            model: None,
            effort: None,
            open: false,
            available_models: Vec::new(),
            available_modes: Vec::new(),
            available_efforts: Vec::new(),
            thought_config_id: None,
            pending_responders: HashMap::new(),
            pending_checkpoint: None,
            checkpoint_rev: Arc::new(AtomicU64::new(0)),
            notify: watch::channel(0).0,
        }
    }

    pub fn bump(&self) {
        let next = self.notify.borrow().wrapping_add(1);
        let _ = self.notify.send(next);
    }

    pub fn set_pending_checkpoint(&mut self, baseline: TurnCheckpoint) {
        self.pending_checkpoint = Some(baseline);
        self.checkpoint_rev.fetch_add(1, Ordering::Relaxed);
        self.bump();
    }

    pub fn finish_turn(&mut self, error: Option<String>) {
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
                        let next = notify.borrow().wrapping_add(1);
                        let _ = notify.send(next);
                    }
                    Err(error) => {
                        tracing::debug!(%error, session_id, "capture after-turn checkpoint failed");
                    }
                }
            });
        }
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

    pub fn snapshot(&self) -> AgentChatSnapshot {
        AgentChatSnapshot {
            rows: self.transcript.rows().to_vec(),
            status: self.transcript.status(),
            mode: self.mode.clone(),
            model: self.model.clone(),
            model_name: self.model.clone(),
            effort: self.effort.clone(),
            open: self.open,
            checkpoint_rev: self.checkpoint_rev.load(Ordering::Relaxed),
        }
    }

    pub fn push_approval(&mut self, item: AskedItem, responder: mpsc::UnboundedSender<Verdict>) {
        self.pending_responders.insert(item.id.clone(), responder);
        self.transcript.push_asked(item);
        self.bump();
    }

    pub fn resolve_approval(&mut self, id: &str, verdict: Verdict) -> bool {
        let Some(tx) = self.pending_responders.remove(id) else {
            return false;
        };
        self.transcript.resolve_asked(id);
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
    discovered: Mutex<Vec<AgentSessionSummary>>,
    overview_tx: watch::Sender<u64>,
    claude: claude::ClaudeDriver,
    codex: codex::CodexDriver,
    antigravity: antigravity::AntigravityDriver,
}

impl Default for AgentHub {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentHub {
    pub fn new() -> Self {
        Self::with_enabled(true)
    }

    #[cfg(test)]
    pub fn disabled() -> Self {
        Self::with_enabled(false)
    }

    fn with_enabled(enabled: bool) -> Self {
        let (overview_tx, _) = watch::channel(0);
        Self {
            inner: Arc::new(HubInner {
                enabled,
                sessions: Mutex::new(BTreeMap::new()),
                discovered: Mutex::new(Vec::new()),
                overview_tx,
                claude: claude::ClaudeDriver::default(),
                codex: codex::CodexDriver::default(),
                antigravity: antigravity::AntigravityDriver::default(),
            }),
        }
    }

    pub fn subscribe_overview(&self) -> watch::Receiver<u64> {
        self.inner.overview_tx.subscribe()
    }

    pub fn availability(&self) -> Vec<AgentAvailability> {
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
                available: self.inner.antigravity.is_available(),
            },
        ]
    }

    pub fn any_available(&self) -> bool {
        self.inner.enabled
            && (self.inner.claude.is_available()
                || self.inner.codex.is_available()
                || self.inner.antigravity.is_available())
    }

    pub fn bump_overview(&self) {
        let next = self.inner.overview_tx.borrow().wrapping_add(1);
        let _ = self.inner.overview_tx.send(next);
    }

    pub async fn follow(&self) {
        self.refresh_discovered().await;
        let mut interval = tokio::time::interval(REFRESH_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            self.refresh_discovered().await;
        }
    }

    pub async fn refresh_discovered(&self) {
        let mut all = Vec::new();
        all.extend(self.inner.claude.list_sessions().await);
        all.extend(self.inner.codex.list_sessions().await);
        all.extend(self.inner.antigravity.list_sessions().await);
        *self.inner.discovered.lock() = all;
        self.bump_overview();
    }

    pub fn summaries(&self) -> Vec<AgentSessionSummary> {
        let mut by_id: BTreeMap<String, AgentSessionSummary> = BTreeMap::new();
        for item in self.inner.discovered.lock().iter() {
            by_id.insert(item.id.clone(), item.clone());
        }
        for (id, shared) in self.inner.sessions.lock().iter() {
            let guard = shared.lock();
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
        let shared = Arc::new(Mutex::new(AgentSessionState::new(
            id.to_owned(),
            agent,
            workspace,
            title,
        )));
        guard.insert(id.to_owned(), Arc::clone(&shared));
        shared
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
            .iter()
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
        match kind {
            AgentKind::ClaudeCode => self.inner.claude.attach(raw_id, &shared).await?,
            AgentKind::Codex => self.inner.codex.attach(raw_id, &shared).await?,
            AgentKind::Antigravity => self.inner.antigravity.attach(raw_id, &shared).await?,
        }
        Ok(shared)
    }

    pub async fn create_and_send(
        &self,
        agent: AgentKind,
        workspace: &str,
        text: &str,
        model: Option<&str>,
        mode: Option<&str>,
        effort: Option<&str>,
    ) -> Result<SharedSession> {
        let shared = match agent {
            AgentKind::ClaudeCode => {
                self.inner
                    .claude
                    .create_and_send(self, workspace, text, model, mode, effort)
                    .await?
            }
            AgentKind::Codex => {
                self.inner
                    .codex
                    .create_and_send(self, workspace, text, model, mode, effort)
                    .await?
            }
            AgentKind::Antigravity => {
                self.inner
                    .antigravity
                    .create_and_send(self, workspace, text, model, mode, effort)
                    .await?
            }
        };
        self.bump_overview();
        Ok(shared)
    }

    pub async fn send(
        &self,
        session_id: &str,
        text: &str,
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
                    .send(self, raw_id, &shared, text, model, mode, effort)
                    .await
            }
            AgentKind::Codex => {
                self.inner
                    .codex
                    .send(self, raw_id, &shared, text, model, mode, effort)
                    .await
            }
            AgentKind::Antigravity => {
                self.inner
                    .antigravity
                    .send(self, raw_id, &shared, text, model, mode, effort)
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
                json!({"id": "ask", "name": "Ask"}),
                json!({"id": "auto", "name": "Auto"}),
                json!({"id": "plan", "name": "Plan"}),
            ],
            (AgentKind::ClaudeCode, "model") => vec![
                json!({"id": "sonnet", "label": "Sonnet", "name": "Claude Sonnet"}),
                json!({"id": "opus", "label": "Opus", "name": "Claude Opus"}),
                json!({"id": "haiku", "label": "Haiku", "name": "Claude Haiku"}),
            ],
            (AgentKind::Codex, "model") => vec![
                json!({"id": "gpt-5.4", "label": "GPT-5.4", "name": "GPT-5.4"}),
                json!({"id": "gpt-5.3-codex", "label": "GPT-5.3 Codex", "name": "GPT-5.3 Codex"}),
                json!({"id": "o3", "label": "o3", "name": "OpenAI o3"}),
            ],
            (AgentKind::Antigravity, "model") => vec![
                json!({"id": "gemini-3-pro-high", "label": "Gemini 3 Pro", "name": "Gemini 3 Pro"}),
                json!({"id": "claude-sonnet-4-5", "label": "Claude Sonnet 4.5", "name": "Claude Sonnet 4.5"}),
            ],
            (_, "effort") => vec![
                json!({"id": "low"}),
                json!({"id": "medium"}),
                json!({"id": "high"}),
                json!({"id": "xhigh"}),
            ],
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
