//! Drives Claude Code via `claude --output-format stream-json --input-format stream-json` and discovers `~/.claude/projects` sessions.
mod models;
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader as StdBufReader, Read},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::SystemTime,
};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::{mpsc, Mutex as AsyncMutex},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{Error, Result};

use super::{
    now_ms,
    process::{build_command, resolve_executable, ManagedChild},
    AgentHub, AgentKind, AgentSessionSummary, Prompt, SharedSession,
};
use crate::remote::{
    sessions::Verdict,
    transcript::{tail, AskedItem, AskedOption, AskedQuestion, Todo, ToolView, Transcript},
};

const MAX_PARTIAL_TOOL_JSON_BYTES: usize = 64 * 1024;

type JsonlStamp = (u64, Option<SystemTime>);

#[derive(Default)]
pub(crate) struct StreamState {
    blocks: HashMap<u64, ActiveBlock>,
    streamed_text_keys: Vec<String>,
    applied_message_id: Option<String>,
    message_text_keys: Vec<String>,
}

impl StreamState {
    pub(super) fn reset(&mut self) {
        self.blocks.clear();
        self.streamed_text_keys.clear();
        self.applied_message_id = None;
        self.message_text_keys.clear();
    }
}

enum ActiveBlock {
    Text,
    Thinking,
    ToolUse {
        id: String,
        name: String,
        partial_json: String,
    },
}

#[derive(Clone, Default)]
pub(super) struct ClaudeDriver {
    official_models: Arc<tokio::sync::OnceCell<Vec<Value>>>,
    efforts: Arc<tokio::sync::OnceCell<Vec<Value>>>,
    efforts_warming: Arc<AtomicBool>,
    shutdown: CancellationToken,
    active: Arc<Mutex<HashMap<String, ActiveClaude>>>,
    loaded_stamps: Arc<Mutex<HashMap<String, JsonlStamp>>>,
    #[cfg(test)]
    exe_override: Option<PathBuf>,
    #[cfg(test)]
    projects_dir_override: Option<PathBuf>,
}

#[derive(Clone)]
struct ActiveClaude {
    stdin: mpsc::UnboundedSender<Value>,
    child: Arc<AsyncMutex<Option<ManagedChild>>>,
}

fn parse_efforts(help: &str) -> Vec<Value> {
    let Some(flag) = help
        .lines()
        .find(|line| line.trim_start().starts_with("--effort "))
    else {
        return Vec::new();
    };
    flag.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|id| matches!(*id, "low" | "medium" | "high" | "xhigh" | "max"))
        .map(|id| json!({"id":id,"label":id}))
        .collect()
}

impl ClaudeDriver {
    fn claude_exe(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(exe) = &self.exe_override {
            return Some(exe.clone());
        }
        resolve_executable("claude")
    }

