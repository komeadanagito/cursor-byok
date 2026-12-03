//! Drives Codex via `codex app-server` JSON-RPC 2.0 over stdio.
use std::{collections::HashMap, path::PathBuf, sync::Arc};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::{
    process::Child,
    sync::{mpsc, Mutex as AsyncMutex},
};

use crate::{Error, Result};

use super::{
    now_ms,
    process::{build_command, resolve_executable, JsonRpcIncoming, JsonRpcProcess},
    AgentHub, AgentKind, AgentSessionSummary, SharedSession,
};
use crate::remote::{
    sessions::Verdict,
    transcript::{AskedItem, AskedOption, AskedQuestion, ToolView, Transcript},
};

#[derive(Clone, Default)]
pub(super) struct CodexDriver {
    state: Arc<CodexState>,
}

#[derive(Default)]
struct CodexState {
    connect_lock: AsyncMutex<()>,
    client: Mutex<Option<CodexConnection>>,
    sessions: Mutex<HashMap<String, SharedSession>>,
    active_turns: Mutex<HashMap<String, String>>,
    resumed: Mutex<std::collections::HashSet<String>>,
}

#[derive(Clone)]
struct CodexConnection {
    rpc: JsonRpcProcess,
    _child: Arc<Mutex<Child>>,
}

impl CodexDriver {
    pub fn is_available(&self) -> bool {
        resolve_executable("codex").is_some()
    }

    async fn ensure_connected(&self) -> Result<JsonRpcProcess> {
        if let Some(conn) = self.state.client.lock().as_ref() {
            return Ok(conn.rpc.clone());
        }
        let _guard = self.state.connect_lock.lock().await;
        if let Some(conn) = self.state.client.lock().as_ref() {
            return Ok(conn.rpc.clone());
        }
        let exe = resolve_executable("codex")
            .ok_or_else(|| Error::Config("codex CLI is not installed on PATH".into()))?;
        let cmd = build_command(&exe, &["app-server"], None);
        let (rpc, mut incoming, child) = JsonRpcProcess::spawn(cmd, "codex")?;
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
        rpc.request("initialize", init_params).await?;
        rpc.notify("initialized", json!({}))?;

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
                        *state.client.lock() = None;
                        state.resumed.lock().clear();
                        break;
                    }
                }
            }
        });

        *self.state.client.lock() = Some(CodexConnection {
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
        let Ok(result) = rpc.request("thread/list", json!({ "limit": 40 })).await else {
            return Vec::new();
        };
        let items = result
            .get("data")
            .or_else(|| result.get("threads"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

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
                    .or_else(|| item.get("preview"))
                    .and_then(Value::as_str)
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
        if !self.state.resumed.lock().contains(raw_id) {
            let res = rpc
                .request("thread/resume", json!({ "threadId": raw_id }))
                .await?;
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
            if guard.transcript.rows().is_empty() {
                if let Some(turns) = res.pointer("/thread/turns").and_then(Value::as_array) {
                    restore_turns(&mut guard.transcript, turns);
                }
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
        text: &str,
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
        let title: String = text.chars().take(60).collect();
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
        {
            let mut guard = shared.lock();
            guard.transcript.said(text);
            guard.transcript.start_turn(String::new());
            guard.updated_ms = now_ms();
            if guard.title.is_empty() {
                guard.title = text.chars().take(60).collect();
            }
            guard.bump();
        }
        let mut params = json!({
            "threadId": raw_id,
            "input": [{ "type": "text", "text": text }],
            "approvalPolicy": approval_policy(mode),
        });
        if let Some(model) = model {
            params["model"] = json!(model);
        }
        if let Some(effort) = effort {
            params["effort"] = json!(effort);
        }
        let res = rpc.request("turn/start", params).await?;
        if let Some(turn_id) = res.pointer("/turn/id").and_then(Value::as_str) {
            self.state
                .active_turns
                .lock()
                .insert(raw_id.to_owned(), turn_id.to_owned());
            shared.lock().transcript.start_turn(turn_id.to_owned());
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

fn approval_policy(mode: Option<&str>) -> &'static str {
    match mode {
        Some("never") => "never",
        Some("plan") => "on-request",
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
        }
        "turn/completed" => {
            state.active_turns.lock().remove(thread_id);
            let error = params
                .pointer("/turn/error/message")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            guard.transcript.finish_turn(error);
            guard.updated_ms = now_ms();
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
                    if !text.is_empty() {
                        transcript.said(&text);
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
                    if transcript.rows().last().is_none_or(|r| r.blocks.is_empty()) {
                        transcript.wrote(text);
                    }
                }
            }
        }
        "reasoning" => {
            if done {
                transcript.finish_thinking(None);
            }
        }
        "commandExecution" => {
            let command = item
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let output = item
                .get("aggregatedOutput")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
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
            let paths = item
                .get("changes")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|c| c.get("path"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let title = if paths.is_empty() {
                "Edit".into()
            } else {
                PathBuf::from(&paths)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Edit")
                    .to_owned()
            };
            transcript.upsert_tool(
                id,
                ToolView {
                    kind: "edit",
                    title,
                    path: paths,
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
