//! Incrementally syncs local Claude Code official OAuth session transcripts into llm_calls.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    model::Usage,
    store::{ImportedLlmCall, Store},
    Result,
};

use super::{
    file_mtime_ms, now_ms, parse_rfc3339_ms, truncate_chars, BATCH_SIZE, MAX_CONTEXT_MESSAGES,
    MAX_MESSAGE_CHARS, MAX_RESPONSE_CHARS,
};

pub(crate) const CALL_ID_PREFIX: &str = "claude_code:";
const PROVIDER_TYPE: &str = "claude-official";
const PROVIDER_URL: &str = "https://api.anthropic.com";
const REQUEST_TYPE: &str = "claude-code-transcript";
const REQUEST_URL: &str = "https://api.anthropic.com/v1/messages";

#[derive(Default)]
struct MessageAccum {
    call_index: i64,
    model_id: String,
    effort: Option<String>,
    created_at_ms: i64,
    stop_reason: Option<String>,
    usage: ClaudeUsage,
    thinking: Vec<String>,
    texts: Vec<String>,
    tool_calls: Vec<Value>,
    message_count: i64,
    request_messages: Vec<Value>,
}

#[derive(Default)]
struct FileCursor {
    offset: u64,
    modified: Option<SystemTime>,
    initialized: bool,
    message_count: i64,
    call_seq: i64,
    recent_messages: VecDeque<Value>,
    /// Accumulates content blocks belonging to the same `message.id` across multiple JSONL lines.
    messages_by_id: HashMap<String, MessageAccum>,
}

impl FileCursor {
    fn push_message(&mut self, msg: Value) {
        self.message_count += 1;
        if self.recent_messages.len() >= MAX_CONTEXT_MESSAGES {
            self.recent_messages.pop_front();
        }
        self.recent_messages.push_back(msg);
    }
}

#[derive(Default, Clone, Deserialize)]
struct ClaudeOutputDetails {
    thinking_tokens: Option<u64>,
}

#[derive(Default, Clone, Deserialize)]
struct ClaudeUsage {
    input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    output_tokens_details: Option<ClaudeOutputDetails>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    id: Option<String>,
    model: Option<String>,
    #[serde(default)]
    content: Value,
    stop_reason: Option<String>,
    usage: Option<ClaudeUsage>,
}

#[derive(Deserialize)]
struct ClaudeLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    effort: Option<String>,
    #[serde(rename = "sessionId")]
    session_id_camel: Option<String>,
    session_id: Option<String>,
    message: Option<ClaudeMessage>,
}

pub struct ClaudeSync {
    projects_dir: PathBuf,
    files: HashMap<PathBuf, FileCursor>,
    persisted_ids: HashSet<String>,
    loaded_db: bool,
}

impl ClaudeSync {
    pub fn new(projects_dir: PathBuf) -> Self {
        Self {
            projects_dir,
            files: HashMap::new(),
            persisted_ids: HashSet::new(),
            loaded_db: false,
        }
    }

    pub fn default_projects_dir() -> Option<PathBuf> {
        dirs::home_dir().map(|home| home.join(".claude").join("projects"))
    }

