//! Drives Codex via `codex app-server` JSON-RPC 2.0 over stdio.
use std::{collections::HashMap, path::PathBuf, sync::Arc};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::sync::{mpsc, Mutex as AsyncMutex};
use tokio_util::sync::CancellationToken;

use crate::{Error, Result};

use super::{
    now_ms,
    process::{build_command, resolve_executable, JsonRpcIncoming, JsonRpcProcess, ManagedChild},
    AgentHub, AgentKind, AgentSessionSummary, Prompt, SharedSession,
};
use crate::remote::{
    models::Model,
    sessions::Verdict,
    transcript::{tail, AskedItem, AskedOption, AskedQuestion, Todo, ToolView, Transcript},
};

pub(super) const DEFAULT_EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];

// T3 CodexProvider.mapCodexModelCapabilities preserves the order reported by app-server.
fn listed_model(item: &Value) -> Option<Model> {
    let id = item["model"]
        .as_str()
        .or_else(|| item["id"].as_str())?
        .to_owned();
    let label = item["displayName"].as_str().unwrap_or(&id).to_owned();
    let mut model = Model::named(id.clone(), label, id);
    if let Some(efforts) = item["supportedReasoningEfforts"].as_array() {
        model.native_effort = true;
        for option in efforts {
            let Some(id) = option["reasoningEffort"]
                .as_str()
                .filter(|id| !id.is_empty())
            else {
                continue;
            };
            let label = match id {
                "none" => "None",
                "minimal" => "Minimal",
                "low" => "Low",
                "medium" => "Medium",
                "high" => "High",
                "xhigh" => "Extra High",
                "max" => "Max",
                "ultra" => "Ultra",
                "persistent" => "Persistent",
                other => other,
            };
            model.effort.choices.push((id.into(), label.into()));
        }
    } else {
        model.effort.choices = DEFAULT_EFFORTS
            .into_iter()
            .map(|id| (id.into(), id.into()))
            .collect();
    }
    model.effort.usual = item["defaultReasoningEffort"]
        .as_str()
        .filter(|id| model.effort.has(id))
        .map(str::to_owned);
    Some(model)
}

#[derive(Clone, Default)]
pub(super) struct CodexDriver {
    state: Arc<CodexState>,
}

#[derive(Default)]
struct CodexState {
    connect_lock: AsyncMutex<()>,
    shutdown: CancellationToken,
    client: Mutex<Option<CodexConnection>>,
    sessions: Mutex<HashMap<String, SharedSession>>,
    active_turns: Mutex<HashMap<String, String>>,
    observed: Mutex<HashMap<String, (PathBuf, std::time::SystemTime)>>,
    resumed: Mutex<std::collections::HashSet<String>>,
}

#[derive(Clone)]
struct CodexConnection {
    rpc: JsonRpcProcess,
    child: Arc<AsyncMutex<Option<ManagedChild>>>,
}

impl CodexState {
    fn disconnected(&self) {
        self.resumed.lock().clear();
        self.active_turns.lock().clear();
        for shared in self.sessions.lock().values() {
            let mut session = shared.lock();
            if !session.observing_codex && session.transcript.running().is_some() {
                session.finish_turn(Some("Codex app-server disconnected during the turn".into()));
            }
        }
        *self.client.lock() = None;
    }
}

// A separate app-server reports unfinished external turns as interrupted.
// Only lifecycle events count; never infer activity from message text.
fn rollout_running(path: &std::path::Path) -> bool {
    use std::io::{BufRead, BufReader, Read};
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    if !file
        .metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_secs() < 600)
    {
        return false;
    }
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut live = false;
    loop {
        line.clear();
        match reader.by_ref().take(4096).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            _ => (),
        }
        if !line.ends_with(b"\n") {
            if reader.skip_until(b'\n').is_err() {
                break;
            }
            continue;
        }
        if !line.windows(5).any(|w| w == b"task_" || w == b"turn_") {
            continue;
        }
        let Ok(record) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if record["type"] != "event_msg" {
            continue;
        }
        match record["payload"]["type"].as_str() {
            Some("task_started") => live = true,
            Some("task_complete" | "turn_aborted") => live = false,
            _ => (),
        }
    }
    live
}

impl CodexDriver {
    pub fn is_available(&self) -> bool {
        resolve_executable("codex").is_some()
    }

    pub async fn shutdown(&self) {
        self.state.shutdown.cancel();
        let _guard = self.state.connect_lock.lock().await;
        let conn = self.state.client.lock().take();
        if let Some(conn) = conn {
            if let Some(mut child) = conn.child.lock().await.take() {
                child.terminate().await;
            }
        }
    }

