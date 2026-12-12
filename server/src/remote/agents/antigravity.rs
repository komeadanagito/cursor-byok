//! Drives Antigravity via `agy acp` (Agent Client Protocol JSON-RPC 2.0 over stdio).
use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::{
    process::Child,
    sync::{mpsc, Mutex as AsyncMutex},
};
use uuid::Uuid;

const MAX_ACP_READ_BYTES: u64 = 2 * 1024 * 1024;

use crate::{Error, Result};

use super::{
    now_ms,
    process::{build_command, JsonRpcIncoming, JsonRpcProcess},
    AgentHub, AgentKind, AgentSessionSummary, SharedSession,
};
use crate::local_app::cli_tools::find_agy_executable;
use crate::remote::{
    sessions::Verdict,
    transcript::{tail, AskedItem, Todo, ToolView},
};

#[derive(Clone, Default)]
pub(super) struct AntigravityDriver {
    state: Arc<AgyState>,
}

#[derive(Default)]
struct AgyState {
    connect_lock: AsyncMutex<()>,
    client: Mutex<Option<AgyConnection>>,
    sessions: Mutex<HashMap<String, SharedSession>>,
    loaded: Mutex<HashSet<String>>,
    /// Per-session approval kinds the phone user marked "Always allow".
    always_allowed: Mutex<HashMap<String, HashSet<String>>>,
}

#[derive(Clone)]
struct AgyConnection {
    rpc: JsonRpcProcess,
    _child: Arc<Mutex<Child>>,
}

impl AntigravityDriver {
    pub fn is_available(&self) -> bool {
        find_agy_executable().is_some()
    }