    pub async fn sync_once(&mut self, store: &Store) -> Result<usize> {
        if !self.loaded_db {
            self.persisted_ids = store.imported_call_ids_with_prefix(CALL_ID_PREFIX).await?;
            self.loaded_db = true;
        }
        if !self.projects_dir.is_dir() {
            return Ok(0);
        }

        let cutoff_ms = store
            .retention_settings()
            .await
            .ok()
            .and_then(|settings| settings.cutoff_ms(now_ms()));

        let mut jsonl_files = Vec::new();
        collect_jsonl(&self.projects_dir, 2, &mut jsonl_files);

        let mut pending: Vec<ImportedLlmCall> = Vec::new();
        let mut total_synced = 0usize;

        for path in jsonl_files {
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            let file_len = meta.len();
            let modified = meta.modified().ok();
            let fallback_ms = file_mtime_ms(modified);

            let cursor = self.files.entry(path.clone()).or_default();
            if cursor.offset == file_len && cursor.modified == modified {
                continue;
            }
            let initial_scan = !cursor.initialized;
            if file_len < cursor.offset {
                *cursor = FileCursor::default();
            }

            let Ok(mut file) = File::open(&path) else {
                continue;
            };
            if file.seek(SeekFrom::Start(cursor.offset)).is_err() {
                continue;
            }
            let mut buf = Vec::new();
            if file.read_to_end(&mut buf).is_err() {
                continue;
            }

            let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else {
                continue;
            };
            let complete = &buf[..=last_nl];
            cursor.offset += complete.len() as u64;
            cursor.modified = modified;
            cursor.initialized = true;

            let file_stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("claude-session")
                .to_owned();
            let transcript_label = path.to_string_lossy().into_owned();
            let mut touched_ids: Vec<(String, String)> = Vec::new();

            for raw_line in complete.split(|&b| b == b'\n') {
                let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
                if line.is_empty() {
                    continue;
                }
                let Ok(parsed) = serde_json::from_slice::<ClaudeLine>(line) else {
                    continue;
                };
                match parsed.kind.as_deref() {
                    Some("user") => {
                        if let Some(msg) = &parsed.message {
                            let summary = summarize_content(&msg.content);
                            if !summary.is_empty() {
                                cursor.push_message(json!({
                                    "role": "user",
                                    "content": truncate_chars(&summary, MAX_MESSAGE_CHARS),
                                }));
                            }
                        }
                    }
                    Some("assistant") => {
                        let Some(msg) = parsed.message else {
                            continue;
                        };
                        let Some(msg_id) =
                            msg.id.as_deref().map(str::trim).filter(|s| !s.is_empty())
                        else {
                            continue;
                        };
                        // Calls routed through QueryOne BYOK gateway already carry `external-api:*`
                        // and are recorded natively in `llm_calls`; skip to avoid double-counting.
                        if msg_id.starts_with("external-api:") {
                            continue;
                        }
                        let model_id = msg
                            .model
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && *s != "<synthetic>")
                            .unwrap_or("");
                        if model_id.is_empty() {
                            continue;
                        }
                        let session_id = parsed
                            .session_id_camel
                            .or(parsed.session_id)
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| file_stem.clone());
                        let created_at_ms =
                            parse_rfc3339_ms(parsed.timestamp.as_deref()).unwrap_or(fallback_ms);

                        let is_new = !cursor.messages_by_id.contains_key(msg_id);
                        if is_new {
                            cursor.call_seq += 1;
                            let snapshot: Vec<Value> =
                                cursor.recent_messages.iter().cloned().collect();
                            let message_count = cursor.message_count;
                            cursor.messages_by_id.insert(
                                msg_id.to_owned(),
                                MessageAccum {
                                    call_index: cursor.call_seq,
                                    model_id: model_id.to_owned(),
                                    effort: parsed.effort.clone(),
                                    created_at_ms,
                                    stop_reason: msg.stop_reason.clone(),
                                    usage: msg.usage.clone().unwrap_or_default(),
                                    thinking: Vec::new(),
                                    texts: Vec::new(),
                                    tool_calls: Vec::new(),
                                    message_count,
                                    request_messages: snapshot,
                                },
                            );
                        }

                        if let Some(acc) = cursor.messages_by_id.get_mut(msg_id) {
                            if let Some(usage) = msg.usage {
                                acc.usage = merge_usage(&acc.usage, &usage);
                            }
                            if msg.stop_reason.is_some() {
                                acc.stop_reason = msg.stop_reason;
                            }
                            if parsed.effort.is_some() {
                                acc.effort = parsed.effort;
                            }
                            extract_assistant_blocks(
                                &msg.content,
                                &mut acc.thinking,
                                &mut acc.texts,
                                &mut acc.tool_calls,
                            );
                        }

                        if is_new {
                            let summary = summarize_content(&msg.content);
                            if !summary.is_empty() {
                                cursor.push_message(json!({
                                    "role": "assistant",
                                    "content": truncate_chars(&summary, MAX_MESSAGE_CHARS),
                                }));
                            }
                        }

                        let key = (session_id, msg_id.to_owned());
                        if !touched_ids.contains(&key) {
                            touched_ids.push(key);
                        }
                    }
                    _ => {}
                }
            }

