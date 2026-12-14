//! Incrementally syncs local Codex official OAuth session rollouts into llm_calls.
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

pub(crate) const CALL_ID_PREFIX: &str = "codex:";
const PROVIDER_TYPE: &str = "codex-official";
const PROVIDER_URL: &str = "https://chatgpt.com/backend-api/codex";
const REQUEST_TYPE: &str = "codex-transcript";
const REQUEST_URL: &str = "https://chatgpt.com/backend-api/codex/responses";

#[derive(Default)]
struct FileCursor {
    offset: u64,
    modified: Option<SystemTime>,
    session_id: String,
    skip_gateway: bool,
    model_id: String,
    effort: Option<String>,
    message_count: i64,
    call_seq: i64,
    last_total_tokens: u64,
    recent_messages: VecDeque<Value>,
    pending_texts: Vec<String>,
    pending_thinking: Vec<String>,
    pending_tool_calls: Vec<Value>,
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

#[derive(Deserialize)]
struct CodexLine {
    timestamp: Option<String>,
    ordinal: Option<i64>,
    #[serde(rename = "type")]
    kind: Option<String>,
    payload: Option<Value>,
}

#[derive(Default, Deserialize)]
struct CodexTokenUsage {
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    cache_write_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    reasoning_output_tokens: Option<u64>,
    total_tokens: Option<u64>,
}

pub struct CodexSync {
    sessions_dir: PathBuf,
    files: HashMap<PathBuf, FileCursor>,
    persisted_ids: HashSet<String>,
    loaded_db: bool,
}

impl CodexSync {
    pub fn new(sessions_dir: PathBuf) -> Self {
        Self {
            sessions_dir,
            files: HashMap::new(),
            persisted_ids: HashSet::new(),
            loaded_db: false,
        }
    }

    pub fn default_sessions_dir() -> Option<PathBuf> {
        dirs::home_dir().map(|home| home.join(".codex").join("sessions"))
    }