    async fn ensure_connected(&self) -> Result<JsonRpcProcess> {
        if let Some(conn) = self.state.client.lock().as_ref() {
            return Ok(conn.rpc.clone());
        }
        let _guard = self.state.connect_lock.lock().await;
        if let Some(conn) = self.state.client.lock().as_ref() {
            return Ok(conn.rpc.clone());
        }
        let exe = find_agy_executable()
            .ok_or_else(|| Error::Config("agy (Antigravity CLI) is not installed".into()))?;
        let cmd = build_command(&exe, &["acp", "--stdio"], None);
        let (rpc, mut incoming, child) = JsonRpcProcess::spawn(cmd, "antigravity")?;
        rpc.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientInfo": {
                    "name": "cursor-byok",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "clientCapabilities": {
                    "fs": { "readTextFile": true, "writeTextFile": true },
                    "terminal": false
                }
            }),
        )
        .await?;

        let state = Arc::clone(&self.state);
        tokio::spawn(async move {
            while let Some(msg) = incoming.recv().await {
                match msg {
                    JsonRpcIncoming::Notification { method, params } => {
                        if method == "session/update" {
                            handle_session_update(&state, &params);
                        }
                    }
                    JsonRpcIncoming::Request { id, method, params } => {
                        handle_request(&state, id, &method, params);
                    }
                    JsonRpcIncoming::Closed => {
                        *state.client.lock() = None;
                        state.loaded.lock().clear();
                        let active: Vec<SharedSession> =
                            state.sessions.lock().values().cloned().collect();
                        for shared in active {
                            let mut guard = shared.lock();
                            if guard.transcript.running().is_some() {
                                guard
                                    .transcript
                                    .finish_turn(Some("Antigravity ACP connection closed".into()));
                                guard.updated_ms = now_ms();
                                guard.bump();
                            }
                        }
                        break;
                    }
                }
            }
        });

        *self.state.client.lock() = Some(AgyConnection {
            rpc: rpc.clone(),
            _child: Arc::new(Mutex::new(child)),
        });
        Ok(rpc)
    }

    pub async fn list_sessions(&self) -> Vec<AgentSessionSummary> {
        if !self.is_available() {
            return Vec::new();
        }
        let Ok(rpc) = self.ensure_connected().await else {
            return Vec::new();
        };
        let Ok(result) = rpc.request("session/list", json!({})).await else {
            return Vec::new();
        };
        let items = result
            .get("sessions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        items
            .into_iter()
            .filter_map(|item| {
                let raw_id = item.get("sessionId").and_then(Value::as_str)?.to_owned();
                let workspace = item
                    .get("cwd")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let title = item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(80)
                    .collect();
                let updated_ms = item
                    .get("updatedAt")
                    .and_then(Value::as_str)
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.timestamp_millis())
                    .unwrap_or_else(now_ms);
                Some(AgentSessionSummary {
                    id: AgentKind::Antigravity.format_session_id(&raw_id),
                    agent: AgentKind::Antigravity,
                    workspace,
                    title,
                    state: "idle",
                    updated_ms,
                })
            })
            .collect()
    }

    pub async fn attach(&self, raw_id: &str, shared: &SharedSession) -> Result<()> {
        self.state
            .sessions
            .lock()
            .insert(raw_id.to_owned(), Arc::clone(shared));
        let rpc = self.ensure_connected().await?;
        if !self.state.loaded.lock().contains(raw_id) {
            let cwd = shared.lock().workspace.clone();
            let effective_cwd = if cwd.is_empty() { "." } else { &cwd };
            // Prefer `session/resume` to preserve native prompt cache; fall back to `session/load`.
            let res = match rpc
                .request(
                    "session/resume",
                    json!({
                        "sessionId": raw_id,
                        "cwd": effective_cwd,
                        "mcpServers": [],
                    }),
                )
                .await
            {
                Ok(res) => res,
                Err(_) => {
                    rpc.request(
                        "session/load",
                        json!({
                            "sessionId": raw_id,
                            "cwd": effective_cwd,
                            "mcpServers": [],
                        }),
                    )
                    .await?
                }
            };
            self.state.loaded.lock().insert(raw_id.to_owned());
            apply_session_metadata(shared, &res);
        }
        let mut guard = shared.lock();
        guard.open = true;
        guard.bump();
        Ok(())
    }

    pub async fn create_and_send(
        &self,
        hub: &AgentHub,
        workspace: &str,
        text: &str,
        model: Option<&str>,
        mode: Option<&str>,
        effort: Option<&str>,
    ) -> Result<SharedSession> {
        let rpc = self.ensure_connected().await?;
        let res = rpc
            .request(
                "session/new",
                json!({
                    "cwd": workspace,
                    "mcpServers": [],
                }),
            )
            .await?;
        let raw_id = res
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Provider("antigravity session/new missing sessionId".into()))?
            .to_owned();
        self.state.loaded.lock().insert(raw_id.clone());

        let full_id = AgentKind::Antigravity.format_session_id(&raw_id);
        let title: String = text.chars().take(60).collect();
        let shared =
            hub.get_or_create_session(&full_id, AgentKind::Antigravity, workspace.into(), title);
        apply_session_metadata(&shared, &res);
        {
            let mut guard = shared.lock();
            guard.open = true;
            if let Some(m) = model {
                guard.model = Some(m.to_owned());
            }
            if let Some(md) = mode {
                guard.mode = Some(md.to_owned());
            }
            if let Some(ef) = effort {
                guard.effort = Some(ef.to_owned());
            }
        }
        self.state
            .sessions
            .lock()
            .insert(raw_id.clone(), Arc::clone(&shared));
        self.send(hub, &raw_id, &shared, text, model, mode, effort)
            .await?;
        Ok(shared)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send(
        &self,
        _hub: &AgentHub,
        raw_id: &str,
        shared: &SharedSession,
        text: &str,
        model: Option<&str>,
        mode: Option<&str>,
        effort: Option<&str>,
    ) -> Result<()> {
        let rpc = self.ensure_connected().await?;
        self.attach(raw_id, shared).await?;

        if let Some(mode) = mode.filter(|m| !m.is_empty()) {
            let _ = rpc
                .request(
                    "session/set_mode",
                    json!({ "sessionId": raw_id, "modeId": mode }),
                )
                .await;
        }
        if let Some(model) = model.filter(|m| !m.is_empty()) {
            let _ = rpc
                .request(
                    "session/set_model",
                    json!({ "sessionId": raw_id, "modelId": model }),
                )
                .await;
        }
        if let Some(effort) = effort.filter(|e| !e.is_empty()) {
            let config_id = shared
                .lock()
                .thought_config_id
                .clone()
                .unwrap_or_else(|| "thought_level".to_owned());
            let _ = rpc
                .request(
                    "session/set_config_option",
                    json!({
                        "sessionId": raw_id,
                        "configId": config_id,
                        "value": effort,
                    }),
                )
                .await;
            shared.lock().effort = Some(effort.to_owned());
        }

        {
            let mut guard = shared.lock();
            guard.transcript.said(text);
            guard.transcript.start_turn(Uuid::new_v4().to_string());
            guard.updated_ms = now_ms();
            if guard.title.is_empty() {
                guard.title = text.chars().take(60).collect();
            }
            guard.bump();
        }

        let rpc_clone = rpc.clone();
        let raw_id_owned = raw_id.to_owned();
        let text_owned = text.to_owned();
        let shared_clone = Arc::clone(shared);
        tokio::spawn(async move {
            let res = rpc_clone
                .request_with_timeout(
                    "session/prompt",
                    json!({
                        "sessionId": raw_id_owned,
                        "prompt": [{ "type": "text", "text": text_owned }],
                    }),
                    Duration::from_secs(3600),
                )
                .await;
            let mut guard = shared_clone.lock();
            match res {
                Ok(_) => guard.transcript.finish_turn(None),
                Err(err) => guard.transcript.finish_turn(Some(err.to_string())),
            }
            guard.updated_ms = now_ms();
            guard.bump();
        });

        Ok(())
    }

    pub async fn stop(&self, raw_id: &str) -> Result<()> {
        let rpc = self.ensure_connected().await?;
        rpc.notify("session/cancel", json!({ "sessionId": raw_id }))?;
        Ok(())
    }
}