            for (session_id, msg_id) in touched_ids {
                let Some(acc) = cursor.messages_by_id.get(&msg_id) else {
                    continue;
                };
                if cutoff_ms.is_some_and(|cut| acc.created_at_ms < cut) {
                    continue;
                }
                let call_id = format!("{CALL_ID_PREFIX}{session_id}:{msg_id}");
                // On the first scan after startup, skip messages already persisted in SQLite;
                // after startup, any newly appended blocks update the row even mid-stream.
                if initial_scan && self.persisted_ids.contains(&call_id) {
                    continue;
                }
                if !has_any_usage(&acc.usage) && acc.texts.is_empty() && acc.tool_calls.is_empty() {
                    continue;
                }
                pending.push(build_imported_call(
                    &session_id,
                    &call_id,
                    acc,
                    &transcript_label,
                ));
                if pending.len() >= BATCH_SIZE {
                    total_synced +=
                        flush_batch(store, &mut self.persisted_ids, &mut pending).await?;
                }
            }
        }

        if !pending.is_empty() {
            total_synced += flush_batch(store, &mut self.persisted_ids, &mut pending).await?;
        }
        Ok(total_synced)
    }
}

async fn flush_batch(
    store: &Store,
    persisted_ids: &mut HashSet<String>,
    pending: &mut Vec<ImportedLlmCall>,
) -> Result<usize> {
    let count = store.upsert_imported_llm_calls(pending).await?;
    for call in pending.drain(..) {
        persisted_ids.insert(call.call_id);
    }
    Ok(count)
}

fn collect_jsonl(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && depth > 0 {
            collect_jsonl(&path, depth - 1, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
}

fn has_any_usage(u: &ClaudeUsage) -> bool {
    u.input_tokens.is_some()
        || u.cache_read_input_tokens.is_some()
        || u.cache_creation_input_tokens.is_some()
        || u.output_tokens.is_some()
}

fn merge_usage(prev: &ClaudeUsage, next: &ClaudeUsage) -> ClaudeUsage {
    let max_opt = |a: Option<u64>, b: Option<u64>| match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    };
    let thinking = max_opt(
        prev.output_tokens_details
            .as_ref()
            .and_then(|d| d.thinking_tokens),
        next.output_tokens_details
            .as_ref()
            .and_then(|d| d.thinking_tokens),
    );
    ClaudeUsage {
        input_tokens: max_opt(prev.input_tokens, next.input_tokens),
        cache_read_input_tokens: max_opt(
            prev.cache_read_input_tokens,
            next.cache_read_input_tokens,
        ),
        cache_creation_input_tokens: max_opt(
            prev.cache_creation_input_tokens,
            next.cache_creation_input_tokens,
        ),
        output_tokens: max_opt(prev.output_tokens, next.output_tokens),
        output_tokens_details: thinking.map(|t| ClaudeOutputDetails {
            thinking_tokens: Some(t),
        }),
    }
}

fn extract_assistant_blocks(
    content: &Value,
    thinking: &mut Vec<String>,
    texts: &mut Vec<String>,
    tool_calls: &mut Vec<Value>,
) {
    let Some(arr) = content.as_array() else {
        if let Some(text) = content.as_str().filter(|s| !s.is_empty()) {
            texts.push(text.to_owned());
        }
        return;
    };
    for block in arr {
        match block.get("type").and_then(Value::as_str) {
            Some("thinking") => {
                if let Some(t) = block.get("thinking").and_then(Value::as_str) {
                    if !t.is_empty() {
                        thinking.push(t.to_owned());
                    }
                }
            }
            Some("text") => {
                if let Some(t) = block.get("text").and_then(Value::as_str) {
                    if !t.is_empty() {
                        texts.push(t.to_owned());
                    }
                }
            }
            Some("tool_use") => {
                tool_calls.push(json!({
                    "id": block.get("id").cloned().unwrap_or(Value::Null),
                    "name": block.get("name").cloned().unwrap_or(Value::Null),
                    "input": block.get("input").cloned().unwrap_or(Value::Null),
                }));
            }
            _ => {}
        }
    }
}

fn summarize_content(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    let Some(arr) = content.as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for block in arr {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = block.get("text").and_then(Value::as_str) {
                    parts.push(t.to_owned());
                }
            }
            Some("tool_result") => {
                if let Some(c) = block.get("content") {
                    let s = summarize_content(c);
                    if !s.is_empty() {
                        parts.push(format!("[tool_result] {s}"));
                    }
                }
            }
            Some("tool_use") => {
                let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                parts.push(format!("[tool_use: {name}]"));
            }
            _ => {}
        }
    }
    parts.join("\n")
}