    /// Lock-free sync read for the 40ms publish loop; starts a single background probe if cold.
    pub(super) fn effort_choices_cached(
        &self,
        on_ready: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Vec<Value> {
        if let Some(cached) = self.efforts.get() {
            return cached.clone();
        }
        if !self.efforts_warming.swap(true, Ordering::AcqRel) {
            let driver = self.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = driver.effort_choices().await;
                    if let Some(notify) = on_ready {
                        notify();
                    }
                });
            } else {
                self.efforts_warming.store(false, Ordering::Release);
            }
        }
        Vec::new()
    }

    pub(super) async fn effort_choices(&self) -> Vec<Value> {
        if let Some(cached) = self.efforts.get() {
            return cached.clone();
        }
        self.efforts
            .get_or_init(|| async {
                let Some(exe) = self.claude_exe() else {
                    return Vec::new();
                };
                let mut cmd = build_command(&exe, &["--help"], None);
                cmd.stdin(std::process::Stdio::null());
                match tokio::time::timeout(std::time::Duration::from_secs(3), cmd.output()).await {
                    Ok(Ok(output)) if output.status.success() => {
                        parse_efforts(&String::from_utf8_lossy(&output.stdout))
                    }
                    _ => Vec::new(),
                }
            })
            .await
            .clone()
    }

    pub fn is_available(&self) -> bool {
        resolve_executable("claude").is_some()
    }

    pub async fn shutdown(&self) {
        self.shutdown.cancel();
        let children: Vec<_> = self
            .active
            .lock()
            .drain()
            .map(|(_, active)| active.child)
            .collect();
        for child in children {
            if let Some(mut child) = child.lock().await.take() {
                child.terminate().await;
            }
        }
    }

    pub async fn list_sessions(&self) -> Vec<AgentSessionSummary> {
        tokio::task::spawn_blocking(scan_claude_projects)
            .await
            .unwrap_or_default()
    }

    fn projects_dir(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(dir) = &self.projects_dir_override {
            return dir.is_dir().then(|| dir.clone());
        }
        claude_projects_dir()
    }

    pub async fn attach(&self, raw_id: &str, shared: &SharedSession) -> Result<()> {
        let running_in_process =
            self.active.lock().contains_key(raw_id) || shared.lock().transcript.running().is_some();
        if running_in_process {
            let mut guard = shared.lock();
            guard.open = true;
            guard.bump();
            return Ok(());
        }
        let need_initial = {
            let guard = shared.lock();
            !guard.open && guard.transcript.rows().is_empty()
        };
        let prev_stamp = self.loaded_stamps.lock().get(raw_id).copied();
        if let Some(root) = self.projects_dir() {
            let id = raw_id.to_owned();
            if let Ok(Some((cwd, transcript_rows, stamp))) =
                tokio::task::spawn_blocking(move || {
                    load_claude_jsonl_if_changed(&root, &id, need_initial, prev_stamp)
                })
                .await
            {
                let mut guard = shared.lock();
                // Never clobber a turn that started in-process while we were reading disk.
                if !self.active.lock().contains_key(raw_id) && guard.transcript.running().is_none()
                {
                    if !cwd.is_empty() && guard.workspace.is_empty() {
                        guard.workspace = cwd;
                    }
                    guard.transcript = transcript_rows;
                    guard.claude_stream.reset();
                    self.loaded_stamps.lock().insert(raw_id.to_owned(), stamp);
                }
                guard.open = true;
                guard.bump();
                return Ok(());
            }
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
        let raw_id = Uuid::new_v4().to_string();
        let full_id = AgentKind::ClaudeCode.format_session_id(&raw_id);
        let title: String = prompt.text.chars().take(60).collect();
        let shared =
            hub.get_or_create_session(&full_id, AgentKind::ClaudeCode, workspace.into(), title);
        {
            let mut guard = shared.lock();
            guard.open = true;
            guard.model = model.map(ToOwned::to_owned);
            guard.mode = mode.map(ToOwned::to_owned);
            guard.effort = effort.map(ToOwned::to_owned);
        }
        self.spawn_and_send(
            &raw_id, &shared, workspace, prompt, model, mode, effort, false,
        )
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
        if self.active.lock().contains_key(raw_id) {
            return Err(Error::Provider(
                "Claude Code is still running this turn".into(),
            ));
        }
        let workspace = shared.lock().workspace.clone();
        self.spawn_and_send(
            raw_id, shared, &workspace, prompt, model, mode, effort, true,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_and_send(
        &self,
        raw_id: &str,
        shared: &SharedSession,
        workspace: &str,
        prompt: Prompt<'_>,
        model: Option<&str>,
        mode: Option<&str>,
        effort: Option<&str>,
        resume: bool,
    ) -> Result<()> {
        let content = prompt.content(AgentKind::ClaudeCode);
        prompt.authorize()?;
        if self.shutdown.is_cancelled() {
            return Err(Error::Config("Agent workspace is shutting down".into()));
        }
        let exe = resolve_executable("claude")
            .ok_or_else(|| Error::Config("claude CLI is not installed on PATH".into()))?;
        let args = turn_args(raw_id, model, mode, effort, resume);
        let mut cmd = build_command(&exe, &args, Some(workspace));
        let mut child = cmd
            .spawn()
            .map_err(|error| Error::Provider(format!("failed to spawn claude: {error}")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Provider("claude: missing stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Provider("claude: missing stdout".into()))?;
        let stderr = child.stderr.take();
        let child = ManagedChild::new(child);

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            let mut stdin = stdin;
            while let Some(val) = stdin_rx.recv().await {
                let Ok(mut line) = serde_json::to_string(&val) else {
                    continue;
                };
                line.push('\n');
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                let _ = stdin.flush().await;
            }
        });

        if let Some(stderr) = stderr {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        tracing::debug!(agent = "claude", bytes = line.len(), "claude stderr");
                    }
                }
            });
        }

        {
            let mut guard = shared.lock();
            prompt.authorize()?;
            guard
                .transcript
                .said_with_uploads(prompt.text, prompt.images);
            guard.transcript.start_turn(Uuid::new_v4().to_string());
            guard.updated_ms = now_ms();
            if guard.title.is_empty() {
                guard.title = prompt.text.chars().take(60).collect();
            }
            guard.bump();
        }

        stdin_tx
            .send(json!({
                "type": "user",
                "message": { "role": "user", "content": content }
            }))
            .map_err(|_| Error::Provider("claude: failed to send initial message".into()))?;

        let child_arc = Arc::new(AsyncMutex::new(Some(child)));
        self.active.lock().insert(
            raw_id.to_owned(),
            ActiveClaude {
                stdin: stdin_tx.clone(),
                child: Arc::clone(&child_arc),
            },
        );
        if self.shutdown.is_cancelled() {
            self.active.lock().remove(raw_id);
            if let Some(mut child) = child_arc.lock().await.take() {
                child.terminate().await;
            }
            return Err(Error::Config("Agent workspace is shutting down".into()));
        }

        let active_map = Arc::clone(&self.active);
        let loaded_stamps = Arc::clone(&self.loaded_stamps);
        let projects_root = self.projects_dir();
        let shared = Arc::clone(shared);
        let key = raw_id.to_owned();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(event) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                // Resume the persisted session on the next turn so changed model,
                // permission mode and provider settings take effect together.
                if event["type"] == "result" {
                    active_map.lock().remove(&key);
                    handle_claude_event(&shared, &stdin_tx, &event);
                    drop(stdin_tx);
                    let child = child_arc.lock().await.take();
                    if let Some(mut child) = child {
                        let _ = child.wait().await;
                    }
                    if let Some(root) = projects_root {
                        let id = key.clone();
                        if let Ok(Some(stamp)) =
                            tokio::task::spawn_blocking(move || jsonl_stamp_in(&root, &id)).await
                        {
                            loaded_stamps.lock().insert(key, stamp);
                        }
                    }
                    return;
                }
                handle_claude_event(&shared, &stdin_tx, &event);
            }
            active_map.lock().remove(&key);
            drop(stdin_tx);
            let child_opt = child_arc.lock().await.take();
            if let Some(mut c) = child_opt {
                let _ = c.wait().await;
            }
            if let Some(root) = projects_root {
                let id = key.clone();
                if let Ok(Some(stamp)) =
                    tokio::task::spawn_blocking(move || jsonl_stamp_in(&root, &id)).await
                {
                    loaded_stamps.lock().insert(key, stamp);
                }
            }
            let mut guard = shared.lock();
            if guard.transcript.running().is_some() {
                guard.finish_turn(Some("Claude Code exited before returning a result".into()));
            }
        });

        Ok(())
    }

    pub async fn stop(&self, raw_id: &str) -> Result<()> {
        let Some(active) = self.active.lock().get(raw_id).cloned() else {
            return Ok(());
        };
        active
            .stdin
            .send(json!({
                "type": "control_request",
                "request_id": Uuid::new_v4().to_string(),
                "request": { "subtype": "interrupt" }
            }))
            .map_err(|_| Error::Provider("Claude Code interrupt failed: stdin closed".into()))
    }
}

fn turn_args<'a>(
    raw_id: &'a str,
    model: Option<&'a str>,
    mode: Option<&'a str>,
    effort: Option<&'a str>,
    resume: bool,
) -> Vec<&'a str> {
    let mut args = vec![
        "--print",
        "--include-partial-messages",
        "--output-format",
        "stream-json",
        "--input-format",
        "stream-json",
        "--verbose",
        "--permission-prompt-tool",
        "stdio",
    ];
    if resume {
        args.push("--resume");
        args.push(raw_id);
    } else {
        args.push("--session-id");
        args.push(raw_id);
    }
    if let Some(model) = model.filter(|m| !m.is_empty()) {
        args.push("--model");
        args.push(model);
    }
    if let Some(mode) = mode.filter(|m| !m.is_empty()) {
        args.push("--permission-mode");
        args.push(mode);
    }

    if let Some(effort) = effort.filter(|v| !v.is_empty()) {
        args.extend(["--effort", effort]);
    }
    args
}