fn apply_session_metadata(shared: &SharedSession, res: &Value) {
    let mut guard = shared.lock();
    if let Some(current_mode) = res.pointer("/modes/currentModeId").and_then(Value::as_str) {
        guard.mode = Some(current_mode.to_owned());
    }
    if let Some(modes) = res
        .pointer("/modes/availableModes")
        .and_then(Value::as_array)
    {
        guard.available_modes = modes
            .iter()
            .filter_map(|m| {
                let id = m.get("id").and_then(Value::as_str)?;
                let name = m.get("name").and_then(Value::as_str).unwrap_or(id);
                Some(json!({ "id": id, "name": name }))
            })
            .collect();
    }
    if let Some(current_model) = res
        .pointer("/models/currentModelId")
        .and_then(Value::as_str)
    {
        guard.model = Some(current_model.to_owned());
    }
    if let Some(models) = res
        .pointer("/models/availableModels")
        .and_then(Value::as_array)
    {
        guard.available_models = models
            .iter()
            .filter_map(|m| {
                let id = m.get("modelId").and_then(Value::as_str)?;
                let name = m.get("name").and_then(Value::as_str).unwrap_or(id);
                Some(json!({ "id": id, "label": name, "name": name }))
            })
            .collect();
    }
    if let Some(options) = res.get("configOptions").and_then(Value::as_array) {
        for opt in options {
            let id = opt.get("id").and_then(Value::as_str).unwrap_or_default();
            let category = opt
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if category == "thought_level"
                || id.eq_ignore_ascii_case("thought_level")
                || id.eq_ignore_ascii_case("reasoning_effort")
            {
                if !id.is_empty() {
                    guard.thought_config_id = Some(id.to_owned());
                }
                if let Some(cur) = opt.get("currentValue").and_then(Value::as_str) {
                    guard.effort = Some(cur.to_owned());
                }
                if let Some(vals) = opt.get("options").and_then(Value::as_array) {
                    let parsed: Vec<Value> = vals
                        .iter()
                        .filter_map(|v| {
                            let vid = v.get("value").and_then(Value::as_str)?;
                            let label = v.get("name").and_then(Value::as_str).unwrap_or(vid);
                            Some(json!({ "id": vid, "label": label }))
                        })
                        .collect();
                    if !parsed.is_empty() {
                        guard.available_efforts = parsed;
                    }
                }
            }
        }
    }
}

