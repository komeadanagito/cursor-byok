//! Drives Antigravity via `agy acp` (Agent Client Protocol JSON-RPC 2.0 over stdio).
use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::sync::{mpsc, Mutex as AsyncMutex};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const MAX_ACP_READ_BYTES: u64 = 2 * 1024 * 1024;

use crate::{Error, Result};

use super::{
    now_ms,
    process::{build_command, JsonRpcIncoming, JsonRpcProcess, ManagedChild},
    AgentHub, AgentKind, AgentSessionSummary, Prompt, SharedSession,
};
use crate::local_app::cli_tools::find_agy_executable;
use crate::remote::{
    sessions::Verdict,
    transcript::{tail, AskedItem, Todo, ToolView, Transcript},
};

#[derive(Clone, Default)]
pub(super) struct AntigravityDriver {
    state: Arc<AgyState>,
    store: Option<crate::store::Store>,
}

#[derive(Default)]
struct AgyState {
    connect_lock: AsyncMutex<()>,
    shutdown: CancellationToken,
    client: Mutex<Option<AgyConnection>>,
    sessions: Mutex<HashMap<String, SharedSession>>,
    loaded: Mutex<HashSet<String>>,
    /// Sessions that have completed an initial `session/load` or `session/new` so reconnects may use `session/resume`.
    history_complete: Mutex<HashSet<String>>,
    supports_images: std::sync::atomic::AtomicBool,
}

/// Clears partial replay rows if `session/load` fails, times out, or is cancelled mid-stream.
struct LoadRollbackGuard {
    state: Arc<AgyState>,
    raw_id: String,
    shared: SharedSession,
    armed: bool,
}

impl Drop for LoadRollbackGuard {
    fn drop(&mut self) {
        if self.armed {
            self.state.sessions.lock().remove(&self.raw_id);
            let mut guard = self.shared.lock();
            guard.transcript = Transcript::default();
            guard.bump();
        }
    }
}

#[derive(Clone)]
struct AgyConnection {
    rpc: JsonRpcProcess,
    child: Arc<AsyncMutex<Option<ManagedChild>>>,
}

impl AntigravityDriver {
    pub(super) fn new(store: Option<crate::store::Store>) -> Self {
        Self {
            store,
            ..Self::default()
        }
    }

    pub async fn is_available(&self) -> bool {
        if self.state.client.lock().is_some() {
            return true;
        }
        self.executable().await.is_ok()
    }