    pub async fn sync_once(&mut self, store: &Store) -> Result<usize> {
        if !self.loaded_db {
            self.persisted_ids = store.imported_call_ids_with_prefix(CALL_ID_PREFIX).await?;
            self.loaded_db = true;
        }
        if !self.sessions_dir.is_dir() {
            return Ok(0);
        }

        let cutoff_ms = store
            .retention_settings()
            .await
            .ok()
            .and_then(|settings| settings.cutoff_ms(now_ms()));

        let mut files = Vec::new();
        collect_rollout_jsonl(&self.sessions_dir, 4, &mut files);

        let mut pending: Vec<ImportedLlmCall> = Vec::new();
        let mut total_synced = 0usize;

        for path in files {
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
            if file_len < cursor.offset {
                *cursor = FileCursor::default();
            }
            if cursor.skip_gateway {
                cursor.offset = file_len;
                cursor.modified = modified;
                continue;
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

            if cursor.session_id.is_empty() {
                cursor.session_id = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("codex-session")
                    .to_owned();
            }
            let transcript_label = path.to_string_lossy().into_owned();

            for raw_line in complete.split(|&b| b == b'\n') {
                let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
                if line.is_empty() {
                    continue;
                }
                let Ok(parsed) = serde_json::from_slice::<CodexLine>(line) else {
                    continue;
                };
                let Some(payload) = parsed.payload.as_ref() else {
                    continue;
                };
                match parsed.kind.as_deref() {
                    Some("session_meta") => {
                        if let Some(id) = payload
                            .get("session_id")
                            .or_else(|| payload.get("id"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            cursor.session_id = id.to_owned();
                        }
                        if let Some(provider) =
                            payload.get("model_provider").and_then(Value::as_str)
                        {
                            // BYOK gateway uses `custom` (or legacy `queryone`) and already
                            // logs every call under `external-api:codex:*`.
                            if matches!(provider, "custom" | "queryone") {
                                cursor.skip_gateway = true;
                                break;
                            }
                        }
                    }
                    Some("turn_context") => {
                        if let Some(model) = payload
                            .get("model")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            cursor.model_id = model.to_owned();
                        }
                        if let Some(effort) = payload
                            .get("effort")
                            .or_else(|| payload.get("reasoning_effort"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            cursor.effort = Some(effort.to_owned());
                        }
                    }
                    Some("response_item") => match payload.get("type").and_then(Value::as_str) {
                        Some("message") => {
                            let role = payload
                                .get("role")
                                .and_then(Value::as_str)
                                .unwrap_or("user");
                            let text = extract_codex_content(payload.get("content"));
                            if !text.is_empty() {
                                if role == "assistant" {
                                    cursor.pending_texts.push(text.clone());
                                }
                                if matches!(role, "user" | "assistant") {
                                    cursor.push_message(json!({
                                        "role": role,
                                        "content": truncate_chars(&text, MAX_MESSAGE_CHARS),
                                    }));
                                }
                            }
                        }
                        Some("reasoning") => {
                            let text = extract_codex_reasoning(payload);
                            if !text.is_empty() {
                                cursor.pending_thinking.push(text);
                            }
                        }
                        Some("function_call" | "custom_tool_call") => {
                            cursor.pending_tool_calls.push(json!({
                                "id": payload.get("call_id").cloned().unwrap_or(Value::Null),
                                "name": payload.get("name").cloned().unwrap_or(Value::Null),
                                "arguments": payload
                                    .get("arguments")
                                    .or_else(|| payload.get("input"))
                                    .cloned()
                                    .unwrap_or(Value::Null),
                            }));
                        }
                        Some("function_call_output" | "custom_tool_call_output") => {
                            let text = extract_codex_content(payload.get("output"));
                            if !text.is_empty() {
                                cursor.push_message(json!({
                                    "role": "tool",
                                    "content": truncate_chars(&text, MAX_MESSAGE_CHARS),
                                }));
                            }
                        }
                        _ => {}
                    },
                    Some("event_msg") => {
                        let event_type = payload.get("type").and_then(Value::as_str);
                        if event_type == Some("item_completed") {
                            if let Some(item) = payload.get("item") {
                                if item.get("type").and_then(Value::as_str) == Some("AgentMessage")
                                {
                                    let text = extract_codex_content(item.get("content"));
                                    if !text.is_empty() {
                                        cursor.pending_texts.push(text);
                                    }
                                }
                            }
                            continue;
                        }
                        if event_type != Some("token_count") {
                            continue;
                        }
                        let Some(info) = payload.get("info").filter(|v| v.is_object()) else {
                            continue;
                        };
                        let total_so_far = info
                            .pointer("/total_token_usage/total_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        // Codex may re-emit identical token_count snapshots; deduplicate by cumulative total.
                        if total_so_far == 0 || total_so_far <= cursor.last_total_tokens {
                            continue;
                        }
                        cursor.last_total_tokens = total_so_far;

                        let Ok(last_usage) = serde_json::from_value::<CodexTokenUsage>(
                            info.get("last_token_usage").cloned().unwrap_or(Value::Null),
                        ) else {
                            continue;
                        };
                        cursor.call_seq += 1;
                        let step_key = parsed.ordinal.unwrap_or(cursor.call_seq);
                        let created_at_ms =
                            parse_rfc3339_ms(parsed.timestamp.as_deref()).unwrap_or(fallback_ms);

                        let texts = std::mem::take(&mut cursor.pending_texts);
                        let thinking = std::mem::take(&mut cursor.pending_thinking);
                        let tool_calls = std::mem::take(&mut cursor.pending_tool_calls);

                        if cutoff_ms.is_some_and(|cut| created_at_ms < cut) {
                            continue;
                        }
                        let call_id = format!("{CALL_ID_PREFIX}{}:{step_key}", cursor.session_id);
                        if self.persisted_ids.contains(&call_id) {
                            continue;
                        }

                        let model_id = if cursor.model_id.is_empty() {
                            "codex"
                        } else {
                            cursor.model_id.as_str()
                        };
                        let messages_snapshot: Vec<Value> =
                            cursor.recent_messages.iter().cloned().collect();

                        pending.push(build_imported_call(
                            &cursor.session_id,
                            &call_id,
                            step_key,
                            model_id,
                            cursor.effort.clone(),
                            created_at_ms,
                            &last_usage,
                            cursor.message_count,
                            messages_snapshot,
                            &thinking,
                            &texts,
                            &tool_calls,
                            &transcript_label,
                        ));
                        if pending.len() >= BATCH_SIZE {
                            total_synced +=
                                flush_batch(store, &mut self.persisted_ids, &mut pending).await?;
                        }
                    }
                    _ => {}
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

fn collect_rollout_jsonl(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && depth > 0 {
            collect_rollout_jsonl(&path, depth - 1, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
}

fn extract_codex_content(value: Option<&Value>) -> String {
    let Some(val) = value else {
        return String::new();
    };
    if let Some(s) = val.as_str() {
        return s.to_owned();
    }
    let Some(arr) = val.as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in arr {
        if let Some(text) = item
            .get("text")
            .or_else(|| item.get("Text"))
            .and_then(Value::as_str)
        {
            if !text.is_empty() {
                parts.push(text.to_owned());
            }
        }
    }
    parts.join("\n")
}

fn extract_codex_reasoning(payload: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(summary) = payload.get("summary").and_then(Value::as_array) {
        for item in summary {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                if !text.is_empty() {
                    parts.push(text.to_owned());
                }
            }
        }
    }
    parts.join("\n")
}

#[allow(clippy::too_many_arguments)]
fn build_imported_call(
    session_id: &str,
    call_id: &str,
    step_key: i64,
    model_id: &str,
    effort: Option<String>,
    created_at_ms: i64,
    u: &CodexTokenUsage,
    message_count: i64,
    messages: Vec<Value>,
    thinking: &[String],
    texts: &[String],
    tool_calls: &[Value],
    transcript_path: &str,
) -> ImportedLlmCall {
    // OpenAI/Codex `input_tokens` already includes `cached_input_tokens` and `cache_write_input_tokens`.
    let total_input = u.input_tokens;
    let cache_read = u.cached_input_tokens;
    let cache_write = u.cache_write_input_tokens.filter(|&v| v > 0);
    let output = u.output_tokens;
    let reasoning = u.reasoning_output_tokens.filter(|&v| v > 0);
    let total_tokens = u.total_tokens.or_else(|| {
        total_input
            .zip(output)
            .map(|(i, o)| i.saturating_add(o))
            .or(total_input)
            .or(output)
    });

    let usage = Usage {
        input_tokens: total_input,
        context_input_tokens: total_input,
        output_tokens: output,
        total_tokens,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        reasoning_tokens: reasoning,
    };
    let finish_reason = if !tool_calls.is_empty() {
        Some("tool_calls".into())
    } else {
        Some("stop".into())
    };
    let request_headers = json!({
        "x-source": "codex-local-rollout",
        "x-transcript-path": transcript_path,
    });
    let request_body = json!({
        "model": model_id,
        "session_id": session_id,
        "ordinal": step_key,
        "messages": messages,
    });
    let mut response_obj = json!({
        "model": model_id,
        "usage": {
            "input_tokens": total_input,
            "cached_input_tokens": cache_read,
            "cache_write_input_tokens": cache_write,
            "output_tokens": output,
            "reasoning_output_tokens": reasoning,
            "total_tokens": total_tokens,
        },
    });
    if !thinking.is_empty() {
        response_obj["thinking"] = json!(truncate_chars(&thinking.join("\n"), MAX_RESPONSE_CHARS));
    }
    if !texts.is_empty() {
        response_obj["content"] = json!(truncate_chars(&texts.join("\n"), MAX_RESPONSE_CHARS));
    }
    if !tool_calls.is_empty() {
        response_obj["tool_calls"] = Value::Array(tool_calls.to_vec());
    }
    let response_payload = serde_json::to_vec_pretty(&response_obj).unwrap_or_default();

    ImportedLlmCall {
        call_id: call_id.to_owned(),
        run_id: format!("{CALL_ID_PREFIX}{session_id}"),
        conversation_id: session_id.to_owned(),
        provider_call_index: step_key,
        model_hash: Some(format!("codex:official:{model_id}")),
        provider_type: PROVIDER_TYPE.into(),
        provider_url: PROVIDER_URL.into(),
        request_type: REQUEST_TYPE.into(),
        request_url: REQUEST_URL.into(),
        model_id: model_id.to_owned(),
        display_name: model_id.to_owned(),
        reasoning_effort: effort,
        status: "completed".into(),
        finish_reason,
        created_at_ms,
        ttfb_ms: None,
        ttft_ms: None,
        duration_ms: None,
        http_status: None,
        error_message: None,
        usage,
        message_count,
        tool_count: tool_calls.len() as i64,
        request_headers,
        request_body,
        response_payload,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn codex_sync_imports_openai_sessions_skips_custom_gateway_and_deduplicates_token_events()
    {
        let tmp = tempfile::tempdir().unwrap();
        let day = tmp
            .path()
            .join("sessions")
            .join("2026")
            .join("12")
            .join("14");
        fs::create_dir_all(&day).unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            tmp.path().join("state.db").display()
        ))
        .await
        .unwrap();

        let ts = chrono::Utc::now().to_rfc3339();
        let official = format!(
            concat!(
                "{{\"timestamp\":\"{t}\",\"ordinal\":0,\"type\":\"session_meta\",\"payload\":{{\"session_id\":\"codex-1\",\"model_provider\":\"openai\"}}}}\n",
                "{{\"timestamp\":\"{t}\",\"ordinal\":1,\"type\":\"turn_context\",\"payload\":{{\"model\":\"gpt-6.3-astra\",\"effort\":\"high\"}}}}\n",
                "{{\"timestamp\":\"{t}\",\"ordinal\":2,\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"check tests\"}}]}}}}\n",
                "{{\"timestamp\":\"{t}\",\"ordinal\":3,\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call\",\"call_id\":\"c1\",\"name\":\"shell\",\"arguments\":\"ls\"}}}}\n",
                "{{\"timestamp\":\"{t}\",\"ordinal\":4,\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"info\":{{\"total_token_usage\":{{\"total_tokens\":12984}},\"last_token_usage\":{{\"input_tokens\":12845,\"cached_input_tokens\":9600,\"cache_write_input_tokens\":0,\"output_tokens\":139,\"reasoning_output_tokens\":30,\"total_tokens\":12984}}}}}}}}\n",
                "{{\"timestamp\":\"{t}\",\"ordinal\":5,\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"info\":{{\"total_token_usage\":{{\"total_tokens\":12984}},\"last_token_usage\":{{\"input_tokens\":12845,\"cached_input_tokens\":9600,\"cache_write_input_tokens\":0,\"output_tokens\":139,\"reasoning_output_tokens\":30,\"total_tokens\":12984}}}}}}}}\n"
            ),
            t = ts
        );
        let gateway = format!(
            concat!(
                "{{\"timestamp\":\"{t}\",\"ordinal\":0,\"type\":\"session_meta\",\"payload\":{{\"session_id\":\"codex-gw\",\"model_provider\":\"custom\"}}}}\n",
                "{{\"timestamp\":\"{t}\",\"ordinal\":1,\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"info\":{{\"total_token_usage\":{{\"total_tokens\":500}},\"last_token_usage\":{{\"input_tokens\":400,\"cached_input_tokens\":0,\"output_tokens\":100,\"total_tokens\":500}}}}}}}}\n"
            ),
            t = ts
        );
        fs::write(day.join("rollout-official.jsonl"), official).unwrap();
        fs::write(day.join("rollout-gateway.jsonl"), gateway).unwrap();

        let mut sync = CodexSync::new(tmp.path().join("sessions"));
        assert_eq!(sync.sync_once(&store).await.unwrap(), 1);

        let calls = store.llm_calls(10).await.unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].call_id, "codex:codex-1:4");
        assert_eq!(calls[0].provider_type, "codex-official");
        assert_eq!(calls[0].input_tokens, Some(12845));
        assert_eq!(calls[0].cache_read_tokens, Some(9600));
        assert_eq!(calls[0].output_tokens, Some(139));
        assert_eq!(calls[0].reasoning_tokens, Some(30));
        assert_eq!(calls[0].tool_count, 1);

        let overview = store.overview(None, None, None, None).await.unwrap();
        assert_eq!(overview.metrics.input_tokens, 3245);
        assert_eq!(overview.metrics.cache_read_tokens, 9600);
        assert_eq!(overview.metrics.output_tokens, 139);
    }
}