fn handle_session_update(state: &Arc<AgyState>, params: &Value) {
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(shared) = state.sessions.lock().get(session_id).cloned() else {
        return;
    };
    let Some(update) = params.get("update") else {
        return;
    };
    let kind = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut guard = shared.lock();
    match kind {
        "agent_message_chunk" => {
            if let Some(text) = update.pointer("/content/text").and_then(Value::as_str) {
                guard.transcript.push_text_delta(text);
            }
        }
        "agent_thought_chunk" => {
            if let Some(text) = update.pointer("/content/text").and_then(Value::as_str) {
                guard.transcript.push_thinking_delta(text);
            }
        }
        "user_message_chunk" => {
            if let Some(text) = update.pointer("/content/text").and_then(Value::as_str) {
                guard.transcript.said(text);
            }
        }
        "tool_call" | "tool_call_update" => {
            let id = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let title = update
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Tool")
                .to_owned();
            let acp_kind = update
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("other");
            let view_kind = match acp_kind {
                "execute" => "run",
                "edit" => "edit",
                "read" => "read",
                "search" => "search",
                _ => "tool",
            };
            let status = match update.get("status").and_then(Value::as_str) {
                Some("pending" | "in_progress") => Some("loading"),
                Some("failed") => Some("error"),
                _ => None,
            };
            let raw_input = update.get("rawInput");
            let command = raw_input
                .and_then(|r| {
                    r.get("command")
                        .or_else(|| r.get("cmd"))
                        .and_then(Value::as_str)
                })
                .unwrap_or_default()
                .to_owned();
            let (mut added, mut removed) = (None, None);
            let mut detail = String::new();
            let output = update
                .get("content")
                .and_then(Value::as_array)
                .map(|arr| {
                    let mut chunks = Vec::new();
                    for item in arr {
                        if item.get("type").and_then(Value::as_str) == Some("diff") {
                            let old_t = item
                                .get("oldText")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let new_t = item
                                .get("newText")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let (a, r) = count_diff_lines(old_t, new_t);
                            added = Some(added.unwrap_or(0) + a);
                            removed = Some(removed.unwrap_or(0) + r);
                        } else if let Some(text) =
                            item.pointer("/content/text").and_then(Value::as_str)
                        {
                            chunks.push(text.to_owned());
                        }
                    }
                    tail(&chunks.join("\n"))
                })
                .unwrap_or_default();
            if added.is_none() && removed.is_none() {
                if let Some((old_t, new_t)) = raw_input.and_then(|r| {
                    Some((
                        r.get("old_string")
                            .or_else(|| r.get("oldText"))
                            .and_then(Value::as_str)?,
                        r.get("new_string")
                            .or_else(|| r.get("newText"))
                            .and_then(Value::as_str)?,
                    ))
                }) {
                    let (a, r) = count_diff_lines(old_t, new_t);
                    added = Some(a);
                    removed = Some(r);
                }
            }
            let path = update
                .get("locations")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|l| l.get("path"))
                .and_then(Value::as_str)
                .or_else(|| {
                    raw_input.and_then(|r| {
                        r.get("path")
                            .or_else(|| r.get("file_path"))
                            .and_then(Value::as_str)
                    })
                })
                .unwrap_or_default()
                .to_owned();
            if view_kind == "search" {
                if let Some(q) = raw_input.and_then(|r| {
                    r.get("query")
                        .or_else(|| r.get("pattern"))
                        .and_then(Value::as_str)
                }) {
                    detail = q.to_owned();
                }
            }
            guard.transcript.upsert_tool(
                id,
                ToolView {
                    kind: view_kind,
                    title,
                    path,
                    detail,
                    command,
                    output,
                    added,
                    removed,
                },
                Vec::new(),
                status,
            );
        }
        "plan" => {
            let todos = update
                .get("entries")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|e| {
                            let text = e.get("content").and_then(Value::as_str)?.to_owned();
                            let state = match e.get("status").and_then(Value::as_str) {
                                Some("completed") => "completed",
                                Some("in_progress") => "in_progress",
                                _ => "pending",
                            };
                            Some(Todo { text, state })
                        })
                        .collect()
                })
                .unwrap_or_default();
            guard.transcript.upsert_tool(
                "acp-plan".into(),
                ToolView {
                    kind: "tool",
                    title: "Todos".into(),
                    ..ToolView::default()
                },
                todos,
                None,
            );
        }
        "current_mode_update" => {
            if let Some(mode) = update.get("currentModeId").and_then(Value::as_str) {
                guard.mode = Some(mode.to_owned());
            }
        }
        _ => {}
    }
    guard.bump();
}