fn handle_claude_event(
    shared: &SharedSession,
    stdin: &mpsc::UnboundedSender<Value>,
    event: &Value,
) {
    let kind = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match kind {
        "system" => {
            if event.get("subtype").and_then(Value::as_str) == Some("init") {
                let mut guard = shared.lock();
                if let Some(model) = event.get("model").and_then(Value::as_str) {
                    guard.model = Some(model.to_owned());
                }
                if let Some(mode) = event.get("permissionMode").and_then(Value::as_str) {
                    guard.mode = Some(mode.to_owned());
                }
                guard.bump();
            }
        }
        "stream_event" => {
            let Some(inner) = event.get("event") else {
                return;
            };
            let event_type = inner
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let index = inner.get("index").and_then(Value::as_u64).unwrap_or(0);
            let mut guard = shared.lock();
            match event_type {
                "message_start" => {
                    guard.claude_stream.blocks.clear();
                    guard.claude_stream.streamed_text_keys.clear();
                }
                "content_block_start" => {
                    if let Some(block) = inner.get("content_block") {
                        match block
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                        {
                            "thinking" => {
                                guard
                                    .claude_stream
                                    .blocks
                                    .insert(index, ActiveBlock::Thinking);
                            }
                            "text" => {
                                guard.claude_stream.blocks.insert(index, ActiveBlock::Text);
                            }
                            "tool_use" => {
                                let id = block
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned();
                                let name = block
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("Tool")
                                    .to_owned();
                                let input = block.get("input").unwrap_or(&Value::Null);
                                let (tool, todos) = claude_tool_view(&name, input);
                                guard.transcript.upsert_tool(
                                    id.clone(),
                                    tool,
                                    todos,
                                    Some("loading"),
                                );
                                guard.claude_stream.blocks.insert(
                                    index,
                                    ActiveBlock::ToolUse {
                                        id,
                                        name,
                                        partial_json: String::new(),
                                    },
                                );
                                guard.bump();
                            }
                            _ => {}
                        }
                    }
                }
                "content_block_stop" => {
                    if let Some(block) = guard.claude_stream.blocks.remove(&index) {
                        match block {
                            ActiveBlock::Thinking => {
                                guard.transcript.finish_thinking(None);
                                guard.bump();
                            }
                            ActiveBlock::Text => {
                                guard.transcript.finish_streaming_reply();
                                guard.bump();
                            }
                            ActiveBlock::ToolUse {
                                id,
                                name,
                                partial_json,
                            } => {
                                if let Ok(parsed) = serde_json::from_str::<Value>(&partial_json) {
                                    let (tool, todos) = claude_tool_view(&name, &parsed);
                                    guard
                                        .transcript
                                        .upsert_tool(id, tool, todos, Some("loading"));
                                    guard.bump();
                                }
                            }
                        }
                    }
                }
                _ => {
                    if let Some(delta) = inner.get("delta") {
                        let delta_type = delta
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        match delta_type {
                            "text_delta" => {
                                if let Some(text) = delta.get("text").and_then(Value::as_str) {
                                    if !text.is_empty() {
                                        let was_streaming = guard.transcript.is_streaming_reply();
                                        guard.transcript.push_text_delta(text);
                                        if !was_streaming {
                                            if let Some(key) =
                                                guard.transcript.last_key().map(ToOwned::to_owned)
                                            {
                                                guard.claude_stream.streamed_text_keys.push(key);
                                            }
                                        }
                                        guard.bump();
                                    }
                                }
                            }
                            "thinking_delta" => {
                                if let Some(thinking) =
                                    delta.get("thinking").and_then(Value::as_str)
                                {
                                    guard.transcript.push_thinking_delta(thinking);
                                    guard.bump();
                                }
                            }
                            "input_json_delta" => {
                                if let Some(chunk) =
                                    delta.get("partial_json").and_then(Value::as_str)
                                {
                                    let updated = match guard.claude_stream.blocks.get_mut(&index) {
                                        Some(ActiveBlock::ToolUse {
                                            id,
                                            name,
                                            partial_json,
                                        }) => {
                                            if partial_json.len() < MAX_PARTIAL_TOOL_JSON_BYTES {
                                                let remaining = MAX_PARTIAL_TOOL_JSON_BYTES
                                                    - partial_json.len();
                                                let take = chunk.floor_char_boundary(
                                                    remaining.min(chunk.len()),
                                                );
                                                partial_json.push_str(&chunk[..take]);
                                            }
                                            preview_partial_tool_input(name, partial_json)
                                                .map(|input| (id.clone(), name.clone(), input))
                                        }
                                        _ => None,
                                    };
                                    if let Some((id, name, input)) = updated {
                                        let (tool, todos) = claude_tool_view(&name, &input);
                                        guard.transcript.upsert_tool(
                                            id,
                                            tool,
                                            todos,
                                            Some("loading"),
                                        );
                                    }
                                    guard.bump();
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        "assistant" => {
            if let Some(blocks) = event.pointer("/message/content").and_then(Value::as_array) {
                let msg_id = event.pointer("/message/id").and_then(Value::as_str);
                let mut guard = shared.lock();
                let mut stream = std::mem::take(&mut guard.claude_stream);
                apply_claude_assistant_blocks(
                    &mut guard.transcript,
                    blocks,
                    false,
                    msg_id,
                    Some(&mut stream),
                );
                guard.claude_stream = stream;
                guard.bump();
            }
        }
        "user" => {
            if let Some(blocks) = event.pointer("/message/content").and_then(Value::as_array) {
                let mut guard = shared.lock();
                apply_claude_user_blocks(&mut guard.transcript, blocks);
                guard.bump();
            }
        }
        "result" => {
            let is_error = event
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let error = is_error.then(|| {
                event
                    .get("result")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .or_else(|| {
                        // Claude's error_during_execution mixes CLI telemetry into errors.
                        event["errors"]
                            .as_array()?
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .find(|text| !text.is_empty() && !text.starts_with("[ede_diagnostic]"))
                    })
                    .unwrap_or("Claude turn failed")
                    .to_owned()
            });
            let mut guard = shared.lock();
            guard.finish_turn(error);
        }
        "control_request" => {
            let req_id = event
                .get("request_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let req = event.get("request").cloned().unwrap_or(Value::Null);
            let subtype = req
                .get("subtype")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if subtype != "can_use_tool" {
                if !req_id.is_empty() {
                    let _ = stdin.send(json!({
                        "type": "control_response",
                        "response": {
                            "subtype": "error",
                            "request_id": req_id,
                            "error": format!("Unsupported control request: {subtype}"),
                        }
                    }));
                }
                return;
            }
            let tool_name = req
                .get("tool_name")
                .and_then(Value::as_str)
                .unwrap_or("Tool");
            let input = req.get("input").cloned().unwrap_or(Value::Null);

            let asked = if tool_name == "AskUserQuestion" {
                let questions = input
                    .get("questions")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .enumerate()
                            .map(|(idx, q)| {
                                let text = q
                                    .get("question")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned();
                                let multiple = q
                                    .get("multiSelect")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                let options = q
                                    .get("options")
                                    .and_then(Value::as_array)
                                    .map(|opts| {
                                        opts.iter()
                                            .filter_map(|o| {
                                                let label =
                                                    o.get("label").and_then(Value::as_str)?;
                                                Some(AskedOption {
                                                    id: label.to_owned(),
                                                    label: label.to_owned(),
                                                })
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                AskedQuestion {
                                    id: idx.to_string(),
                                    text,
                                    multiple,
                                    options,
                                }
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
            } else {
                let (kind, subject) = classify_claude_permission(tool_name, &input);
                AskedItem {
                    id: req_id.clone(),
                    kind,
                    subject,
                    why: String::new(),
                    questions: Vec::new(),
                }
            };

            let (tx, mut rx) = mpsc::unbounded_channel::<Verdict>();
            shared.lock().push_approval(asked, tx);

            let stdin = stdin.clone();
            let tool_name = tool_name.to_owned();
            tokio::spawn(async move {
                let verdict = rx.recv().await.unwrap_or(Verdict::Reject);
                let resp = match verdict {
                    Verdict::Approve | Verdict::Always => json!({
                        "behavior": "allow",
                        "updatedInput": input,
                    }),
                    Verdict::Answers(answers) => {
                        let mut updated = input.clone();
                        if tool_name == "AskUserQuestion" {
                            let mut map = serde_json::Map::new();
                            for ans in answers {
                                let mut vals = ans.options;
                                if !ans.text.trim().is_empty() {
                                    vals.push(ans.text);
                                }
                                map.insert(ans.question, json!(vals.join(", ")));
                            }
                            if let Some(obj) = updated.as_object_mut() {
                                obj.insert("answers".into(), Value::Object(map));
                            }
                        }
                        json!({
                            "behavior": "allow",
                            "updatedInput": updated,
                        })
                    }
                    Verdict::Reject => json!({
                        "behavior": "deny",
                        "message": "Denied from mobile remote control",
                    }),
                };
                let _ = stdin.send(json!({
                    "type": "control_response",
                    "response": {
                        "subtype": "success",
                        "request_id": req_id,
                        "response": resp,
                    }
                }));
            });
        }
        _ => {}
    }
}

fn classify_claude_permission(tool_name: &str, input: &Value) -> (&'static str, String) {
    match tool_name {
        "Bash" => (
            "command",
            input
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ),
        "Edit" | "Write" | "MultiEdit" => (
            "write",
            input
                .get("file_path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ),
        "Read" => (
            "read",
            input
                .get("file_path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ),
        "WebSearch" => (
            "web_search",
            input
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ),
        "WebFetch" => (
            "web_fetch",
            input
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ),
        "ExitPlanMode" => ("plan", "Approve plan".into()),
        _ => ("tool", tool_name.to_owned()),
    }
}

fn extract_partial_json_string(raw: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = raw.find(&needle)? + needle.len();
    let rest = raw[start..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'b' => out.push('\u{0008}'),
                'f' => out.push('\u{000C}'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    if hex.len() < 4 {
                        return None;
                    }
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(decoded) = char::from_u32(code) {
                            out.push(decoded);
                        }
                    }
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

fn preview_partial_tool_input(name: &str, partial_json: &str) -> Option<Value> {
    if let Ok(parsed) = serde_json::from_str::<Value>(partial_json) {
        return Some(parsed);
    }
    match name {
        "Edit" | "Write" | "MultiEdit" | "Read" => {
            extract_partial_json_string(partial_json, "file_path")
                .map(|path| json!({ "file_path": path }))
        }
        "Bash" => extract_partial_json_string(partial_json, "command")
            .map(|command| json!({ "command": command })),
        "Glob" | "Grep" => extract_partial_json_string(partial_json, "pattern")
            .map(|pattern| json!({ "pattern": pattern })),
        "WebSearch" => extract_partial_json_string(partial_json, "query")
            .map(|query| json!({ "query": query })),
        _ => None,
    }
}

fn apply_claude_assistant_blocks(
    transcript: &mut Transcript,
    blocks: &[Value],
    replay: bool,
    msg_id: Option<&str>,
    mut stream: Option<&mut StreamState>,
) {
    let mut reusable_keys: Vec<String> = if replay {
        Vec::new()
    } else if let Some(s) = stream.as_deref_mut() {
        let same_msg = msg_id.is_some() && msg_id == s.applied_message_id.as_deref();
        if same_msg {
            s.message_text_keys.clone()
        } else {
            s.applied_message_id = msg_id.map(ToOwned::to_owned);
            s.message_text_keys.clear();
            std::mem::take(&mut s.streamed_text_keys)
        }
    } else {
        Vec::new()
    };
    let mut text_index = 0usize;
    for block in blocks {
        let kind = block
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "text" => {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    if let Some(key) = reusable_keys.get(text_index) {
                        if !transcript.update_assistant_by_key(key, text) {
                            transcript.wrote(text);
                        }
                    } else {
                        transcript.wrote(text);
                        if !replay {
                            if let Some(key) = transcript.last_key().map(ToOwned::to_owned) {
                                reusable_keys.push(key);
                            }
                        }
                    }
                    text_index += 1;
                }
            }
            "thinking" if replay => {
                if let Some(thinking) = block.get("thinking").and_then(Value::as_str) {
                    transcript.thought(thinking);
                }
            }
            "tool_use" => {
                let id = block
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let name = block.get("name").and_then(Value::as_str).unwrap_or("Tool");
                let input = block.get("input").unwrap_or(&Value::Null);
                let (tool, todos) = claude_tool_view(name, input);
                transcript.upsert_tool(id, tool, todos, (!replay).then_some("loading"));
            }
            _ => {}
        }
    }
    if !replay {
        if let Some(s) = stream {
            if msg_id.is_some() {
                s.message_text_keys = reusable_keys;
            }
        }
    }
}

fn apply_claude_user_blocks(transcript: &mut Transcript, blocks: &[Value]) {
    for block in blocks {
        if block.get("type").and_then(Value::as_str) != Some("tool_result") {
            continue;
        }
        let id = block
            .get("tool_use_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if id.is_empty() {
            continue;
        }
        let is_error = block
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let output = match block.get("content") {
            Some(Value::String(s)) => tail(s),
            Some(Value::Array(arr)) => tail(
                &arr.iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => String::new(),
        };
        let status = is_error.then_some("error");
        // Preserve existing tool metadata (kind, title, path, command, detail) while attaching output.
        transcript.complete_tool(&id, output, status);
    }
}

fn claude_tool_view(name: &str, input: &Value) -> (ToolView, Vec<Todo>) {
    match name {
        "Bash" => (
            ToolView {
                kind: "run",
                title: "Run".into(),
                command: input
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                ..ToolView::default()
            },
            Vec::new(),
        ),
        "Read" => {
            let path = input
                .get("file_path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            (
                ToolView {
                    kind: "read",
                    title: short_name(&path, "Read"),
                    path,
                    ..ToolView::default()
                },
                Vec::new(),
            )
        }
        "Edit" | "Write" | "MultiEdit" => {
            let path = input
                .get("file_path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            (
                ToolView {
                    kind: "edit",
                    title: short_name(&path, "Edit"),
                    path,
                    ..ToolView::default()
                },
                Vec::new(),
            )
        }
        "Glob" | "Grep" | "WebSearch" => (
            ToolView {
                kind: "search",
                title: name.to_owned(),
                detail: input
                    .get("pattern")
                    .or_else(|| input.get("query"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                ..ToolView::default()
            },
            Vec::new(),
        ),
        "TodoWrite" => {
            let todos = input
                .get("todos")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|t| {
                            let text = t.get("content").and_then(Value::as_str)?.to_owned();
                            let state = match t.get("status").and_then(Value::as_str) {
                                Some("completed") => "completed",
                                Some("in_progress") => "in_progress",
                                Some("cancelled") => "cancelled",
                                _ => "pending",
                            };
                            Some(Todo { text, state })
                        })
                        .collect()
                })
                .unwrap_or_default();
            (
                ToolView {
                    kind: "tool",
                    title: "Todos".into(),
                    ..ToolView::default()
                },
                todos,
            )
        }
        _ => (
            ToolView {
                kind: "tool",
                title: name.to_owned(),
                ..ToolView::default()
            },
            Vec::new(),
        ),
    }
}

fn short_name(path: &str, fallback: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

fn claude_projects_dir() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let dir = home.join(".claude").join("projects");
    dir.is_dir().then_some(dir)
}

fn scan_claude_projects() -> Vec<AgentSessionSummary> {
    let Some(root) = claude_projects_dir() else {
        return Vec::new();
    };
    scan_projects_in(&root, |path| File::open(path))
}

// Keep room for the 4 MiB image allowance after base64 encoding, even on the first line.
const MAX_SUMMARY_BYTES: u64 = 8 * 1024 * 1024;

fn scan_projects_in(
    root: &Path,
    mut open: impl FnMut(&Path) -> std::io::Result<File>,
) -> Vec<AgentSessionSummary> {
    let mut candidates = Vec::new();
    let Ok(project_dirs) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    for project_entry in project_dirs.flatten() {
        let path = project_entry.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&path) else {
            continue;
        };
        for file_entry in files.flatten() {
            let file_path = file_entry.path();
            if file_path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(stem) = file_path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if stem.starts_with("agent-") {
                continue;
            }
            let Ok(meta) = file_path.metadata() else {
                continue;
            };
            if !meta.is_file() || meta.len() == 0 {
                continue;
            }
            let updated_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            candidates.push((updated_ms, file_path));
        }
    }
    // Like T3 AgentSessionScanner, rank by mtime before opening any transcript.
    // Limit successful summaries so a corrupt or vanished file never takes a slot.
    candidates.sort_by_key(|(updated_ms, _)| std::cmp::Reverse(*updated_ms));
    candidates
        .into_iter()
        .filter_map(|(updated_ms, path)| {
            let stem = path.file_stem()?.to_str()?;
            summarize_claude_jsonl(open(&path).ok()?, stem, updated_ms)
        })
        .take(40)
        .collect()
}

fn summarize_claude_jsonl(file: File, stem: &str, updated_ms: i64) -> Option<AgentSessionSummary> {
    let reader = StdBufReader::new(file.take(MAX_SUMMARY_BYTES));
    let mut cwd = String::new();
    let mut title = String::new();
    let mut has_user_image = false;
    for line in reader.lines().take(30).map_while(Result::ok) {
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if cwd.is_empty() {
            if let Some(found) = val.get("cwd").and_then(Value::as_str) {
                cwd = found.to_owned();
            }
        }
        if title.is_empty() && val.get("type").and_then(Value::as_str) == Some("user") {
            if let Some(content) = val.pointer("/message/content") {
                if let Some(s) = content.as_str() {
                    title = s.chars().take(80).collect();
                } else if let Some(arr) = content.as_array() {
                    has_user_image |= arr.iter().any(|part| part["type"] == "image");
                    for part in arr {
                        if part.get("type").and_then(Value::as_str) == Some("text") {
                            if let Some(s) = part.get("text").and_then(Value::as_str) {
                                title = s.chars().take(80).collect();
                                break;
                            }
                        }
                    }
                }
            }
        }
        if !cwd.is_empty() && !title.is_empty() {
            break;
        }
    }
    if title.is_empty() && !has_user_image {
        return None;
    }
    Some(AgentSessionSummary {
        id: AgentKind::ClaudeCode.format_session_id(stem),
        agent: AgentKind::ClaudeCode,
        workspace: cwd,
        title,
        state: "idle",
        updated_ms,
    })
}

fn find_claude_jsonl(root: &Path, session_id: &str) -> Option<(PathBuf, JsonlStamp)> {
    let target = format!("{session_id}.jsonl");
    for project_entry in std::fs::read_dir(root).ok()?.flatten() {
        let candidate = project_entry.path().join(&target);
        if !candidate.is_file() {
            continue;
        }
        let meta = candidate.metadata().ok()?;
        let stamp = (meta.len(), meta.modified().ok());
        return Some((candidate, stamp));
    }
    None
}

fn jsonl_stamp_in(root: &Path, session_id: &str) -> Option<JsonlStamp> {
    find_claude_jsonl(root, session_id).map(|(_, stamp)| stamp)
}

fn load_claude_jsonl_if_changed(
    root: &Path,
    session_id: &str,
    force: bool,
    prev_stamp: Option<JsonlStamp>,
) -> Option<(String, Transcript, JsonlStamp)> {
    let (candidate, stamp) = find_claude_jsonl(root, session_id)?;
    let changed = match prev_stamp {
        Some((old_len, old_mtime)) => stamp.0 != old_len || stamp.1 != old_mtime,
        None => force,
    };
    if !force && !changed {
        return None;
    }
    let file = File::open(candidate).ok()?;
    let reader = StdBufReader::new(file);
    let mut transcript = Transcript::default();
    let mut cwd = String::new();
    for line in reader.lines().map_while(Result::ok) {
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if cwd.is_empty() {
            if let Some(found) = val.get("cwd").and_then(Value::as_str) {
                cwd = found.to_owned();
            }
        }
        match val.get("type").and_then(Value::as_str) {
            Some("user") => match val.pointer("/message/content") {
                Some(Value::String(s)) => transcript.said(s),
                Some(Value::Array(arr)) => {
                    let text: String = arr
                        .iter()
                        .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let images = arr.iter().filter(|p| p["type"] == "image").count();
                    if !text.trim().is_empty() || images > 0 {
                        transcript.said_with_images(&text, images);
                        for block in arr.iter().filter(|block| block["type"] == "image") {
                            if let Some(data) =
                                block.pointer("/source/data").and_then(Value::as_str)
                            {
                                transcript.attach_encoded_image(data);
                            }
                        }
                    }
                    apply_claude_user_blocks(&mut transcript, arr);
                }
                _ => {}
            },
            Some("assistant") => {
                if let Some(blocks) = val.pointer("/message/content").and_then(Value::as_array) {
                    apply_claude_assistant_blocks(&mut transcript, blocks, true, None, None);
                }
            }
            _ => {}
        }
    }
    transcript.finish_replay();
    Some((cwd, transcript, stamp))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_forty_usable_sessions_do_not_require_opening_older_history() {
        use std::time::{Duration, Instant, UNIX_EPOCH};
        let root = tempfile::tempdir().unwrap();
        for project in ["first", "second"] {
            std::fs::create_dir(root.path().join(project)).unwrap();
        }
        let write = |i: u64, name: &str, bytes: &str| {
            let project = if i.is_multiple_of(2) {
                "first"
            } else {
                "second"
            };
            let path = root.path().join(project).join(name);
            std::fs::write(&path, bytes).unwrap();
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + i))
                .unwrap();
        };
        for i in 0..96 {
            let record=json!({"type":"user","cwd":"/example","message":{"content":[{"type":"text","text":format!("chat {i}")}]}}).to_string();
            write(i, &format!("{i}.jsonl"), &record);
        }
        write(96, "corrupt.jsonl", "{broken");
        write(97, "empty.jsonl", "");
        write(98, "agent-child.jsonl", "{}");
        write(
            99,
            "late.jsonl",
            &format!(
                "{}{}",
                "{}\n".repeat(30),
                json!({"type":"user","message":{"content":"too late"}})
            ),
        );
        write(100, "gone.jsonl", "{}");
        let mut opened = 0;
        let start = Instant::now();
        let rows = scan_projects_in(root.path(), |path| {
            opened += 1;
            if path.ends_with("gone.jsonl") {
                return Err(std::io::ErrorKind::NotFound.into());
            }
            File::open(path)
        });
        eprintln!(
            "Claude summary scan: 101 entries, {opened} attempted opens, {} rows, {:?}",
            rows.len(),
            start.elapsed()
        );
        assert_eq!(rows.len(), 40);
        for (row, index) in rows.iter().zip((56..96).rev()) {
            assert_eq!(row.id, format!("claude:{index}"));
            assert_eq!(row.title, format!("chat {index}"));
            assert_eq!(row.workspace, "/example");
        }
        assert_eq!(opened, 43);
    }

    #[test]
    fn image_only_claude_conversations_remain_discoverable_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        for (name, kind) in [("photo", "image"), ("tool", "tool_result")] {
            let message = json!({"type":"user","cwd":"/project","message":{"content":[
                {"type":kind,"source":{"data":"private"}}
            ]}});
            std::fs::write(project.join(format!("{name}.jsonl")), message.to_string()).unwrap();
        }
        let rows = scan_projects_in(root.path(), |path| File::open(path));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "claude:photo");
        assert!(rows[0].title.is_empty());
    }

    #[test]
    fn oversized_image_lines_cannot_force_the_sidebar_to_read_the_whole_transcript() {
        use std::io::{Seek, Write};
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let path = project.join("huge.jsonl");
        let mut file = File::create(&path).unwrap();
        file.write_all(
            br#"{"type":"user","message":{"content":[{"type":"image","source":{"data":""#,
        )
        .unwrap();
        file.set_len(MAX_SUMMARY_BYTES * 2).unwrap();
        drop(file);
        let mut observed = File::open(&path).unwrap();
        let rows = scan_projects_in(root.path(), |_| observed.try_clone());
        assert!(rows.is_empty());
        assert!(observed.stream_position().unwrap() <= MAX_SUMMARY_BYTES);
    }

    #[test]
    fn older_claude_releases_only_offer_the_efforts_the_binary_accepts() {
        assert!(parse_efforts(" --model <model>").is_empty());
        for values in [
            "low, medium, high",
            "low, medium, high, max",
            "low, medium, high, xhigh, max",
        ] {
            let choices=parse_efforts(&format!("  --effort <level>     Effort level for the current session ({values})\n  --model <model> max"));
            assert!(choices
                .iter()
                .map(|v| v["id"].as_str().unwrap())
                .eq(values.split(", ")));
        }
    }
    #[test]
    fn new_and_resumed_cli_turns_send_the_selected_model_and_effort_together() {
        for resume in [false, true] {
            let args = turn_args("x", Some("model-hash"), Some("plan"), Some("high"), resume);
            assert!(args.windows(2).any(|a| a == ["--model", "model-hash"]));
            assert!(args.windows(2).any(|a| a == ["--effort", "high"]));
            assert!(args.contains(&if resume { "--resume" } else { "--session-id" }));
            assert!(!turn_args("x", None, None, None, resume).contains(&"--effort"));
        }
    }

    #[tokio::test]
    async fn losing_access_before_dispatch_prevents_even_starting_claude() {
        let hub = AgentHub::new();
        let shared = hub.get_or_create_session(
            "claude:stale",
            AgentKind::ClaudeCode,
            String::new(),
            String::new(),
        );
        let grant = tokio_util::sync::CancellationToken::new();
        grant.cancel();
        let prompt = Prompt {
            grant: &grant,
            ..Prompt::text("phone")
        };
        // An invalid process argument prevents a real launch even on regression.
        let error = ClaudeDriver::default()
            .send(&hub, "stale\0", &shared, prompt, None, None, None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("authorization"));
        assert!(shared.lock().transcript.rows().is_empty());
    }

    #[tokio::test]
    async fn stop_interrupts_only_the_live_claude_process_and_reports_a_closed_pipe() {
        let driver = ClaudeDriver::default();
        let (stdin, mut rx) = mpsc::unbounded_channel();
        driver.active.lock().insert(
            "active".into(),
            ActiveClaude {
                stdin,
                child: Arc::new(AsyncMutex::new(None)),
            },
        );
        driver.stop("other").await.unwrap();
        assert!(rx.try_recv().is_err());
        driver.stop("active").await.unwrap();
        let message = rx.try_recv().unwrap();
        assert_eq!(message["type"], "control_request");
        assert_eq!(message["request"]["subtype"], "interrupt");
        drop(rx);
        assert!(driver.stop("active").await.is_err());
    }

    #[test]
    fn claude_reports_model_rejection_without_cli_telemetry() {
        let shared = AgentHub::new().get_or_create_session(
            "claude:1",
            AgentKind::ClaudeCode,
            String::new(),
            String::new(),
        );
        let (tx, _) = mpsc::unbounded_channel();
        shared.lock().transcript.start_turn("1".into());
        handle_claude_event(
            &shared,
            &tx,
            &json!({"type":"result","subtype":"error_during_execution","is_error":true,"errors":["[ede_diagnostic] cli metadata","Selected model is unavailable"]}),
        );
        assert_eq!(
            shared.lock().snapshot().status["error"],
            "Selected model is unavailable"
        );
    }
    #[test]
    fn claude_displays_final_text_once_with_or_without_partial_messages() {
        for stream in [false, true] {
            let shared = AgentHub::new().get_or_create_session(
                "claude:1",
                AgentKind::ClaudeCode,
                String::new(),
                String::new(),
            );
            let (tx, _) = mpsc::unbounded_channel();
            if stream {
                handle_claude_event(
                    &shared,
                    &tx,
                    &json!({"type":"stream_event","event":{"delta":{"type":"text_delta","text":"hello"}}}),
                );
            }
            handle_claude_event(
                &shared,
                &tx,
                &json!({"type":"assistant","message":{"content":[{"type":"text","text":"hello"}]}}),
            );
            let rows = shared.lock().snapshot().rows;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].kind(), "assistant");
            assert_eq!(rows[0].text(), "hello");
            assert_eq!(rows[0].blocks, crate::remote::markdown::blocks("hello"));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn slow_claude_help_probe_must_not_stall_the_streaming_loop() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("claude");
        std::fs::write(
            &fake,
            "#!/bin/sh\nsleep 1\necho '  --effort <level>  Effort level (low, medium, high)'\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();

        let driver = ClaudeDriver {
            exe_override: Some(fake),
            ..Default::default()
        };
        let hub = AgentHub::new();
        let shared = hub.get_or_create_session(
            "claude:slow-effort",
            AgentKind::ClaudeCode,
            String::new(),
            String::new(),
        );
        let notify = Arc::new(tokio::sync::Notify::new());
        let woken = Arc::clone(&notify);
        let shared_cb = Arc::clone(&shared);
        let start = std::time::Instant::now();
        // The 40ms streaming publish lookup must return immediately without waiting 1s for --help.
        let initial = driver.effort_choices_cached(Some(Arc::new(move || {
            shared_cb.lock().bump();
            woken.notify_one();
        })));
        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(250),
            "effort lookup stalled streaming loop for {elapsed:?} (returned {initial:?})"
        );
        assert!(initial.is_empty());
        tokio::time::timeout(std::time::Duration::from_secs(3), notify.notified())
            .await
            .expect("background probe must notify when ready");
        let cached_start = std::time::Instant::now();
        let cached = driver.effort_choices_cached(None);
        assert!(cached_start.elapsed() < std::time::Duration::from_millis(10));
        assert_eq!(cached.len(), 3);
        assert_eq!(cached[0]["id"], "low");
        assert_eq!(cached[2]["id"], "high");
    }

    #[test]
    fn claude_streams_tool_use_start_input_json_preview_and_preserves_tool_metadata_on_result() {
        let shared = AgentHub::new().get_or_create_session(
            "claude:stream-tool",
            AgentKind::ClaudeCode,
            String::new(),
            String::new(),
        );
        let (tx, _rx) = mpsc::unbounded_channel();
        handle_claude_event(
            &shared,
            &tx,
            &json!({
                "type": "stream_event",
                "event": {
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": { "type": "tool_use", "id": "tu_1", "name": "Write", "input": {} }
                }
            }),
        );
        {
            let rows = shared.lock().snapshot().rows;
            assert_eq!(
                rows.len(),
                1,
                "tool_use start must create a live tool row immediately"
            );
            assert_eq!(rows[0].status(), Some("loading"));
            assert_eq!(rows[0].tool().unwrap().kind, "edit");
        }
        handle_claude_event(
            &shared,
            &tx,
            &json!({
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": { "type": "input_json_delta", "partial_json": "{\"file_path\":\"src/app.rs\",\"content\":\"fn main() {" }
                }
            }),
        );
        {
            let rows = shared.lock().snapshot().rows;
            let tool = rows[0].tool().unwrap();
            assert_eq!(tool.path, "src/app.rs");
            assert_eq!(tool.title, "app.rs");
            assert_eq!(rows[0].status(), Some("loading"));
        }
        handle_claude_event(
            &shared,
            &tx,
            &json!({
                "type": "stream_event",
                "event": { "type": "content_block_stop", "index": 0 }
            }),
        );
        handle_claude_event(
            &shared,
            &tx,
            &json!({
                "type": "user",
                "message": {
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": "tu_1",
                        "content": "File written successfully",
                        "is_error": false
                    }]
                }
            }),
        );
        let rows = shared.lock().snapshot().rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status(), None);
        let tool = rows[0].tool().unwrap();
        assert_eq!(tool.kind, "edit");
        assert_eq!(tool.title, "app.rs");
        assert_eq!(tool.path, "src/app.rs");
        assert_eq!(tool.output, "File written successfully");
    }

    #[test]
    fn claude_preserves_consecutive_and_non_streamed_assistant_text_blocks() {
        let shared = AgentHub::new().get_or_create_session(
            "claude:consecutive-text",
            AgentKind::ClaudeCode,
            String::new(),
            String::new(),
        );
        let (tx, _rx) = mpsc::unbounded_channel();
        handle_claude_event(
            &shared,
            &tx,
            &json!({"type":"assistant","message":{"content":[{"type":"text","text":"First"}]}}),
        );
        handle_claude_event(
            &shared,
            &tx,
            &json!({"type":"assistant","message":{"content":[{"type":"text","text":"Second"}]}}),
        );
        handle_claude_event(
            &shared,
            &tx,
            &json!({"type":"assistant","message":{"content":[{"type":"text","text":"Third"},{"type":"text","text":"Fourth"}]}}),
        );
        let rows = shared.lock().snapshot().rows;
        let texts: Vec<&str> = rows.iter().map(|r| r.text()).collect();
        assert_eq!(texts, vec!["First", "Second", "Third", "Fourth"]);

        // Streamed text followed by tool_use then full assistant payload must not duplicate text.
        let streamed = AgentHub::new().get_or_create_session(
            "claude:streamed-then-tool",
            AgentKind::ClaudeCode,
            String::new(),
            String::new(),
        );
        handle_claude_event(
            &streamed,
            &tx,
            &json!({"type":"stream_event","event":{"type":"message_start"}}),
        );
        handle_claude_event(
            &streamed,
            &tx,
            &json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Running check"}}}),
        );
        handle_claude_event(
            &streamed,
            &tx,
            &json!({"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"t1","name":"Bash","input":{}}}}),
        );
        handle_claude_event(
            &streamed,
            &tx,
            &json!({"type":"assistant","message":{"id":"msg_1","content":[
                {"type":"text","text":"Running check"},
                {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}
            ]}}),
        );
        let rows = streamed.lock().snapshot().rows;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind(), "assistant");
        assert_eq!(rows[0].text(), "Running check");
        assert_eq!(rows[1].kind(), "tool");
        assert_eq!(rows[1].tool().unwrap().command, "ls");
    }

    #[test]
    fn claude_replies_to_non_permission_control_request_instead_of_hanging() {
        let shared = AgentHub::new().get_or_create_session(
            "claude:control",
            AgentKind::ClaudeCode,
            String::new(),
            String::new(),
        );
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_claude_event(
            &shared,
            &tx,
            &json!({
                "type": "control_request",
                "request_id": "req-hook-1",
                "request": { "subtype": "hook_callback" }
            }),
        );
        let reply = rx
            .try_recv()
            .expect("non-can_use_tool control_request must receive a control_response");
        assert_eq!(reply["type"], "control_response");
        assert_eq!(reply["response"]["request_id"], "req-hook-1");
    }

    #[tokio::test]
    async fn claude_attach_reloads_grown_jsonl_when_idle_without_clobbering_live_turn() {
        let root = tempfile::tempdir().unwrap();
        let proj = root.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let path = proj.join("sess-1.jsonl");
        let line1 = json!({"type":"user","cwd":"/work","message":{"content":"first"}}).to_string();
        std::fs::write(&path, format!("{line1}\n")).unwrap();

        let driver = ClaudeDriver {
            projects_dir_override: Some(root.path().to_path_buf()),
            ..Default::default()
        };
        let hub = AgentHub::new();
        let shared = hub.get_or_create_session(
            "claude:sess-1",
            AgentKind::ClaudeCode,
            String::new(),
            String::new(),
        );
        driver.attach("sess-1", &shared).await.unwrap();
        assert_eq!(shared.lock().snapshot().rows.len(), 1);
        assert_eq!(shared.lock().snapshot().rows[0].text(), "first");

        // External Claude process appends a second turn to the same .jsonl file.
        let line2 =
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"second"}]}})
                .to_string();
        std::fs::write(&path, format!("{line1}\n{line2}\n")).unwrap();
        driver.attach("sess-1", &shared).await.unwrap();
        let rows = shared.lock().snapshot().rows;
        assert_eq!(rows.len(), 2, "attach must reload grown jsonl while idle");
        assert_eq!(rows[1].text(), "second");

        // While a turn is running in-process, attach must NOT clobber the live transcript.
        {
            let mut guard = shared.lock();
            guard.transcript.said("live-prompt");
            guard.transcript.start_turn("t-live".into());
        }
        let line3 = json!({"type":"user","message":{"content":"disk-only"}}).to_string();
        std::fs::write(&path, format!("{line1}\n{line2}\n{line3}\n")).unwrap();
        driver.attach("sess-1", &shared).await.unwrap();
        let rows = shared.lock().snapshot().rows;
        assert_eq!(rows.last().unwrap().text(), "live-prompt");
    }
}