    async fn executable(&self) -> Result<PathBuf> {
        if let Some(store) = &self.store {
            let custom = store.acp_catalog().await?.and_then(|c| c.binary_path);
            if let Some(path) = custom
                .as_deref()
                .map(str::trim)
                .filter(|path| !path.is_empty())
            {
                let path = std::path::absolute(path)?;
                if !path.is_file() {
                    return Err(Error::Config("The configured Antigravity CLI is missing. Check the ACP channel path on the computer".into()));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if path.metadata()?.permissions().mode() & 0o111 == 0 {
                        return Err(Error::Config(
                            "The configured Antigravity CLI is not executable".into(),
                        ));
                    }
                }
                return Ok(path);
            }
        }
        find_agy_executable()
            .ok_or_else(|| Error::Config("agy (Antigravity CLI) is not installed".into()))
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
        // A path change must not interrupt a running turn or redirect an approval.
        let exe = self.executable().await?;
        let mut cmd = build_command(&exe, &["acp"], None);
        cmd.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
        let (rpc, mut incoming, mut child) = JsonRpcProcess::spawn(cmd, "antigravity")?;
        let init_result = tokio::select! {
            biased;
            () = self.state.shutdown.cancelled() => Err(Error::Config("Agent workspace is shutting down".into())),
            res = rpc.request(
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
            ) => res,
        };
        let init = match init_result {
            Ok(init) => init,
            Err(error) => {
                child.terminate().await;
                return Err(error);
            }
        };

        self.state.supports_images.store(
            init.pointer("/agentCapabilities/promptCapabilities/image")
                .and_then(Value::as_bool)
                == Some(true),
            std::sync::atomic::Ordering::Release,
        );
        *self.state.client.lock() = Some(AgyConnection {
            rpc: rpc.clone(),
            child: Arc::new(AsyncMutex::new(Some(child))),
        });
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
                        state.loaded.lock().clear();
                        let active: Vec<SharedSession> =
                            state.sessions.lock().values().cloned().collect();
                        for shared in active {
                            let mut guard = shared.lock();
                            if guard.transcript.running().is_some() {
                                guard.finish_turn(Some("Antigravity ACP connection closed".into()));
                            }
                        }
                        *state.client.lock() = None;
                        break;
                    }
                }
            }
        });

        Ok(rpc)
    }

    pub async fn list_sessions(&self) -> Vec<AgentSessionSummary> {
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
            // ACP v1 replays history only on load. Only reconnect after a completed load/new may use resume.
            let use_resume = self.state.history_complete.lock().contains(raw_id);
            let method = if use_resume {
                "session/resume"
            } else {
                "session/load"
            };
            let mut rollback = if !use_resume {
                shared.lock().transcript = Transcript::default();
                Some(LoadRollbackGuard {
                    state: Arc::clone(&self.state),
                    raw_id: raw_id.to_owned(),
                    shared: Arc::clone(shared),
                    armed: true,
                })
            } else {
                None
            };
            let res = rpc
                .request(
                    method,
                    json!({
                        "sessionId":raw_id,"cwd":effective_cwd,"mcpServers":[]
                    }),
                )
                .await?;
            if let Some(guard) = rollback.as_mut() {
                guard.armed = false;
            }
            if !use_resume {
                shared.lock().transcript.finish_replay();
            }
            self.state.history_complete.lock().insert(raw_id.to_owned());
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
        prompt: Prompt<'_>,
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
        self.state.history_complete.lock().insert(raw_id.clone());
        self.state.loaded.lock().insert(raw_id.clone());

        let full_id = AgentKind::Antigravity.format_session_id(&raw_id);
        let title: String = prompt.text.chars().take(60).collect();
        let shared =
            hub.get_or_create_session(&full_id, AgentKind::Antigravity, workspace.into(), title);
        apply_session_metadata(&shared, &res);
        shared.lock().open = true;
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
        if !prompt.images.is_empty()
            && !self
                .state
                .supports_images
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(Error::Provider(
                "Antigravity ACP does not support image prompts".into(),
            ));
        }
        self.attach(raw_id, shared).await?;

        if let Some(mode) = mode.filter(|m| !m.is_empty()) {
            rpc.request(
                "session/set_mode",
                json!({"sessionId":raw_id,"modeId":mode}),
            )
            .await?;
            shared.lock().mode = Some(mode.to_owned());
        }
        let mut effort = effort;
        // T3 Code provider-acp/server/adapter.ts selects the model via its advertised config.
        if let Some(model) = model.filter(|m| !m.is_empty()) {
            let (config, changed) = {
                let guard = shared.lock();
                if !guard.available_models.is_empty()
                    && !guard
                        .available_models
                        .iter()
                        .any(|entry| entry["id"] == model)
                {
                    return Err(Error::Provider(format!(
                        "Antigravity model '{model}' is unavailable for this account"
                    )));
                }
                (
                    guard.model_config_id.clone(),
                    guard.model.as_deref() != Some(model),
                )
            };
            let result = if let Some(id) = config {
                rpc.request(
                    "session/set_config_option",
                    json!({"sessionId":raw_id,"configId":id,"value":model}),
                )
                .await?
            } else {
                rpc.request(
                    "session/set_model",
                    json!({"sessionId":raw_id,"modelId":model}),
                )
                .await?
            };
            apply_session_metadata(shared, &result);
            let reported = result["configOptions"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|opt| opt["id"] == "model")
                .and_then(|opt| opt["currentValue"].as_str())
                .or_else(|| {
                    result
                        .pointer("/models/currentModelId")
                        .and_then(Value::as_str)
                })
                .or_else(|| result["currentModelId"].as_str())
                .filter(|m| !m.is_empty());
            let mut guard = shared.lock();
            guard.model = Some(reported.unwrap_or(model).to_owned());
            if let Some(actual) = reported.filter(|id| *id != model) {
                if guard.selected_model.as_ref().is_some_and(|m| m.id == model) {
                    guard.selected_model = None;
                }
                guard.bump();
                return Err(Error::Provider(format!(
                    "Antigravity selected model {actual} instead of requested {model}"
                )));
            }
            if changed && result["configOptions"].is_array() {
                effort = effort
                    .filter(|id| guard.available_efforts.iter().any(|item| item["id"] == *id));
            }
        }
        if let Some(effort) = effort.filter(|e| !e.is_empty()) {
            let config_id = shared.lock().thought_config_id.clone().ok_or_else(|| {
                Error::Provider("Antigravity session has no thinking level option".into())
            })?;
            let result = rpc
                .request(
                    "session/set_config_option",
                    json!({"sessionId":raw_id,"configId":config_id,"value":effort}),
                )
                .await?;
            apply_session_metadata(shared, &result);
            shared.lock().effort = Some(effort.to_owned());
        }

        let turn_id = Uuid::new_v4().to_string();
        let params = json!({"sessionId":raw_id,"prompt":prompt.content(AgentKind::Antigravity)});
        let response;
        {
            let mut guard = shared.lock();
            prompt.authorize()?;
            response = rpc.begin_request("session/prompt", params, Duration::from_secs(3600))?;
            guard
                .transcript
                .said_with_uploads(prompt.text, prompt.images);
            guard.transcript.start_turn(turn_id.clone());
            guard.updated_ms = now_ms();
            if guard.title.is_empty() {
                guard.title = prompt.text.chars().take(60).collect();
            }
            guard.bump();
        }

        let shared_clone = Arc::clone(shared);
        tokio::spawn(async move {
            let res = response.await;
            let mut guard = shared_clone.lock();
            if guard.transcript.running() != Some(turn_id.as_str()) {
                return;
            }
            match res {
                Ok(response) if response["stopReason"] == "cancelled" => guard.cancel_turn(),
                Ok(_) => guard.finish_turn(None),
                Err(err) => guard.finish_turn(Some(err.to_string())),
            }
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
        if options.iter().any(|opt| opt["id"] == "model") {
            guard.effort = None;
            guard.available_efforts.clear();
            guard.thought_config_id = None;
        }
        for opt in options {
            let id = opt.get("id").and_then(Value::as_str).unwrap_or_default();
            let category = opt
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or_default();
            // T3 AntigravityConfig.antigravityModelOptions accepts grouped and flat choices.
            if id == "model" && opt["type"] == "select" {
                guard.model_config_id = Some(id.to_owned());
                guard.model = opt["currentValue"].as_str().map(str::to_owned);
                guard.available_models = opt["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|entry| {
                        entry["options"]
                            .as_array()
                            .map(Vec::as_slice)
                            .unwrap_or(std::slice::from_ref(entry))
                    })
                    .filter_map(|item| {
                        let value = item["value"].as_str()?;
                        let name = item["name"].as_str().unwrap_or(value);
                        Some(json!({"id":value,"label":name,"name":name}))
                    })
                    .collect();
            }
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
    if kind == "config_option_update" {
        apply_session_metadata(&shared, update);
        shared.lock().bump();
        return;
    }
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
        "user_message_chunk" if guard.transcript.running().is_some() => {
            // Live turns already recorded the prompt via said_with_images; ignore ACP echo.
            return;
        }
        "user_message_chunk" if update["content"]["type"] == "image" => {
            guard.transcript.push_human_chunk("", 1);
            if let Some(data) = update["content"]["data"].as_str() {
                guard.transcript.attach_encoded_image(data);
            }
        }
        "user_message_chunk" => {
            if let Some(text) = update.pointer("/content/text").and_then(Value::as_str) {
                guard.transcript.push_human_chunk(text, 0);
            }
        }
        "tool_call" | "tool_call_update" => {
            let is_update = kind == "tool_call_update";
            let id = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let existing = guard
                .transcript
                .existing_tool_row(&id)
                .map(|(tool, status)| (tool.clone(), status));
            let existing_tool = existing.as_ref().map(|(tool, _)| tool);
            let existing_status = existing.as_ref().and_then(|(_, status)| *status);

            let view_kind = match update.get("kind").and_then(Value::as_str) {
                Some("execute") => "run",
                Some("edit") => "edit",
                Some("read") => "read",
                Some("search") => "search",
                Some(_) => "tool",
                None => existing_tool.map(|t| t.kind).unwrap_or("tool"),
            };
            let title = update
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| existing_tool.map(|t| t.title.clone()))
                .unwrap_or_else(|| "Tool".into());
            let status = match update.get("status").and_then(Value::as_str) {
                Some("pending" | "in_progress") => Some("loading"),
                Some("failed") => Some("error"),
                Some(_) => None,
                None => {
                    if is_update {
                        existing_status
                    } else {
                        Some("loading")
                    }
                }
            };
            let raw_input = update.get("rawInput");
            let command = raw_input
                .and_then(|r| {
                    r.get("command")
                        .or_else(|| r.get("cmd"))
                        .and_then(Value::as_str)
                })
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| existing_tool.map(|t| t.command.clone()))
                .unwrap_or_default();
            let (mut added, mut removed) = (None, None);
            let mut detail = existing_tool.map(|t| t.detail.clone()).unwrap_or_default();
            let new_output = update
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
                .filter(|s| !s.is_empty());
            let output = new_output
                .or_else(|| existing_tool.map(|t| t.output.clone()))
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
                } else if let Some(prev) = existing_tool {
                    added = prev.added;
                    removed = prev.removed;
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
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| existing_tool.map(|t| t.path.clone()))
                .unwrap_or_default();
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

            // T3 AntigravityProtocol.antigravityApprovalOptions keeps approval scopes distinct.
            // Only the originating ACP connection owns this request ID.
            let Some(conn) = state
                .client
                .lock()
                .as_ref()
                .map(|client| client.rpc.clone())
            else {
                return;
            };
            tokio::spawn(async move {
                let chosen = match rx.recv().await {
                    Some(Verdict::Approve) => allow_once,
                    Some(Verdict::Always) => allow_always,
                    Some(Verdict::Reject) => reject_once,
                    _ => None,
                }
                .filter(|id| !id.trim().is_empty());
                let outcome = match chosen {
                    Some(option_id) => json!({ "outcome": "selected", "optionId": option_id }),
                    None => json!({ "outcome": "cancelled" }),
                };
                let _ = conn.respond(rpc_id, json!({ "outcome": outcome }));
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
    fn grouped_models_and_live_config_updates_come_from_the_cli() {
        let driver = AntigravityDriver::default();
        let session = AgentHub::new().get_or_create_session(
            "antigravity:x",
            AgentKind::Antigravity,
            "/tmp".into(),
            String::new(),
        );
        driver
            .state
            .sessions
            .lock()
            .insert("x".into(), session.clone());
        handle_session_update(
            &driver.state,
            &json!({"sessionId":"x","update":{"sessionUpdate":"config_option_update","configOptions":[
                {"id":"model","type":"select","currentValue":"a","options":[{"group":"g","options":[{"value":"a","name":"A"}]},{"value":"b","name":"B"}]}
            ]}}),
        );
        let guard = session.lock();
        assert_eq!(guard.model.as_deref(), Some("a"));
        assert_eq!(guard.available_models.len(), 2);
        assert_eq!(guard.available_models[0]["label"], "A");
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

    #[test]
    fn partial_tool_call_update_merges_existing_fields_and_preserves_loading() {
        let driver = AntigravityDriver::default();
        let session = AgentHub::new().get_or_create_session(
            "antigravity:tool-merge",
            AgentKind::Antigravity,
            "/tmp".into(),
            String::new(),
        );
        driver
            .state
            .sessions
            .lock()
            .insert("tool-merge".into(), session.clone());

        handle_session_update(
            &driver.state,
            &json!({
                "sessionId": "tool-merge",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc-1",
                    "title": "Run cargo test",
                    "kind": "execute",
                    "status": "in_progress",
                    "rawInput": { "command": "cargo test" }
                }
            }),
        );
        handle_session_update(
            &driver.state,
            &json!({
                "sessionId": "tool-merge",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tc-1",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "running 5 tests" } }]
                }
            }),
        );
        {
            let rows = session.lock().snapshot().rows;
            assert_eq!(rows.len(), 1);
            assert_eq!(
                rows[0].status(),
                Some("loading"),
                "omitted status in partial update must keep loading"
            );
            let tool = rows[0].tool().unwrap();
            assert_eq!(tool.kind, "run");
            assert_eq!(tool.title, "Run cargo test");
            assert_eq!(tool.command, "cargo test");
            assert_eq!(tool.output, "running 5 tests");
        }
        handle_session_update(
            &driver.state,
            &json!({
                "sessionId": "tool-merge",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tc-1",
                    "status": "completed"
                }
            }),
        );
        let rows = session.lock().snapshot().rows;
        assert_eq!(rows[0].status(), None);
        let tool = rows[0].tool().unwrap();
        assert_eq!(tool.kind, "run");
        assert_eq!(tool.title, "Run cargo test");
        assert_eq!(tool.command, "cargo test");
        assert_eq!(tool.output, "running 5 tests");
    }

    #[test]
    fn user_message_chunks_coalesce_during_replay_and_do_not_duplicate_live_prompt() {
        let driver = AntigravityDriver::default();
        let session = AgentHub::new().get_or_create_session(
            "antigravity:chunks",
            AgentKind::Antigravity,
            "/tmp".into(),
            String::new(),
        );
        driver
            .state
            .sessions
            .lock()
            .insert("chunks".into(), session.clone());

        // During replay (idle), multiple chunks of one prompt coalesce into a single human row.
        for update in [
            json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"Hel"}}),
            json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"lo"}}),
            json!({"sessionUpdate":"user_message_chunk","content":{"type":"image"}}),
        ] {
            handle_session_update(
                &driver.state,
                &json!({"sessionId":"chunks","update":update}),
            );
        }
        {
            let rows = session.lock().snapshot().rows;
            assert_eq!(
                rows.len(),
                1,
                "replayed user_message_chunks must coalesce into one human row"
            );
            assert_eq!(rows[0].text(), "Hello");
            assert_eq!(serde_json::to_value(&rows[0]).unwrap()["images"], 1);
        }

        // During a live turn already recorded by said_with_images, echoed chunks must not duplicate it.
        {
            let mut guard = session.lock();
            guard.transcript.said_with_images("live prompt", 0);
            guard.transcript.start_turn("t1".into());
        }
        handle_session_update(
            &driver.state,
            &json!({"sessionId":"chunks","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"live prompt"}}}),
        );
        let rows = session.lock().snapshot().rows;
        assert_eq!(
            rows.len(),
            2,
            "echoed user_message_chunk must not duplicate live prompt"
        );
        assert_eq!(rows[1].text(), "live prompt");
    }
}