    async fn ensure_connected(&self) -> Result<JsonRpcProcess> {
        if self.state.shutdown.is_cancelled() {
            return Err(Error::Config("Agent workspace is shutting down".into()));
        }
        if let Some(conn) = self.state.client.lock().as_ref() {
            return Ok(conn.rpc.clone());
        }
        let _guard = self.state.connect_lock.lock().await;
        if self.state.shutdown.is_cancelled() {
            return Err(Error::Config("Agent workspace is shutting down".into()));
        }
        if let Some(conn) = self.state.client.lock().as_ref() {
            return Ok(conn.rpc.clone());
        }
        let exe = resolve_executable("codex")
            .ok_or_else(|| Error::Config("codex CLI is not installed on PATH".into()))?;
        let cmd = build_command(&exe, &["app-server"], None);
        let (rpc, mut incoming, mut child) = JsonRpcProcess::spawn(cmd, "codex")?;
        let init_params = json!({
            "clientInfo": {
                "name": "cursor-byok",
                "title": "Cursor BYOK",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "capabilities": {
                "experimentalApi": true
            }
        });
        let init_result = tokio::select! {
            biased;
            () = self.state.shutdown.cancelled() => Err(Error::Config("Agent workspace is shutting down".into())),
            res = rpc.request("initialize", init_params) => res,
        };
        if let Err(error) = init_result.and_then(|_| rpc.notify("initialized", json!({}))) {
            child.terminate().await;
            return Err(error);
        }

        let state = Arc::clone(&self.state);
        tokio::spawn(async move {
            while let Some(msg) = incoming.recv().await {
                match msg {
                    JsonRpcIncoming::Notification { method, params } => {
                        handle_notification(&state, &method, &params);
                    }
                    JsonRpcIncoming::Request { id, method, params } => {
                        handle_request(&state, id, &method, params);
                    }
                    JsonRpcIncoming::Closed => {
                        state.disconnected();
                        break;
                    }
                }
            }
        });

        *self.state.client.lock() = Some(CodexConnection {
            rpc: rpc.clone(),
            child: Arc::new(AsyncMutex::new(Some(child))),
        });
        Ok(rpc)
    }

    pub async fn model_list(&self) -> Result<Vec<Model>> {
        let rpc = self.ensure_connected().await?;
        let mut params = json!({});
        let mut seen = std::collections::HashSet::new();
        let mut choices = Vec::new();
        loop {
            let result = rpc.request("model/list", params).await?;
            choices.extend(
                result["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(listed_model),
            );
            let Some(cursor) = result["nextCursor"].as_str().filter(|c| !c.is_empty()) else {
                return Ok(choices);
            };
            if !seen.insert(cursor.to_owned()) {
                return Err(Error::Provider(
                    "Codex model/list repeated a pagination cursor".into(),
                ));
            }
            params = json!({"cursor":cursor});
        }
    }

    pub async fn list_sessions(&self) -> Vec<AgentSessionSummary> {
        let Ok(rpc) = self.ensure_connected().await else {
            return Vec::new();
        };
        let Ok(result) = rpc.request("thread/list", json!({ "limit": 40 })).await else {
            return Vec::new();
        };
        let items = result
            .get("data")
            .or_else(|| result.get("threads"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        tokio::task::spawn_blocking(move || {
            items
                .into_iter()
                .filter_map(|item| {
                    let raw_id = item.get("id").and_then(Value::as_str)?.to_owned();
                    let workspace = item
                        .get("cwd")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let title = item
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.trim().is_empty())
                        .or_else(|| item["preview"].as_str())
                        .unwrap_or("")
                        .chars()
                        .take(80)
                        .collect::<String>();
                    let updated_ms = item
                        .get("updatedAt")
                        .and_then(Value::as_i64)
                        .map(|ts| if ts < 10_000_000_000 { ts * 1000 } else { ts })
                        .unwrap_or_else(now_ms);
                    Some(AgentSessionSummary {
                        id: AgentKind::Codex.format_session_id(&raw_id),
                        agent: AgentKind::Codex,
                        workspace,
                        title,
                        state: if item.pointer("/status/type").and_then(Value::as_str)
                            == Some("active")
                            || item["path"]
                                .as_str()
                                .is_some_and(|path| rollout_running(std::path::Path::new(path)))
                        {
                            "running"
                        } else {
                            "idle"
                        },
                        updated_ms,
                    })
                })
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    pub async fn follow_history(&self) {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let sessions = self.state.sessions.lock().clone();
            for (id, shared) in sessions {
                if shared.lock().notify.receiver_count() > 0 {
                    let _ = self.attach(&id, &shared).await;
                }
            }
        }
    }

    pub async fn attach(&self, raw_id: &str, shared: &SharedSession) -> Result<()> {
        if self.state.resumed.lock().contains(raw_id) || shared.lock().rewound() {
            return Ok(());
        }
        let last = self.state.observed.lock().get(raw_id).cloned();
        if let Some((path, time)) = last {
            if tokio::fs::metadata(path)
                .await
                .and_then(|m| m.modified())
                .ok()
                == Some(time)
                && {
                    let guard = shared.lock();
                    guard.open
                        && !(time.elapsed().is_ok_and(|age| age.as_secs() >= 600)
                            && guard.transcript.running().is_some())
                }
            {
                return Ok(());
            }
        }
        let rpc = self.ensure_connected().await?;
        let started = std::time::SystemTime::now();
        let res = rpc
            .request(
                "thread/read",
                json!({"threadId":raw_id,"includeTurns":true}),
            )
            .await?;
        let thread = &res["thread"];
        let turns = thread["turns"]
            .as_array()
            .ok_or_else(|| Error::Provider("codex thread/read missing turns".into()))?;
        let mut live = thread["status"]["type"] == "active"
            || turns
                .last()
                .is_some_and(|turn| turn["status"] == "inProgress");
        if let Some(path) = thread["path"].as_str().map(PathBuf::from) {
            if let Ok(time) = tokio::fs::metadata(&path).await.and_then(|m| m.modified()) {
                let source = path.clone();
                live |= tokio::task::spawn_blocking(move || rollout_running(&source))
                    .await
                    .unwrap_or(false);
                // A write racing the RPC must trigger another read on the next tick.
                if time < started {
                    self.state
                        .observed
                        .lock()
                        .insert(raw_id.into(), (path, time));
                }
            }
        }
        let mut transcript = Transcript::default();
        restore_turns(&mut transcript, turns);
        if live {
            transcript.start_turn(raw_id.to_owned())
        }
        self.state
            .sessions
            .lock()
            .insert(raw_id.into(), shared.clone());
        let mut guard = shared.lock();
        if self.state.resumed.lock().contains(raw_id) || guard.rewound() {
            return Ok(());
        }
        if let Some(cwd) = thread["cwd"].as_str().filter(|s| !s.is_empty()) {
            guard.workspace = cwd.into()
        }
        if let Some(ts) = thread["updatedAt"].as_i64() {
            guard.updated_ms = ts.saturating_mul(1000)
        }
        guard.open = true;
        guard.observing_codex = true;
        guard.transcript = transcript;
        guard.bump();
        Ok(())
    }

    async fn resume(&self, raw_id: &str, shared: &SharedSession) -> Result<()> {
        self.state
            .sessions
            .lock()
            .insert(raw_id.to_owned(), Arc::clone(shared));
        let rpc = self.ensure_connected().await?;
        if !self.state.resumed.lock().contains(raw_id) {
            let res = rpc.request("thread/resume", resume_params(raw_id)).await?;
            self.state.resumed.lock().insert(raw_id.to_owned());
            let mut guard = shared.lock();
            if let Some(cwd) = res
                .pointer("/thread/cwd")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                guard.workspace = cwd.to_owned();
            }
            if let Some(model) = res.get("model").and_then(Value::as_str) {
                guard.model = Some(model.to_owned());
            }
            if let Some(effort) = res.get("reasoningEffort").and_then(Value::as_str) {
                guard.effort = Some(effort.to_owned());
            }
            guard.observing_codex = false;
            if let Some(turns) = res.pointer("/thread/turns").and_then(Value::as_array) {
                guard.transcript = Transcript::default();
                restore_turns(&mut guard.transcript, turns);
            }
            guard.open = true;
            guard.bump();
        }
        Ok(())
    }

    pub async fn create_and_send(
        &self,
        hub: &AgentHub,
        workspace: &str,
        prompt: Prompt<'_>,
        model: Option<&str>,
        mode: Option<&str>,
        effort: Option<&str>,
    ) -> Result<SharedSession> {
        let rpc = self.ensure_connected().await?;
        let mut params = json!({
            "cwd": workspace,
            "approvalPolicy": approval_policy(mode),
            "sandbox": sandbox_mode(mode),
        });
        if let Some(model) = model {
            params["model"] = json!(model);
        }
        let res = rpc.request("thread/start", params).await?;
        let raw_id = res
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Provider("codex thread/start missing thread.id".into()))?
            .to_owned();
        self.state.resumed.lock().insert(raw_id.clone());

        let full_id = AgentKind::Codex.format_session_id(&raw_id);
        let title: String = prompt.text.chars().take(60).collect();
        let shared = hub.get_or_create_session(&full_id, AgentKind::Codex, workspace.into(), title);
        {
            let mut guard = shared.lock();
            guard.open = true;
            guard.model = model.map(ToOwned::to_owned).or_else(|| {
                res.get("model")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            });
            guard.mode = mode.map(ToOwned::to_owned);
            guard.effort = effort.map(ToOwned::to_owned);
        }
        self.state
            .sessions
            .lock()
            .insert(raw_id.clone(), Arc::clone(&shared));
        self.send(hub, &raw_id, &shared, prompt, model, mode, effort)
            .await?;
        Ok(shared)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send(
        &self,
        _hub: &AgentHub,
        raw_id: &str,
        shared: &SharedSession,
        prompt: Prompt<'_>,
        model: Option<&str>,
        mode: Option<&str>,
        effort: Option<&str>,
    ) -> Result<()> {
        let rpc = self.ensure_connected().await?;
        self.resume(raw_id, shared).await?;
        let params = turn_start_params(raw_id, prompt, model, mode, effort);
        {
            let mut guard = shared.lock();
            prompt.authorize()?;
            guard
                .transcript
                .said_with_uploads(prompt.text, prompt.images);
            guard.transcript.start_turn(String::new());
            guard.updated_ms = now_ms();
            if guard.title.is_empty() {
                guard.title = prompt.text.chars().take(60).collect();
            }
            guard.bump();
        }
        let res = match rpc.request("turn/start", params).await {
            Ok(res) => res,
            Err(error) => {
                shared.lock().finish_turn(Some(error.to_string()));
                return Err(error);
            }
        };
        // A very short turn can complete before the RPC response is scheduled.
        let mut guard = shared.lock();
        if guard.transcript.running() == Some("") {
            let Some(turn_id) = res.pointer("/turn/id").and_then(Value::as_str) else {
                guard.finish_turn(Some("Codex turn/start returned no turn id".into()));
                return Ok(());
            };
            self.state
                .active_turns
                .lock()
                .insert(raw_id.to_owned(), turn_id.to_owned());
            guard.transcript.start_turn(turn_id.to_owned());
            guard.bump();
        }
        Ok(())
    }

    pub async fn stop(&self, raw_id: &str) -> Result<()> {
        let rpc = self.ensure_connected().await?;
        let turn_id = self
            .state
            .active_turns
            .lock()
            .get(raw_id)
            .cloned()
            .unwrap_or_default();
        if turn_id.is_empty() {
            return Ok(());
        }
        rpc.request(
            "turn/interrupt",
            json!({ "threadId": raw_id, "turnId": turn_id }),
        )
        .await?;
        Ok(())
    }
}

// Ported from T3 Code CodexAdapter.ts (7f1fc05d), codexLoadPermissions.
// Codex can restart an active goal before turn/start applies the selected policy.
// Opening history has no explicit authorization to write.
fn resume_params(raw_id: &str) -> Value {
    json!({"threadId":raw_id,"sandbox":"read-only","approvalPolicy":"on-request","approvalsReviewer":"user"})
}

// T3 Code buildCodexTurnStartParams and codexRuntimeModeTurnDefaults,
// with QueryOne's existing approval choices and mode IDs.
fn turn_start_params(
    raw_id: &str,
    prompt: Prompt<'_>,
    model: Option<&str>,
    mode: Option<&str>,
    effort: Option<&str>,
) -> Value {
    let mut params = json!({
        "threadId": raw_id,
        "input":prompt.content(AgentKind::Codex),
        "approvalsReviewer": "user",
        "sandboxPolicy": {"type": match mode {
            Some("plan") => "readOnly",
            Some("never") => "dangerFullAccess",
            _ => "workspaceWrite",
        }},
        "approvalPolicy": approval_policy(mode),
    });
    if let Some(model) = model {
        params["model"] = json!(model);
    }
    if let Some(effort) = effort {
        params["effort"] = json!(effort);
    }
    params
}

fn approval_policy(mode: Option<&str>) -> &'static str {
    match mode {
        Some("never") => "never",
        _ => "on-request",
    }
}

fn sandbox_mode(mode: Option<&str>) -> &'static str {
    match mode {
        Some("never") => "danger-full-access",
        Some("plan") => "read-only",
        _ => "workspace-write",
    }
}

fn handle_notification(state: &Arc<CodexState>, method: &str, params: &Value) {
    let thread_id = params
        .get("threadId")
        .or_else(|| params.pointer("/turn/threadId"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(shared) = state.sessions.lock().get(thread_id).cloned() else {
        return;
    };
    let mut guard = shared.lock();
    match method {
        "turn/started" => {
            let turn_id = params
                .pointer("/turn/id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            state
                .active_turns
                .lock()
                .insert(thread_id.to_owned(), turn_id.clone());
            guard.transcript.start_turn(turn_id);
            guard.updated_ms = now_ms();
        }
        "turn/completed" => {
            state.active_turns.lock().remove(thread_id);
            let error = params
                .pointer("/turn/error/message")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            match params.pointer("/turn/status").and_then(Value::as_str) {
                Some("interrupted" | "cancelled") => guard.cancel_turn(),
                Some("failed") if error.is_none() => {
                    guard.finish_turn(Some("Codex turn failed".into()))
                }
                _ => guard.finish_turn(error),
            }
        }
        "error" => {
            if params.get("willRetry").and_then(Value::as_bool) == Some(true) {
                return;
            }
            state.active_turns.lock().remove(thread_id);
            let message = params
                .pointer("/error/message")
                .or_else(|| params.get("error"))
                .or_else(|| params.get("message"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Codex turn failed")
                .to_owned();
            guard.finish_turn(Some(message));
            return;
        }
        "item/agentMessage/delta" => {
            if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                guard.transcript.push_text_delta(delta);
            }
        }
        "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
            if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                guard.transcript.push_thinking_delta(delta);
            }
        }
        "item/commandExecution/outputDelta" => {
            if let (Some(item_id), Some(delta)) = (
                params.get("itemId").and_then(Value::as_str),
                params.get("delta").and_then(Value::as_str),
            ) {
                guard.transcript.append_tool_output(item_id, delta);
            }
        }
        "item/fileChange/outputDelta" => {
            if let (Some(item_id), Some(delta)) = (
                params.get("itemId").and_then(Value::as_str),
                params.get("delta").and_then(Value::as_str),
            ) {
                if guard.transcript.existing_tool_row(item_id).is_none() {
                    guard.transcript.upsert_tool(
                        item_id.to_owned(),
                        ToolView {
                            kind: "edit",
                            title: "Edit".into(),
                            ..ToolView::default()
                        },
                        Vec::new(),
                        Some("loading"),
                    );
                }
                guard.transcript.append_tool_output(item_id, delta);
            }
        }
        "item/plan/delta" => {
            if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                let item_id = params
                    .get("itemId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .unwrap_or("codex-plan");
                if guard.transcript.existing_tool_row(item_id).is_none() {
                    guard.transcript.upsert_tool(
                        item_id.to_owned(),
                        ToolView {
                            kind: "tool",
                            title: "Plan".into(),
                            ..ToolView::default()
                        },
                        Vec::new(),
                        Some("loading"),
                    );
                }
                guard.transcript.append_tool_output(item_id, delta);
            }
        }
        "turn/plan/updated" => {
            let explanation = params
                .get("explanation")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let todos: Vec<Todo> = params
                .get("plan")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|entry| {
                            let text = entry
                                .get("step")
                                .or_else(|| entry.get("content"))
                                .and_then(Value::as_str)?
                                .to_owned();
                            let state = match entry.get("status").and_then(Value::as_str) {
                                Some("completed") => "completed",
                                Some("inProgress" | "in_progress" | "running") => "running",
                                Some("cancelled" | "canceled") => "cancelled",
                                _ => "pending",
                            };
                            Some(Todo { text, state })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !todos.is_empty() || !explanation.is_empty() {
                let plan_id = params
                    .get("turnId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|id| format!("codex-plan:{id}"))
                    .unwrap_or_else(|| "codex-plan".into());
                guard.transcript.upsert_tool(
                    plan_id,
                    ToolView {
                        kind: "tool",
                        title: "Todos".into(),
                        detail: explanation,
                        ..ToolView::default()
                    },
                    todos,
                    None,
                );
            }
        }
        "item/started" | "item/completed" => {
            let done = method == "item/completed";
            if let Some(item) = params.get("item") {
                apply_item(&mut guard.transcript, item, done);
            }
        }
        _ => {}
    }
    guard.bump();
}

fn handle_request(state: &Arc<CodexState>, rpc_id: Value, method: &str, params: Value) {
    let thread_id = params
        .get("threadId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let Some(shared) = state.sessions.lock().get(&thread_id).cloned() else {
        if let Some(conn) = state.client.lock().as_ref() {
            let _ = conn
                .rpc
                .respond_error(rpc_id, -32601, "session not attached");
        }
        return;
    };
    let req_id = format!(
        "codex-req-{}",
        rpc_id
            .as_u64()
            .map(|n| n.to_string())
            .unwrap_or_else(|| rpc_id.to_string())
    );

    let item = match method {
        "item/commandExecution/requestApproval" => {
            let command = params
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let reason = params
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            AskedItem {
                id: req_id.clone(),
                kind: "command",
                subject: command,
                why: reason,
                questions: Vec::new(),
            }
        }
        "item/fileChange/requestApproval" => {
            let reason = params
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            AskedItem {
                id: req_id.clone(),
                kind: "write",
                subject: params
                    .get("grantRoot")
                    .and_then(Value::as_str)
                    .unwrap_or("Workspace files")
                    .to_owned(),
                why: reason,
                questions: Vec::new(),
            }
        }
        "item/tool/requestUserInput" => {
            let questions = params
                .get("questions")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|q| {
                            let qid = q.get("id").and_then(Value::as_str)?.to_owned();
                            let text = q
                                .get("question")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            let options = q
                                .get("options")
                                .and_then(Value::as_array)
                                .map(|opts| {
                                    opts.iter()
                                        .filter_map(|opt| {
                                            let label = opt.get("label").and_then(Value::as_str)?;
                                            Some(AskedOption {
                                                id: label.to_owned(),
                                                label: label.to_owned(),
                                            })
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            Some(AskedQuestion {
                                id: qid,
                                text,
                                multiple: false,
                                options,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            AskedItem {
                id: req_id.clone(),
                kind: "questions",
                subject: String::new(),
                why: String::new(),
                questions,
            }
        }
        _ => {
            if let Some(conn) = state.client.lock().as_ref() {
                let _ = conn
                    .rpc
                    .respond_error(rpc_id, -32601, "unsupported request");
            }
            return;
        }
    };

    let (tx, mut rx) = mpsc::unbounded_channel::<Verdict>();
    shared.lock().push_approval(item, tx);

    let state = Arc::clone(state);
    let method = method.to_owned();
    tokio::spawn(async move {
        let verdict = rx.recv().await.unwrap_or(Verdict::Reject);
        let response = match method.as_str() {
            "item/tool/requestUserInput" => match verdict {
                Verdict::Answers(answers) => {
                    let mut map = serde_json::Map::new();
                    for ans in answers {
                        let mut vals = ans.options;
                        if !ans.text.trim().is_empty() {
                            vals.push(ans.text);
                        }
                        map.insert(ans.question, json!({ "answers": vals }));
                    }
                    json!({ "answers": map })
                }
                _ => json!({ "answers": {} }),
            },
            _ => {
                let decision = match verdict {
                    Verdict::Approve => "accept",
                    Verdict::Always => "acceptForSession",
                    Verdict::Reject | Verdict::Answers(_) => "decline",
                };
                json!({ "decision": decision })
            }
        };
        if let Some(conn) = state.client.lock().as_ref() {
            let _ = conn.rpc.respond(rpc_id, response);
        }
    });
}

fn restore_turns(transcript: &mut Transcript, turns: &[Value]) {
    for turn in turns {
        if let Some(items) = turn.get("items").and_then(Value::as_array) {
            for item in items {
                let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
                if kind == "userMessage" {
                    let text = extract_user_message_text(item);
                    let images = item["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|p| matches!(p["type"].as_str(), Some("image" | "localImage")))
                        .count();
                    if !text.is_empty() || images > 0 {
                        transcript.said_with_images(&text, images);
                        for block in item["content"].as_array().into_iter().flatten() {
                            if block["type"] == "image" {
                                if let Some((header, data)) = block["url"]
                                    .as_str()
                                    .and_then(|url| url.split_once(";base64,"))
                                {
                                    if header.starts_with("data:image/") {
                                        transcript.attach_encoded_image(data);
                                    }
                                }
                            }
                        }
                    }
                } else {
                    apply_item(transcript, item, true);
                }
            }
        }
    }
}

fn extract_user_message_text(item: &Value) -> String {
    item.get("content")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn apply_item(transcript: &mut Transcript, item: &Value, done: bool) {
    let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let status = if !done {
        Some("loading")
    } else if item.get("status").and_then(Value::as_str) == Some("failed") {
        Some("error")
    } else {
        None
    };

    match kind {
        "agentMessage" => {
            if done {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    transcript.complete_text(text);
                }
            } else {
                transcript.finish_streaming_reply();
            }
        }
        "reasoning" => {
            if done {
                transcript.finish_thinking(None);
            }
        }
        "commandExecution" => {
            let existing = transcript.existing_tool_row(&id).map(|(t, _)| t.clone());
            let command = item
                .get("command")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| existing.as_ref().map(|t| t.command.clone()))
                .unwrap_or_default();
            let output = item
                .get("aggregatedOutput")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(tail)
                .or_else(|| existing.as_ref().map(|t| t.output.clone()))
                .unwrap_or_default();
            transcript.upsert_tool(
                id,
                ToolView {
                    kind: "run",
                    title: "Run".into(),
                    command,
                    output,
                    ..ToolView::default()
                },
                Vec::new(),
                status,
            );
        }
        "fileChange" => {
            let existing = transcript.existing_tool_row(&id).map(|(t, _)| t.clone());
            let paths = item
                .get("changes")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|c| c.get("path"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| existing.as_ref().map(|t| t.path.clone()))
                .unwrap_or_default();
            let title = if paths.is_empty() {
                existing
                    .as_ref()
                    .map(|t| t.title.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Edit".into())
            } else {
                PathBuf::from(&paths)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Edit")
                    .to_owned()
            };
            let output = existing.map(|t| t.output).unwrap_or_default();
            transcript.upsert_tool(
                id,
                ToolView {
                    kind: "edit",
                    title,
                    path: paths,
                    output,
                    ..ToolView::default()
                },
                Vec::new(),
                status,
            );
        }
        "plan" => {
            let existing = transcript.existing_tool_row(&id).map(|(t, _)| t.clone());
            let output = item
                .get("text")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(tail)
                .or_else(|| existing.map(|t| t.output))
                .unwrap_or_default();
            transcript.upsert_tool(
                id,
                ToolView {
                    kind: "tool",
                    title: "Plan".into(),
                    output,
                    ..ToolView::default()
                },
                Vec::new(),
                status,
            );
        }
        "mcpToolCall" => {
            let tool_name = item
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or("MCP Tool")
                .to_owned();
            let server = item
                .get("server")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            transcript.upsert_tool(
                id,
                ToolView {
                    kind: "tool",
                    title: tool_name,
                    detail: server,
                    ..ToolView::default()
                },
                Vec::new(),
                status,
            );
        }
        "webSearch" => {
            let query = item
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            transcript.upsert_tool(
                id,
                ToolView {
                    kind: "search",
                    title: "Search".into(),
                    detail: query,
                    ..ToolView::default()
                },
                Vec::new(),
                status,
            );
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_image_history_enables_previews_but_local_paths_are_never_exposed() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let encoded = STANDARD.encode(png.into_inner());
        let mut transcript = Transcript::default();
        restore_turns(
            &mut transcript,
            &[json!({"items":[{"type":"userMessage","content":[
                {"type":"image","url":format!("data:image/png;base64,{encoded}")},
                {"type":"localImage","path":"/private/photo.jpg"}
            ]}]})],
        );
        let rows = serde_json::to_value(transcript.rows()).unwrap();
        assert_eq!(rows[0]["images"], 2);
        assert_eq!(rows[0]["imageIds"].as_array().unwrap().len(), 1);
        assert!(!rows.to_string().contains(&encoded));
        assert!(!rows.to_string().contains("private"));
    }

    #[test]
    fn image_only_history_exposes_the_count_and_no_data_url() {
        let mut transcript = Transcript::default();
        restore_turns(
            &mut transcript,
            &[
                json!({"items":[{"type":"userMessage","content":[{"type":"image","url":"data:image/png;base64,secret"}]}]}),
            ],
        );
        let rows = serde_json::to_value(transcript.rows()).unwrap();
        assert_eq!(rows[0]["images"], 1);
        assert!(!rows.to_string().contains("secret"));
    }

    #[test]
    fn resumed_turns_replace_the_previous_sandbox_even_after_full_access() {
        for (mode, sandbox) in [
            (Some("plan"), "readOnly"),
            (Some("on-request"), "workspaceWrite"),
            (None, "workspaceWrite"),
            (Some("never"), "dangerFullAccess"),
        ] {
            let turn = turn_start_params("t", Prompt::text("hello"), None, mode, None);
            assert_eq!(turn["sandboxPolicy"]["type"], sandbox);
            assert_eq!(turn["approvalsReviewer"], "user");
        }
    }

    #[test]
    fn opening_history_cannot_resume_an_active_goal_with_write_access() {
        assert_eq!(resume_params("t")["sandbox"], "read-only");
    }

    #[cfg(unix)]
    #[test]
    fn external_turn_stays_live_until_completion_or_abort() {
        use std::io::Write;
        let mut file = tempfile::NamedTempFile::new().unwrap();
        for (event, active) in [
            ("task_started", true),
            ("token_count", true),
            ("task_complete", false),
            ("task_started", true),
            ("turn_aborted", false),
        ] {
            writeln!(
                file,
                "{}",
                json!({"type":"event_msg","payload":{"type":event}})
            )
            .unwrap();
            assert_eq!(rollout_running(file.path()), active);
        }
    }

    #[tokio::test]
    async fn external_writer_history_refreshes_without_claiming_the_thread() {
        let driver = CodexDriver::default();
        let script = r#"
            for n in 1 2; do
              read -r line
              case "$line" in *thread/read*) ;; *) exit 1;; esac
              if [ "$n" = 1 ]; then status=inProgress; else status=completed; fi
              echo '{"id":'$n',"result":{"thread":{"turns":[{"status":"'$status'","items":[{"type":"agentMessage","text":"reply'$n'"}]}]}}}'
            done
        "#;
        let mut cmd = build_command(std::path::Path::new("/bin/sh"), &["-ec", script], None);
        cmd.env_clear();
        let (rpc, _incoming, child) = JsonRpcProcess::spawn(cmd, "fixture").unwrap();
        *driver.state.client.lock() = Some(CodexConnection {
            rpc,
            child: Arc::new(AsyncMutex::new(Some(child))),
        });
        let hub = AgentHub::new();
        let shared =
            hub.get_or_create_session("codex:t", AgentKind::Codex, "/tmp".into(), String::new());
        driver.attach("t", &shared).await.unwrap();
        assert_eq!(shared.lock().state_label(), "running");
        assert_eq!(shared.lock().snapshot().status["externalRunning"], true);
        driver.attach("t", &shared).await.unwrap();
        let guard = shared.lock();
        assert_eq!(guard.state_label(), "idle");
        assert_eq!(guard.transcript.rows().len(), 1);
        assert_eq!(guard.transcript.rows()[0].text(), "reply2");
    }

    #[tokio::test]
    async fn losing_access_during_thread_resume_must_not_start_the_queued_turn() {
        let driver = CodexDriver::default();
        let script = r#"
            read -r line
            case "$line" in *thread/resume*) ;; *) exit 1;; esac
            echo '{"id":1,"result":{}}'
            read -r line
            case "$line" in *turn/start*'"text":"desktop"'*) ;; *) exit 1;; esac
            echo '{"id":2,"result":{"turn":{"id":"local"}}}'
        "#;
        let mut cmd = build_command(std::path::Path::new("/bin/sh"), &["-ec", script], None);
        cmd.env_clear();
        let (rpc, _incoming, child) = JsonRpcProcess::spawn(cmd, "fixture").unwrap();
        *driver.state.client.lock() = Some(CodexConnection {
            rpc,
            child: Arc::new(AsyncMutex::new(Some(child))),
        });
        let hub = AgentHub::new();
        let shared =
            hub.get_or_create_session("codex:t", AgentKind::Codex, "/tmp".into(), String::new());
        let grant = tokio_util::sync::CancellationToken::new();
        let prompt = Prompt {
            grant: &grant,
            ..Prompt::text("phone")
        };
        let (result, ()) = tokio::join!(biased;
            driver.send(&hub, "t", &shared, prompt, None, None, None),
            async { grant.cancel() }
        );
        assert!(result.is_err());
        assert!(shared.lock().transcript.rows().is_empty());
        driver
            .send(
                &hub,
                "t",
                &shared,
                Prompt::text("desktop"),
                None,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(shared.lock().transcript.running(), Some("local"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn official_model_menu_includes_models_after_the_first_page() {
        let driver = CodexDriver::default();
        let mut cmd = build_command(
            std::path::Path::new("/bin/sh"),
            &[
                "-ec",
                r#"
            read -r line
            echo '{"id":1,"result":{"data":[{"model":"one"}],"nextCursor":"next"}}'
            read -r line
            case "$line" in *model/list*'"cursor":"next"'*) ;; *) exit 1;; esac
            echo '{"id":2,"result":{"data":[{"model":"two","displayName":"Second","supportedReasoningEfforts":[{"reasoningEffort":"xhigh"}],"defaultReasoningEffort":"xhigh"}],"nextCursor":null}}'
        "#,
            ],
            None,
        );
        cmd.env_clear();
        let (rpc, _incoming, child) = JsonRpcProcess::spawn(cmd, "fixture").unwrap();
        *driver.state.client.lock() = Some(CodexConnection {
            rpc,
            child: Arc::new(AsyncMutex::new(Some(child))),
        });
        let models = driver.model_list().await.unwrap();
        assert_eq!(models.len(), 2);
        assert!(!models[0].native_effort);
        assert!(models[1].native_effort);
        assert_eq!(
            serde_json::to_value(&models[1]).unwrap(),
            json!({"id":"two","label":"Second","name":"two"})
        );
        assert_eq!(models[1].effort.usual.as_deref(), Some("xhigh"));
    }

    #[tokio::test]
    async fn drafts_and_live_sessions_distinguish_an_empty_effort_menu_from_missing_capabilities() {
        let missing = listed_model(&json!({"model":"missing"})).unwrap();
        let limited = listed_model(&json!({
            "model":"limited",
            "supportedReasoningEfforts":[
                {"reasoningEffort":"minimal"},
                {"reasoningEffort":"xhigh"},
                {"reasoningEffort":"custom"}
            ],
            "defaultReasoningEffort":"xhigh"
        }))
        .unwrap();
        let without = listed_model(&json!({
            "model":"without",
            "supportedReasoningEfforts":[],
            "defaultReasoningEffort":"medium"
        }))
        .unwrap();
        let invalid = listed_model(&json!({
            "model":"invalid-default",
            "supportedReasoningEfforts":[{"reasoningEffort":"low"}],
            "defaultReasoningEffort":"high"
        }))
        .unwrap();
        assert_eq!(without.effort.usual, None);
        assert_eq!(invalid.effort.usual, None);
        let hub = AgentHub::new();
        for session in [None, Some("codex:active")] {
            let choices = hub
                .effort_choices(AgentKind::Codex, session, Some(&limited))
                .await;
            assert_eq!(
                choices,
                vec![
                    json!({"id":"minimal","label":"Minimal"}),
                    json!({"id":"xhigh","label":"Extra High"}),
                    json!({"id":"custom","label":"custom"})
                ]
            );
            assert!(hub
                .effort_choices(AgentKind::Codex, session, Some(&without))
                .await
                .is_empty());
            assert_eq!(
                hub.effort_choices(AgentKind::Codex, session, Some(&invalid))
                    .await,
                vec![json!({"id":"low","label":"Low"})]
            );
            let fallback = hub
                .effort_choices(AgentKind::Codex, session, Some(&missing))
                .await;
            assert!(fallback
                .iter()
                .map(|item| item["id"].as_str().unwrap())
                .eq(["low", "medium", "high", "xhigh"]));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_targets_the_running_turn_and_clears_it_on_disconnect() {
        let driver = CodexDriver::default();
        let mut cmd = build_command(
            std::path::Path::new("/bin/sh"),
            &[
                "-ec",
                r#"
            read -r line
            case "$line" in *turn/interrupt*'"threadId":"t"'*'"turnId":"turn-2"'*) ;; *) exit 1;; esac
            echo '{"id":1,"result":{}}'
        "#,
            ],
            None,
        );
        cmd.env_clear();
        let (rpc, mut incoming, child) = JsonRpcProcess::spawn(cmd, "fixture").unwrap();
        *driver.state.client.lock() = Some(CodexConnection {
            rpc,
            child: Arc::new(AsyncMutex::new(Some(child))),
        });
        driver
            .state
            .active_turns
            .lock()
            .insert("t".into(), "turn-2".into());
        driver.stop("t").await.unwrap();
        assert!(matches!(
            incoming.recv().await,
            Some(JsonRpcIncoming::Closed)
        ));
        driver.state.disconnected();
        assert!(driver.state.active_turns.lock().is_empty());
        assert!(driver.state.client.lock().is_none());
    }

    #[test]
    fn interrupted_codex_turns_are_not_reported_as_completed_work() {
        let state = Arc::new(CodexState::default());
        let shared = AgentHub::new().get_or_create_session(
            "codex:t",
            AgentKind::Codex,
            String::new(),
            String::new(),
        );
        shared.lock().transcript.start_turn("turn".into());
        state.sessions.lock().insert("t".into(), shared.clone());
        handle_notification(
            &state,
            "turn/completed",
            &json!({
                "threadId":"t", "turn":{"id":"turn", "status":"interrupted"}
            }),
        );
        assert_eq!(shared.lock().state_label(), "idle");
        assert!(shared.lock().last_outcome.is_none());
    }

    #[test]
    fn disconnected_codex_does_not_leave_a_turn_spinning() {
        let state = CodexState::default();
        let shared = AgentHub::new().get_or_create_session(
            "codex:t",
            AgentKind::Codex,
            String::new(),
            String::new(),
        );
        shared.lock().transcript.start_turn("turn".into());
        state.sessions.lock().insert("t".into(), shared.clone());
        state.disconnected();
        let status = shared.lock().snapshot().status;
        assert_eq!(status["running"], false);
        assert!(status["error"].as_str().unwrap().contains("Codex"));
    }

    #[test]
    fn codex_error_notification_finishes_turn_unless_retrying() {
        let state = Arc::new(CodexState::default());
        let shared = AgentHub::new().get_or_create_session(
            "codex:err",
            AgentKind::Codex,
            String::new(),
            String::new(),
        );
        shared.lock().transcript.start_turn("t1".into());
        state.sessions.lock().insert("err".into(), shared.clone());
        state.active_turns.lock().insert("err".into(), "t1".into());

        handle_notification(
            &state,
            "error",
            &json!({"threadId": "err", "error": {"message": "temporary"}, "willRetry": true}),
        );
        assert_eq!(
            shared.lock().snapshot().status["running"],
            true,
            "retryable error must keep the turn running"
        );

        handle_notification(
            &state,
            "error",
            &json!({"threadId": "err", "error": {"message": "quota exceeded"}, "willRetry": false}),
        );
        let status = shared.lock().snapshot().status;
        assert_eq!(status["running"], false);
        assert_eq!(status["error"], "quota exceeded");
        assert!(!state.active_turns.lock().contains_key("err"));
    }

    #[test]
    fn codex_preserves_streamed_outputs_consecutive_messages_and_plan_deltas() {
        let state = Arc::new(CodexState::default());
        let shared = AgentHub::new().get_or_create_session(
            "codex:deltas",
            AgentKind::Codex,
            String::new(),
            String::new(),
        );
        state
            .sessions
            .lock()
            .insert("deltas".into(), shared.clone());

        // 1. Command outputDelta preserved when item/completed omits aggregatedOutput.
        handle_notification(
            &state,
            "item/started",
            &json!({"threadId":"deltas","item":{"id":"cmd-1","type":"commandExecution","command":"cargo test"}}),
        );
        handle_notification(
            &state,
            "item/commandExecution/outputDelta",
            &json!({"threadId":"deltas","itemId":"cmd-1","delta":"live stdout\n"}),
        );
        handle_notification(
            &state,
            "item/completed",
            &json!({"threadId":"deltas","item":{"id":"cmd-1","type":"commandExecution","command":"cargo test"}}),
        );

        // 2. Consecutive agentMessage completions are never dropped.
        handle_notification(
            &state,
            "item/completed",
            &json!({"threadId":"deltas","item":{"id":"m1","type":"agentMessage","text":"First"}}),
        );
        handle_notification(
            &state,
            "item/completed",
            &json!({"threadId":"deltas","item":{"id":"m2","type":"agentMessage","text":"Second"}}),
        );

        // 3. fileChange outputDelta streams into edit tool and survives completion.
        handle_notification(
            &state,
            "item/started",
            &json!({"threadId":"deltas","item":{"id":"fc-1","type":"fileChange","changes":[{"path":"src/main.rs"}]}}),
        );
        handle_notification(
            &state,
            "item/fileChange/outputDelta",
            &json!({"threadId":"deltas","itemId":"fc-1","delta":"+fn edited() {}\n"}),
        );
        handle_notification(
            &state,
            "item/completed",
            &json!({"threadId":"deltas","item":{"id":"fc-1","type":"fileChange","changes":[{"path":"src/main.rs"}]}}),
        );

        // 4. item/plan/delta and turn/plan/updated populate plan output and todos.
        handle_notification(
            &state,
            "item/plan/delta",
            &json!({"threadId":"deltas","itemId":"plan-1","delta":"1. Inspect\n2. Fix\n"}),
        );
        handle_notification(
            &state,
            "item/completed",
            &json!({"threadId":"deltas","item":{"id":"plan-1","type":"plan"}}),
        );
        handle_notification(
            &state,
            "turn/plan/updated",
            &json!({
                "threadId":"deltas",
                "turnId":"turn-1",
                "plan":[
                    {"step":"Inspect","status":"completed"},
                    {"step":"Fix","status":"inProgress"}
                ]
            }),
        );

        let rows = shared.lock().snapshot().rows;
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].tool().unwrap().output, "live stdout\n");
        assert_eq!(rows[0].status(), None);
        assert_eq!(rows[1].text(), "First");
        assert_eq!(rows[2].text(), "Second");
        assert_eq!(rows[3].tool().unwrap().output, "+fn edited() {}\n");
        assert_eq!(rows[4].tool().unwrap().output, "1. Inspect\n2. Fix\n");
        assert_eq!(rows[4].status(), None);
        assert_eq!(rows[5].todos().len(), 2);
        assert_eq!(rows[5].todos()[0].state, "completed");
        assert_eq!(rows[5].todos()[1].state, "running");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_send_bumps_notify_after_recording_turn_id() {
        let driver = CodexDriver::default();
        let script = r#"
            read -r line
            case "$line" in *thread/resume*) ;; *) exit 1;; esac
            echo '{"id":1,"result":{}}'
            read -r line
            case "$line" in *turn/start*) ;; *) exit 1;; esac
            sleep 0.15
            echo '{"id":2,"result":{"turn":{"id":"turn-real"}}}'
        "#;
        let mut cmd = build_command(std::path::Path::new("/bin/sh"), &["-ec", script], None);
        cmd.env_clear();
        let (rpc, _incoming, child) = JsonRpcProcess::spawn(cmd, "fixture").unwrap();
        *driver.state.client.lock() = Some(CodexConnection {
            rpc,
            child: Arc::new(AsyncMutex::new(Some(child))),
        });
        let hub = AgentHub::new();
        let shared =
            hub.get_or_create_session("codex:bump", AgentKind::Codex, "/tmp".into(), String::new());
        let mut notify = shared.lock().notify.subscribe();
        let send_fut = driver.send(&hub, "bump", &shared, Prompt::text("hi"), None, None, None);
        let observer = async {
            // Wait for the initial start_turn("") bump, then assert another bump arrives when turn-real lands.
            loop {
                notify.changed().await.unwrap();
                if shared.lock().transcript.running() == Some("") {
                    break;
                }
            }
            tokio::time::timeout(std::time::Duration::from_secs(2), notify.changed())
                .await
                .expect("recording turn_id from turn/start must bump subscribers")
                .unwrap();
            assert_eq!(shared.lock().transcript.running(), Some("turn-real"));
        };
        let (send_res, ()) = tokio::join!(send_fut, observer);
        send_res.unwrap();
    }
}
