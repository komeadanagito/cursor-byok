//! Drives Claude Code via `claude --output-format stream-json --input-format stream-json` and discovers `~/.claude/projects` sessions.
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader as StdBufReader},
    path::{Path, PathBuf},
    sync::Arc,
};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Child,
    sync::mpsc,
};
use uuid::Uuid;

use crate::{Error, Result};

use super::{
    now_ms,
    process::{build_command, resolve_executable},
    AgentHub, AgentKind, AgentSessionSummary, SharedSession,
};
use crate::remote::{
    sessions::Verdict,
    transcript::{tail, AskedItem, AskedOption, AskedQuestion, Todo, ToolView, Transcript},
};

#[derive(Clone, Default)]
pub(super) struct ClaudeDriver {
    active: Arc<Mutex<HashMap<String, ActiveClaude>>>,
}

#[derive(Clone)]
struct ActiveClaude {
    stdin: mpsc::UnboundedSender<Value>,
    _child: Arc<Mutex<Option<Child>>>,
}

impl ClaudeDriver {
    pub fn is_available(&self) -> bool {
        resolve_executable("claude").is_some()
    }

    pub async fn list_sessions(&self) -> Vec<AgentSessionSummary> {
        tokio::task::spawn_blocking(scan_claude_projects)
            .await
            .unwrap_or_default()
    }

    pub async fn attach(&self, raw_id: &str, shared: &SharedSession) -> Result<()> {
        let should_restore = {
            let guard = shared.lock();
            !guard.open && guard.transcript.rows().is_empty()
        };
        if should_restore {
            let id = raw_id.to_owned();
            if let Ok(Some((cwd, transcript_rows))) =
                tokio::task::spawn_blocking(move || load_claude_jsonl(&id)).await
            {
                let mut guard = shared.lock();
                if !cwd.is_empty() && guard.workspace.is_empty() {
                    guard.workspace = cwd;
                }
                guard.transcript = transcript_rows;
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
        text: &str,
        model: Option<&str>,
        mode: Option<&str>,
        _effort: Option<&str>,
    ) -> Result<SharedSession> {
        let raw_id = Uuid::new_v4().to_string();
        let full_id = AgentKind::ClaudeCode.format_session_id(&raw_id);
        let title: String = text.chars().take(60).collect();
        let shared =
            hub.get_or_create_session(&full_id, AgentKind::ClaudeCode, workspace.into(), title);
        {
            let mut guard = shared.lock();
            guard.open = true;
            guard.model = model.map(ToOwned::to_owned);
            guard.mode = mode.map(ToOwned::to_owned);
        }
        self.spawn_and_send(&raw_id, &shared, workspace, text, model, mode, false)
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
        if let Some(active) = self.active.lock().get(raw_id).cloned() {
            {
                let mut guard = shared.lock();
                guard.transcript.said(text);
                guard.transcript.start_turn(Uuid::new_v4().to_string());
                guard.updated_ms = now_ms();
                guard.bump();
            }
            return active
                .stdin
                .send(json!({
                    "type": "user",
                    "message": { "role": "user", "content": text }
                }))
                .map_err(|_| Error::Provider("claude process closed".into()));
        }
        let workspace = shared.lock().workspace.clone();
        self.spawn_and_send(raw_id, shared, &workspace, text, model, mode, true)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_and_send(
        &self,
        raw_id: &str,
        shared: &SharedSession,
        workspace: &str,
        text: &str,
        model: Option<&str>,
        mode: Option<&str>,
        resume: bool,
    ) -> Result<()> {
        let exe = resolve_executable("claude")
            .ok_or_else(|| Error::Config("claude CLI is not installed on PATH".into()))?;
        let mut args = vec![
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
                        tracing::debug!(agent = "claude", stderr = %line, "claude stderr");
                    }
                }
            });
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

        stdin_tx
            .send(json!({
                "type": "user",
                "message": { "role": "user", "content": text }
            }))
            .map_err(|_| Error::Provider("claude: failed to send initial message".into()))?;

        let child_arc = Arc::new(Mutex::new(Some(child)));
        self.active.lock().insert(
            raw_id.to_owned(),
            ActiveClaude {
                stdin: stdin_tx.clone(),
                _child: Arc::clone(&child_arc),
            },
        );

        let active_map = Arc::clone(&self.active);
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
                handle_claude_event(&shared, &stdin_tx, &event);
            }
            active_map.lock().remove(&key);
            let child_opt = child_arc.lock().take();
            if let Some(mut c) = child_opt {
                let _ = c.wait().await;
            }
            let mut guard = shared.lock();
            if guard.transcript.running().is_some() {
                guard.transcript.finish_turn(None);
                guard.bump();
            }
        });

        Ok(())
    }

    pub async fn stop(&self, raw_id: &str) -> Result<()> {
        let Some(active) = self.active.lock().get(raw_id).cloned() else {
            return Ok(());
        };
        let _ = active.stdin.send(json!({
            "type": "control_request",
            "request_id": Uuid::new_v4().to_string(),
            "request": { "subtype": "interrupt" }
        }));
        Ok(())
    }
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
            if let Some(delta) = event.pointer("/event/delta") {
                let delta_type = delta
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let mut guard = shared.lock();
                match delta_type {
                    "text_delta" => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str) {
                            guard.transcript.push_text_delta(text);
                            guard.bump();
                        }
                    }
                    "thinking_delta" => {
                        if let Some(thinking) = delta.get("thinking").and_then(Value::as_str) {
                            guard.transcript.push_thinking_delta(thinking);
                            guard.bump();
                        }
                    }
                    _ => {}
                }
            }
        }
        "assistant" => {
            if let Some(blocks) = event.pointer("/message/content").and_then(Value::as_array) {
                let mut guard = shared.lock();
                apply_claude_assistant_blocks(&mut guard.transcript, blocks, false);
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
                    .unwrap_or("Claude turn failed")
                    .to_owned()
            });
            let mut guard = shared.lock();
            guard.transcript.finish_turn(error);
            guard.updated_ms = now_ms();
            guard.bump();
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