#[cfg(all(test, unix))]
mod acp_tests {
    use super::*;

    #[tokio::test]
    async fn local_binary_selection_is_authoritative_and_changes_only_on_reconnect() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::connect(&format!(
            "sqlite://{}",
            dir.path().join("state.db").display()
        ))
        .await
        .unwrap();
        let save = |path: &Path| {
            let catalog =
                serde_json::from_value(json!({"binary_path":path,"models":[],"disabled":[]}))
                    .unwrap();
            let store = store.clone();
            async move { store.save_acp_catalog(Some(&catalog)).await.unwrap() }
        };
        let hub = AgentHub::with_store(store.clone());
        let driver = &hub.inner.antigravity;
        let available = || async {
            hub.availability()
                .await
                .into_iter()
                .find(|agent| agent.id == AgentKind::Antigravity.as_str())
                .unwrap()
                .available
        };
        let missing = dir.path().join("missing");
        save(&missing).await;
        assert!(
            !available().await,
            "a missing local override must not fall back to PATH"
        );
        assert!(driver.executable().await.is_err());

        let make_cli = |name: &str| {
            let path = dir.path().join(name);
            std::fs::write(
                &path,
                format!(
                    r#"#!/bin/sh
set -eu
test "$#" = 1
test "$1" = acp
read -r line
case "$line" in *initialize*) ;; *) exit 1;; esac
echo '{{"id":1,"result":{{"protocolVersion":1}}}}'
read -r line
case "$line" in *session/list*) ;; *) exit 1;; esac
echo '{{"id":2,"result":{{"source":"{name}"}}}}'
"#
                ),
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        let first = make_cli("custom agy");
        let second = make_cli("replacement");
        save(&first).await;
        assert!(available().await);
        assert_eq!(driver.executable().await.unwrap(), first);
        driver.ensure_connected().await.unwrap();
        save(&second).await;
        for name in ["custom agy", "replacement"] {
            let rpc = driver.ensure_connected().await.unwrap();
            assert_eq!(
                rpc.request("session/list", json!({})).await.unwrap()["source"],
                name
            );
            tokio::time::timeout(Duration::from_secs(2), async {
                while driver.state.client.lock().is_some() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
    }

    fn fixture(script: &str) -> (AntigravityDriver, tempfile::TempDir) {
        let home = tempfile::tempdir().unwrap();
        let mut cmd = build_command(Path::new("/bin/sh"), &["-ec", script], None);
        cmd.current_dir(home.path())
            .env_clear()
            .env("HOME", home.path());
        let (rpc, _incoming, child) = JsonRpcProcess::spawn(cmd, "fixture").unwrap();
        let driver = AntigravityDriver::default();
        *driver.state.client.lock() = Some(AgyConnection {
            rpc,
            child: Arc::new(AsyncMutex::new(Some(child))),
        });
        (driver, home)
    }

    #[tokio::test]
    async fn an_explicitly_different_model_or_rpc_error_blocks_the_turn_but_empty_ack_is_valid() {
        for (reply, expect_error) in [
            (
                r#"{"result":{"configOptions":[{"id":"model","type":"select","currentValue":"old"}]},"id":1}"#,
                Some("old"),
            ),
            (
                r#"{"error":{"message":"model unavailable"},"id":1}"#,
                Some("model unavailable"),
            ),
            (r#"{"result":{},"id":1}"#, None),
        ] {
            let script = format!(
                r#"
                read -r line
                case "$line" in *session/set_config_option*'"value":"new"'*) ;; *) exit 1;; esac
                echo '{reply}'
                read -r line
                case "$line" in *session/prompt*) ;; *) exit 1;; esac
                echo '{{"id":2,"result":{{"stopReason":"end_turn"}}}}'
            "#
            );
            let (driver, _home) = fixture(&script);
            let hub = AgentHub::new();
            let shared = hub.get_or_create_session(
                "antigravity:x",
                AgentKind::Antigravity,
                "/tmp".into(),
                String::new(),
            );
            driver.state.loaded.lock().insert("x".into());
            apply_session_metadata(
                &shared,
                &json!({"configOptions":[{"id":"model","type":"select","currentValue":"old"}]}),
            );
            let result = driver
                .send(
                    &hub,
                    "x",
                    &shared,
                    Prompt::text("turn"),
                    Some("new"),
                    None,
                    None,
                )
                .await;
            if let Some(reason) = expect_error {
                assert!(result.unwrap_err().to_string().contains(reason));
                assert_eq!(shared.lock().model.as_deref(), Some("old"));
                assert!(shared.lock().transcript.rows().is_empty());
            } else {
                result.unwrap();
                assert_eq!(shared.lock().model.as_deref(), Some("new"));
            }
        }
    }

    #[tokio::test]
    async fn a_model_removed_by_the_live_account_blocks_the_prompt() {
        let (driver, _home) = fixture("read -r line; exit 1");
        let hub = AgentHub::new();
        let shared = hub.get_or_create_session(
            "antigravity:x",
            AgentKind::Antigravity,
            "/tmp".into(),
            String::new(),
        );
        driver.state.loaded.lock().insert("x".into());
        apply_session_metadata(
            &shared,
            &json!({"configOptions":[{"id":"model","type":"select","currentValue":"new","options":[{"value":"new"}]}]}),
        );
        let error = driver
            .send(
                &hub,
                "x",
                &shared,
                Prompt::text("turn"),
                Some("removed"),
                None,
                None,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("removed"));
        assert!(shared.lock().transcript.rows().is_empty());
    }

    #[tokio::test]
    async fn switching_to_a_model_without_thinking_drops_the_previous_models_effort() {
        let (driver, _home) = fixture(
            r#"
            read -r line
            echo '{"id":1,"result":{"configOptions":[{"id":"model","type":"select","currentValue":"fast"}]}}'
            read -r line
            case "$line" in *session/prompt*) ;; *) exit 1;; esac
            echo '{"id":2,"result":{"stopReason":"end_turn"}}'
        "#,
        );
        let hub = AgentHub::new();
        let shared = hub.get_or_create_session(
            "antigravity:x",
            AgentKind::Antigravity,
            "/tmp".into(),
            String::new(),
        );
        driver.state.loaded.lock().insert("x".into());
        apply_session_metadata(
            &shared,
            &json!({"configOptions":[{"id":"model","type":"select","currentValue":"old"},{"id":"level","category":"thought_level","type":"select","currentValue":"high","options":[{"value":"high"}]}]}),
        );
        driver
            .send(
                &hub,
                "x",
                &shared,
                Prompt::text("turn"),
                Some("fast"),
                None,
                Some("high"),
            )
            .await
            .unwrap();
        let state = shared.lock();
        assert!(state.effort.is_none());
        assert!(state.available_efforts.is_empty());
    }

    #[tokio::test]
    async fn losing_access_during_mode_selection_must_not_start_the_queued_turn() {
        let (driver, _home) = fixture(
            r#"
            read -r line
            case "$line" in *session/set_mode*) ;; *) exit 1;; esac
            echo '{"id":1,"result":{}}'
            read -r line
            case "$line" in *session/prompt*'"text":"desktop"'*) ;; *) exit 1;; esac
            echo '{"id":2,"result":{"stopReason":"end_turn"}}'
        "#,
        );
        let hub = AgentHub::new();
        let shared = hub.get_or_create_session(
            "antigravity:x",
            AgentKind::Antigravity,
            "/tmp".into(),
            String::new(),
        );
        driver.state.loaded.lock().insert("x".into());
        let grant = tokio_util::sync::CancellationToken::new();
        let prompt = Prompt {
            grant: &grant,
            ..Prompt::text("phone")
        };
        let (result, ()) = tokio::join!(biased;
            driver.send(&hub, "x", &shared, prompt, None, Some("agent"), None),
            async { grant.cancel() }
        );
        assert!(result.is_err());
        assert!(shared.lock().transcript.rows().is_empty());
        driver
            .send(
                &hub,
                "x",
                &shared,
                Prompt::text("desktop"),
                None,
                None,
                None,
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while shared.lock().transcript.running().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(shared.lock().snapshot().status["error"].is_null());
    }

    #[tokio::test]
    async fn history_loads_once_and_invalid_mode_prevents_sending() {
        let (driver, _home) = fixture(
            r#"
            read -r line
            case "$line" in *session/load*) ;; *) exit 1;; esac
            echo '{"id":1,"result":{}}'
            read -r line
            case "$line" in *session/set_mode*) ;; *) exit 1;; esac
            echo '{"id":2,"error":{"message":"invalid mode"}}'
        "#,
        );
        let hub = AgentHub::new();
        let shared = hub.get_or_create_session(
            "agy:x",
            AgentKind::Antigravity,
            "/tmp".into(),
            String::new(),
        );
        driver.attach("x", &shared).await.unwrap();
        let error = driver
            .send(
                &hub,
                "x",
                &shared,
                Prompt::text("do not send"),
                None,
                Some("bad"),
                None,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("invalid mode"));
        assert!(shared.lock().transcript.rows().is_empty());
    }

    #[tokio::test]
    async fn single_approval_cannot_select_a_permanent_permission() {
        let (driver, _home) = fixture(
            r#"
            read -r line
            case "$line" in *cancelled*) ;; *) exit 1;; esac
            echo '{"id":1,"result":{}}'
            exit 0
        "#,
        );
        let shared = AgentHub::new().get_or_create_session(
            "agy:x",
            AgentKind::Antigravity,
            "/tmp".into(),
            String::new(),
        );
        driver
            .state
            .sessions
            .lock()
            .insert("x".into(), shared.clone());
        handle_request(
            &driver.state,
            json!(99),
            "session/request_permission",
            json!({"sessionId":"x","toolCall":{"kind":"execute"},"options":[{"kind":"allow_always","optionId":"forever"}]}),
        );
        assert!(shared
            .lock()
            .resolve_approval("agy-req-99", Verdict::Approve));
        let child = driver.state.client.lock().as_ref().unwrap().child.clone();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(status) = child.lock().await.as_mut().unwrap().try_wait().unwrap() {
                    assert!(status.success());
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn second_prompt_reuses_the_created_session() {
        let (driver, _home) = fixture(
            r#"
            read -r line
            echo '{"id":1,"result":{"sessionId":"x"}}'
            for id in 2 3; do
                read -r line
                case "$line" in *session/prompt*'"sessionId":"x"'*) ;; *) exit 1;; esac
                echo "{\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}}"
            done
        "#,
        );
        let hub = AgentHub::new();
        let shared = driver
            .create_and_send(&hub, "/tmp", Prompt::text("first"), None, None, None)
            .await
            .unwrap();
        for turn in 1..=2 {
            if turn == 2 {
                driver
                    .send(&hub, "x", &shared, Prompt::text("second"), None, None, None)
                    .await
                    .unwrap();
            }
            tokio::time::timeout(Duration::from_secs(3), async {
                while shared.lock().transcript.running().is_some() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(shared.lock().snapshot().status["error"].is_null());
        }
        assert_eq!(shared.lock().snapshot().rows.len(), 2);
    }

    #[tokio::test]
    async fn immediate_stop_follows_the_prompt_for_the_same_session() {
        let (driver, _home) = fixture(
            r#"
            read -r line
            case "$line" in *session/new*) ;; *) exit 1;; esac
            echo '{"id":1,"result":{"sessionId":"x"}}'
            read -r line
            case "$line" in *session/prompt*) ;; *) exit 1;; esac
            read -r line
            case "$line" in *session/cancel*) ;; *) exit 1;; esac
            echo '{"id":2,"result":{"stopReason":"cancelled"}}'
        "#,
        );
        let shared = driver
            .create_and_send(
                &AgentHub::new(),
                "/tmp",
                Prompt::text("hello"),
                None,
                None,
                None,
            )
            .await
            .unwrap();
        driver.stop("x").await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while shared.lock().transcript.running().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(shared.lock().last_outcome.is_none());
        assert!(shared.lock().snapshot().status["error"].is_null());
    }

    #[tokio::test]
    async fn failed_session_load_clears_partial_rows_and_retries_session_load() {
        let home = tempfile::tempdir().unwrap();
        let script = r#"
            read -r line
            case "$line" in *session/load*) ;; *) exit 1;; esac
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"x","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"partial"}}}}'
            echo '{"id":1,"error":{"message":"load timed out"}}'
            read -r line
            case "$line" in *session/load*) ;; *) exit 2;; esac
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"x","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"complete"}}}}'
            echo '{"id":2,"result":{}}'
        "#;
        let mut cmd = build_command(Path::new("/bin/sh"), &["-ec", script], None);
        cmd.current_dir(home.path())
            .env_clear()
            .env("HOME", home.path());
        let (rpc, mut incoming, child) = JsonRpcProcess::spawn(cmd, "fixture").unwrap();
        let driver = AntigravityDriver::default();
        *driver.state.client.lock() = Some(AgyConnection {
            rpc,
            child: Arc::new(AsyncMutex::new(Some(child))),
        });
        let state = Arc::clone(&driver.state);
        tokio::spawn(async move {
            while let Some(msg) = incoming.recv().await {
                if let JsonRpcIncoming::Notification { method, params } = msg {
                    if method == "session/update" {
                        handle_session_update(&state, &params);
                    }
                }
            }
        });

        let hub = AgentHub::new();
        let shared = hub.get_or_create_session(
            "antigravity:x",
            AgentKind::Antigravity,
            "/tmp".into(),
            String::new(),
        );
        assert!(driver.attach("x", &shared).await.is_err());
        assert!(
            shared.lock().transcript.rows().is_empty(),
            "failed session/load must not leave partial rows behind"
        );

        driver.attach("x", &shared).await.unwrap();
        // Wait briefly for the notification task to deliver "complete".
        tokio::time::timeout(Duration::from_secs(2), async {
            while shared.lock().transcript.rows().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let rows = shared.lock().snapshot().rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text(), "complete");
    }
}