fn build_imported_call(
    session_id: &str,
    call_id: &str,
    acc: &MessageAccum,
    transcript_path: &str,
) -> ImportedLlmCall {
    // Anthropic `input_tokens` excludes cache_read and cache_creation; combine into total input.
    let fresh = acc.usage.input_tokens.unwrap_or(0);
    let cache_read = acc.usage.cache_read_input_tokens.unwrap_or(0);
    let cache_write = acc.usage.cache_creation_input_tokens.unwrap_or(0);
    let total_input = fresh.saturating_add(cache_read).saturating_add(cache_write);
    let output = acc.usage.output_tokens.unwrap_or(0);
    let reasoning = acc
        .usage
        .output_tokens_details
        .as_ref()
        .and_then(|d| d.thinking_tokens)
        .filter(|&v| v > 0);
    let has_usage = has_any_usage(&acc.usage);

    let usage = if has_usage {
        Usage {
            input_tokens: Some(total_input),
            context_input_tokens: Some(total_input),
            output_tokens: Some(output),
            total_tokens: Some(total_input.saturating_add(output)),
            cache_read_tokens: Some(cache_read),
            cache_write_tokens: (cache_write > 0).then_some(cache_write),
            reasoning_tokens: reasoning,
        }
    } else {
        Usage::default()
    };

    let finish_reason = acc.stop_reason.clone().or_else(|| {
        if !acc.tool_calls.is_empty() {
            Some("tool_use".into())
        } else {
            Some("end_turn".into())
        }
    });

    let request_headers = json!({
        "x-source": "claude-code-local-transcript",
        "x-transcript-path": transcript_path,
    });
    let request_body = json!({
        "model": acc.model_id,
        "session_id": session_id,
        "messages": acc.request_messages,
    });

    let mut response_obj = json!({
        "model": acc.model_id,
        "stop_reason": finish_reason,
        "usage": {
            "fresh_input_tokens": fresh,
            "cache_read_input_tokens": cache_read,
            "cache_creation_input_tokens": cache_write,
            "output_tokens": output,
            "thinking_tokens": reasoning,
        },
    });
    if !acc.thinking.is_empty() {
        response_obj["thinking"] =
            json!(truncate_chars(&acc.thinking.join("\n"), MAX_RESPONSE_CHARS));
    }
    if !acc.texts.is_empty() {
        response_obj["content"] = json!(truncate_chars(&acc.texts.join("\n"), MAX_RESPONSE_CHARS));
    }
    if !acc.tool_calls.is_empty() {
        response_obj["tool_calls"] = Value::Array(acc.tool_calls.clone());
    }
    let response_payload = serde_json::to_vec_pretty(&response_obj).unwrap_or_default();

    ImportedLlmCall {
        call_id: call_id.to_owned(),
        run_id: format!("{CALL_ID_PREFIX}{session_id}"),
        conversation_id: session_id.to_owned(),
        provider_call_index: acc.call_index,
        model_hash: Some(format!("claude:official:{}", acc.model_id)),
        provider_type: PROVIDER_TYPE.into(),
        provider_url: PROVIDER_URL.into(),
        request_type: REQUEST_TYPE.into(),
        request_url: REQUEST_URL.into(),
        model_id: acc.model_id.clone(),
        display_name: acc.model_id.clone(),
        reasoning_effort: acc.effort.clone(),
        status: "completed".into(),
        finish_reason,
        created_at_ms: acc.created_at_ms,
        ttfb_ms: None,
        ttft_ms: None,
        duration_ms: None,
        http_status: None,
        error_message: None,
        usage,
        message_count: acc.message_count,
        tool_count: acc.tool_calls.len() as i64,
        request_headers,
        request_body,
        response_payload,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn claude_sync_imports_official_messages_merges_blocks_and_skips_byok_gateway_calls() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("projects").join("repo-a");
        fs::create_dir_all(&proj).unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            tmp.path().join("state.db").display()
        ))
        .await
        .unwrap();

        let ts = chrono::Utc::now().to_rfc3339();
        let jsonl = format!(
            concat!(
                "{{\"type\":\"user\",\"timestamp\":\"{t}\",\"sessionId\":\"sess-1\",\"message\":{{\"role\":\"user\",\"content\":\"hello\"}}}}\n",
                "{{\"type\":\"assistant\",\"timestamp\":\"{t}\",\"sessionId\":\"sess-1\",\"effort\":\"high\",\"message\":{{\"id\":\"msg_01official\",\"model\":\"claude-sonnet-4-6\",\"content\":[{{\"type\":\"thinking\",\"thinking\":\"think\"}}],\"usage\":{{\"input_tokens\":500,\"cache_read_input_tokens\":4000,\"cache_creation_input_tokens\":200,\"output_tokens\":10}}}}}}\n",
                "{{\"type\":\"assistant\",\"timestamp\":\"{t}\",\"sessionId\":\"sess-1\",\"effort\":\"high\",\"message\":{{\"id\":\"msg_01official\",\"model\":\"claude-sonnet-4-6\",\"stop_reason\":\"end_turn\",\"content\":[{{\"type\":\"text\",\"text\":\"hi there\"}}],\"usage\":{{\"input_tokens\":500,\"cache_read_input_tokens\":4000,\"cache_creation_input_tokens\":200,\"output_tokens\":80,\"output_tokens_details\":{{\"thinking_tokens\":30}}}}}}}}\n",
                "{{\"type\":\"assistant\",\"timestamp\":\"{t}\",\"sessionId\":\"sess-1\",\"message\":{{\"id\":\"external-api:claude_code:already-logged\",\"model\":\"custom-model\",\"stop_reason\":\"end_turn\",\"content\":[{{\"type\":\"text\",\"text\":\"via gateway\"}}],\"usage\":{{\"input_tokens\":100,\"output_tokens\":20}}}}}}\n"
            ),
            t = ts
        );
        fs::write(proj.join("sess-1.jsonl"), jsonl).unwrap();

        let mut sync = ClaudeSync::new(tmp.path().join("projects"));
        assert_eq!(sync.sync_once(&store).await.unwrap(), 1);

        let calls = store.llm_calls(10).await.unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].call_id, "claude_code:sess-1:msg_01official");
        assert_eq!(calls[0].provider_type, "claude-official");
        assert_eq!(calls[0].input_tokens, Some(4700));
        assert_eq!(calls[0].cache_read_tokens, Some(4000));
        assert_eq!(calls[0].cache_write_tokens, Some(200));
        assert_eq!(calls[0].output_tokens, Some(80));
        assert_eq!(calls[0].reasoning_tokens, Some(30));

        let overview = store.overview(None, None, None, None).await.unwrap();
        assert_eq!(overview.metrics.input_tokens, 500);
        assert_eq!(overview.metrics.cache_read_tokens, 4000);
        assert_eq!(overview.metrics.cache_write_tokens, 200);
        assert_eq!(overview.metrics.output_tokens, 80);

        // Restarting ClaudeSync must skip already-persisted historical messages (0 redundant writes).
        let mut restarted = ClaudeSync::new(tmp.path().join("projects"));
        assert_eq!(
            restarted.sync_once(&store).await.unwrap(),
            0,
            "restart must not redundantly re-upsert already-persisted completed Claude messages"
        );

        // Live streaming multi-block updates with stop_reason=None must still upsert newly appended blocks.
        let live_path = proj.join("sess-live.jsonl");
        let line1 = format!(
            "{{\"type\":\"assistant\",\"timestamp\":\"{ts}\",\"sessionId\":\"sess-live\",\"message\":{{\"id\":\"msg_live\",\"model\":\"claude-sonnet-4-6\",\"content\":[{{\"type\":\"thinking\",\"thinking\":\"step 1\"}}],\"usage\":{{\"input_tokens\":100,\"output_tokens\":10}}}}}}\n"
        );
        fs::write(&live_path, &line1).unwrap();
        assert_eq!(restarted.sync_once(&store).await.unwrap(), 1);

        let line2 = format!(
            "{{\"type\":\"assistant\",\"timestamp\":\"{ts}\",\"sessionId\":\"sess-live\",\"message\":{{\"id\":\"msg_live\",\"model\":\"claude-sonnet-4-6\",\"content\":[{{\"type\":\"text\",\"text\":\"partial answer\"}}],\"usage\":{{\"input_tokens\":100,\"output_tokens\":45}}}}}}\n"
        );
        fs::write(&live_path, format!("{line1}{line2}")).unwrap();
        assert_eq!(
            restarted.sync_once(&store).await.unwrap(),
            1,
            "newly appended block on an active streaming message must update the row even while stop_reason is None"
        );
        let updated = store
            .llm_call("claude_code:sess-live:msg_live")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.output_tokens, Some(45));
    }
}