fn apply_claude_assistant_blocks(transcript: &mut Transcript, blocks: &[Value], replay: bool) {
    for block in blocks {
        let kind = block
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "text" if replay => {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    transcript.wrote(text);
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
        // Update existing tool row by appending output & clearing loading status.
        transcript.upsert_tool(
            id.clone(),
            ToolView {
                kind: "tool",
                title: "Tool".into(),
                output,
                ..ToolView::default()
            },
            Vec::new(),
            status,
        );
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
    let mut out = Vec::new();
    let Ok(project_dirs) = std::fs::read_dir(root) else {
        return out;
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
            if let Some(summary) = summarize_claude_jsonl(&file_path, stem) {
                out.push(summary);
            }
        }
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.updated_ms));
    out.truncate(40);
    out
}

fn summarize_claude_jsonl(path: &Path, stem: &str) -> Option<AgentSessionSummary> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() == 0 {
        return None;
    }
    let updated_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let file = File::open(path).ok()?;
    let reader = StdBufReader::new(file);
    let mut cwd = String::new();
    let mut title = String::new();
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
    if title.is_empty() {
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

fn load_claude_jsonl(session_id: &str) -> Option<(String, Transcript)> {
    let root = claude_projects_dir()?;
    let target = format!("{session_id}.jsonl");
    for project_entry in std::fs::read_dir(root).ok()?.flatten() {
        let candidate = project_entry.path().join(&target);
        if !candidate.is_file() {
            continue;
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
                        if !text.trim().is_empty() {
                            transcript.said(&text);
                        }
                    }
                    _ => {}
                },
                Some("assistant") => {
                    if let Some(blocks) = val.pointer("/message/content").and_then(Value::as_array)
                    {
                        apply_claude_assistant_blocks(&mut transcript, blocks, true);
                    }
                }
                _ => {}
            }
        }
        return Some((cwd, transcript));
    }
    None
}