fn handle_request(state: &Arc<AgyState>, rpc_id: Value, method: &str, params: Value) {
    match method {
        "session/request_permission" => {
            let session_id = params
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(shared) = state.sessions.lock().get(session_id).cloned() else {
                if let Some(conn) = state.client.lock().as_ref() {
                    let _ = conn
                        .rpc
                        .respond(rpc_id, json!({ "outcome": { "outcome": "cancelled" } }));
                }
                return;
            };
            let req_id = format!(
                "agy-req-{}",
                rpc_id
                    .as_u64()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| rpc_id.to_string())
            );
            let title = params
                .pointer("/toolCall/title")
                .and_then(Value::as_str)
                .unwrap_or("Tool permission")
                .to_owned();
            let acp_kind = params
                .pointer("/toolCall/kind")
                .and_then(Value::as_str)
                .unwrap_or("other");
            let kind = match acp_kind {
                "execute" => "command",
                "edit" => "write",
                "read" => "read",
                "delete" => "delete",
                _ => "tool",
            };
            let options = params
                .get("options")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let allow_once = options
                .iter()
                .find(|o| o.get("kind").and_then(Value::as_str) == Some("allow_once"))
                .and_then(|o| o.get("optionId").and_then(Value::as_str))
                .map(ToOwned::to_owned);
            let allow_always = options
                .iter()
                .find(|o| o.get("kind").and_then(Value::as_str) == Some("allow_always"))
                .and_then(|o| o.get("optionId").and_then(Value::as_str))
                .map(ToOwned::to_owned);
            let reject_once = options
                .iter()
                .find(|o| o.get("kind").and_then(Value::as_str) == Some("reject_once"))
                .and_then(|o| o.get("optionId").and_then(Value::as_str))
                .map(ToOwned::to_owned);

            let already_allowed = state
                .always_allowed
                .lock()
                .get(session_id)
                .is_some_and(|kinds| kinds.contains(kind));
            if already_allowed {
                if let Some(option_id) = allow_always.clone().or(allow_once.clone()) {
                    if let Some(conn) = state.client.lock().as_ref() {
                        let _ = conn.rpc.respond(
                            rpc_id,
                            json!({ "outcome": { "outcome": "selected", "optionId": option_id } }),
                        );
                    }
                    return;
                }
            }

            let (tx, mut rx) = mpsc::unbounded_channel::<Verdict>();
            shared.lock().push_approval(
                AskedItem {
                    id: req_id,
                    kind,
                    subject: title,
                    why: String::new(),
                    questions: Vec::new(),
                },
                tx,
            );

            let state = Arc::clone(state);
            let session_id_owned = session_id.to_owned();
            let kind_owned = kind.to_owned();
            tokio::spawn(async move {
                let verdict = rx.recv().await.unwrap_or(Verdict::Reject);
                if matches!(verdict, Verdict::Always) {
                    state
                        .always_allowed
                        .lock()
                        .entry(session_id_owned)
                        .or_default()
                        .insert(kind_owned);
                }
                let chosen = match verdict {
                    Verdict::Approve => allow_once.or(allow_always),
                    Verdict::Always => allow_always.or(allow_once),
                    Verdict::Reject | Verdict::Answers(_) => reject_once,
                };
                let outcome = match chosen {
                    Some(option_id) => json!({ "outcome": "selected", "optionId": option_id }),
                    None => json!({ "outcome": "cancelled" }),
                };
                if let Some(conn) = state.client.lock().as_ref() {
                    let _ = conn.rpc.respond(rpc_id, json!({ "outcome": outcome }));
                }
            });
        }
        "fs/read_text_file" => {
            let path = params
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let session_id = params.get("sessionId").and_then(Value::as_str);
            let resp = resolve_scoped_path(state, session_id, path, false).and_then(|resolved| {
                let meta = std::fs::metadata(&resolved).map_err(|e| e.to_string())?;
                if meta.len() > MAX_ACP_READ_BYTES {
                    return Err(format!(
                        "file exceeds {} byte ACP read limit",
                        MAX_ACP_READ_BYTES
                    ));
                }
                std::fs::read_to_string(&resolved)
                    .map(|content| json!({ "content": content }))
                    .map_err(|e| e.to_string())
            });
            if let Some(conn) = state.client.lock().as_ref() {
                match resp {
                    Ok(v) => {
                        let _ = conn.rpc.respond(rpc_id, v);
                    }
                    Err(msg) => {
                        let _ = conn.rpc.respond_error(rpc_id, -32000, &msg);
                    }
                }
            }
        }
        "fs/write_text_file" => {
            let path = params
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let session_id = params.get("sessionId").and_then(Value::as_str);
            let content = params
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let resp = resolve_scoped_path(state, session_id, path, true)
                .and_then(|resolved| std::fs::write(&resolved, content).map_err(|e| e.to_string()));
            if let Some(conn) = state.client.lock().as_ref() {
                match resp {
                    Ok(()) => {
                        let _ = conn.rpc.respond(rpc_id, json!({}));
                    }
                    Err(err) => {
                        let _ = conn.rpc.respond_error(rpc_id, -32000, &err);
                    }
                }
            }
        }
        _ => {
            if let Some(conn) = state.client.lock().as_ref() {
                let _ = conn
                    .rpc
                    .respond_error(rpc_id, -32601, "method not supported");
            }
        }
    }
}

