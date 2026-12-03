//! Drives Antigravity via `agy acp` (Agent Client Protocol JSON-RPC 2.0 over stdio).
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::{
    process::Child,
    sync::{mpsc, Mutex as AsyncMutex},
};
use uuid::Uuid;

use crate::{Error, Result};

use super::{
    now_ms,
    process::{build_command, resolve_executable, JsonRpcIncoming, JsonRpcProcess},
    AgentHub, AgentKind, AgentSessionSummary, SharedSession,
};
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
    loaded: Mutex<std::collections::HashSet<String>>,
}

#[derive(Clone)]
struct AgyConnection {
    rpc: JsonRpcProcess,
    _child: Arc<Mutex<Child>>,
}

fn find_agy_executable() -> Option<PathBuf> {
    if let Some(path) = resolve_executable("agy") {
        return Some(path);
    }
    if let Some(home) = dirs::home_dir() {
        for rel in [
            ".antigravity/bin/agy.exe",
            ".antigravity/bin/agy",
            ".gemini/antigravity/bin/agy.exe",
            ".gemini/antigravity/bin/agy",
        ] {
            let candidate = home.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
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
        let gemini_dir = dirs::home_dir()
            .map(|h| h.join(".gemini").to_string_lossy().into_owned())
            .unwrap_or_else(|| ".gemini".into());
        let cmd = build_command(
            &exe,
            &[
                "acp",
                "--gemini-dir",
                &gemini_dir,
                "--app-data-dir",
                "antigravity-acp",
            ],
            None,
        );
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
            let res = rpc
                .request(
                    "session/load",
                    json!({
                        "sessionId": raw_id,
                        "cwd": if cwd.is_empty() { "." } else { &cwd },
                        "mcpServers": [],
                    }),
                )
                .await?;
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
        _effort: Option<&str>,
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
        }
        self.state
            .sessions
            .lock()
            .insert(raw_id.clone(), Arc::clone(&shared));
        self.send(hub, &raw_id, &shared, text, model, mode, None)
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
        _effort: Option<&str>,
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
            let output = update
                .get("content")
                .and_then(Value::as_array)
                .map(|arr| {
                    tail(
                        &arr.iter()
                            .filter_map(|c| c.pointer("/content/text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )
                })
                .unwrap_or_default();
            let path = update
                .get("locations")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|l| l.get("path"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            guard.transcript.upsert_tool(
                id,
                ToolView {
                    kind: view_kind,
                    title,
                    path,
                    output,
                    ..ToolView::default()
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
            tokio::spawn(async move {
                let verdict = rx.recv().await.unwrap_or(Verdict::Reject);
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
            let resp = match std::fs::read_to_string(path) {
                Ok(content) => Ok(json!({ "content": content })),
                Err(err) => Err(err.to_string()),
            };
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
            let content = params
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let resp = std::fs::write(path, content);
            if let Some(conn) = state.client.lock().as_ref() {
                match resp {
                    Ok(()) => {
                        let _ = conn.rpc.respond(rpc_id, json!({}));
                    }
                    Err(err) => {
                        let _ = conn.rpc.respond_error(rpc_id, -32000, &err.to_string());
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