fn count_diff_lines(old_text: &str, new_text: &str) -> (i32, i32) {
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len() - prefix
        && suffix < new_lines.len() - prefix
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let removed = (old_lines.len() - prefix - suffix) as i32;
    let added = (new_lines.len() - prefix - suffix) as i32;
    (added, removed)
}

fn resolve_scoped_path(
    state: &Arc<AgyState>,
    session_id: Option<&str>,
    raw_path: &str,
    for_write: bool,
) -> std::result::Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("path must not be empty".into());
    }
    let workspaces: Vec<PathBuf> = {
        let guard = state.sessions.lock();
        if let Some(sid) = session_id {
            guard
                .get(sid)
                .map(|s| s.lock().workspace.clone())
                .filter(|w| !w.is_empty())
                .map(|w| vec![PathBuf::from(w)])
                .unwrap_or_default()
        } else {
            guard
                .values()
                .map(|s| s.lock().workspace.clone())
                .filter(|w| !w.is_empty())
                .map(PathBuf::from)
                .collect()
        }
    };
    if workspaces.is_empty() {
        return Err("no active workspace scope for ACP file access".into());
    }
    for root in workspaces {
        let Ok(canon_root) = std::fs::canonicalize(&root) else {
            continue;
        };
        let candidate = if Path::new(trimmed).is_absolute() {
            PathBuf::from(trimmed)
        } else {
            canon_root.join(trimmed)
        };
        let resolved = if for_write && !candidate.exists() {
            let parent = candidate
                .parent()
                .ok_or_else(|| "invalid target path".to_owned())?;
            let canon_parent = std::fs::canonicalize(parent).map_err(|e| e.to_string())?;
            let file_name = candidate
                .file_name()
                .ok_or_else(|| "missing file name".to_owned())?;
            if Path::new(file_name)
                .components()
                .any(|c| matches!(c, Component::ParentDir))
            {
                return Err("path traversal rejected".into());
            }
            canon_parent.join(file_name)
        } else {
            match std::fs::canonicalize(&candidate) {
                Ok(p) => p,
                Err(_) => continue,
            }
        };
        if resolved.starts_with(&canon_root) {
            return Ok(resolved);
        }
    }
    Err("path is outside the active ACP workspace".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::agents::{AgentKind, AgentSessionState};

    #[test]
    fn scoped_path_rejects_escape_outside_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("hello.txt");
        std::fs::write(&inside, "ok").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        std::fs::write(&secret, "nope").unwrap();

        let state = Arc::new(AgyState::default());
        let session = Arc::new(Mutex::new(AgentSessionState::new(
            "antigravity:s1".into(),
            AgentKind::Antigravity,
            dir.path().to_string_lossy().into_owned(),
            "t".into(),
        )));
        state.sessions.lock().insert("s1".into(), session);

        assert!(resolve_scoped_path(&state, Some("s1"), "hello.txt", false).is_ok());
        assert!(resolve_scoped_path(&state, Some("s1"), "new.txt", true).is_ok());
        assert!(resolve_scoped_path(&state, Some("s1"), &secret.to_string_lossy(), false).is_err());
    }

    #[test]
    fn config_options_populate_thought_levels() {
        let session = Arc::new(Mutex::new(AgentSessionState::new(
            "antigravity:s1".into(),
            AgentKind::Antigravity,
            "/tmp".into(),
            "t".into(),
        )));
        apply_session_metadata(
            &session,
            &json!({
                "configOptions": [{
                    "id": "thought_level",
                    "category": "thought_level",
                    "currentValue": "high",
                    "options": [
                        { "value": "low", "name": "Low" },
                        { "value": "high", "name": "High" }
                    ]
                }]
            }),
        );
        let guard = session.lock();
        assert_eq!(guard.effort.as_deref(), Some("high"));
        assert_eq!(guard.available_efforts.len(), 2);
        assert_eq!(guard.thought_config_id.as_deref(), Some("thought_level"));
    }

    #[test]
    fn count_diff_lines_measures_changed_span() {
        assert_eq!(count_diff_lines("a\nb\nc", "a\nx\ny\nc"), (2, 1));
        assert_eq!(count_diff_lines("same", "same"), (0, 0));
    }
}
