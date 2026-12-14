//! Incrementally syncs local Antigravity transcript logs into llm_calls for real-time observability.
use std::{
    collections::{HashMap, VecDeque},
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chrono::DateTime;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    model::Usage,
    store::{ImportedLlmCall, Store},
    Result,
};

pub(crate) const CALL_ID_PREFIX: &str = "antigravity:";
const PROVIDER_TYPE: &str = "antigravity-official";
const PROVIDER_URL: &str = "https://cloudcode-pa.googleapis.com";
const REQUEST_TYPE: &str = "antigravity-transcript";
const REQUEST_URL: &str = "https://cloudcode-pa.googleapis.com/v1internal:streamGenerateContent";

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const MAX_CONTEXT_MESSAGES: usize = 12;
const MAX_MESSAGE_CHARS: usize = 4_000;
const MAX_RESPONSE_CHARS: usize = 16_000;
const BATCH_SIZE: usize = 100;

#[derive(Default)]
struct FileCursor {
    offset: u64,
    modified: Option<SystemTime>,
    message_count: i64,
    recent_messages: VecDeque<Value>,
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
struct TranscriptLine {
    step_index: Option<i64>,
    #[serde(rename = "type")]
    kind: Option<String>,
    status: Option<String>,
    created_at: Option<String>,
    model: Option<String>,
    input_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    output_tokens: Option<u64>,
    content: Option<String>,
    thinking: Option<String>,
    #[serde(default)]
    tool_calls: Vec<Value>,
}

pub struct AntigravitySync {
    brain_dir: PathBuf,
    files: HashMap<PathBuf, FileCursor>,
    synced_max_steps: HashMap<String, i64>,
    loaded_db_steps: bool,
}

impl AntigravitySync {
    pub fn new(brain_dir: PathBuf) -> Self {
        Self {
            brain_dir,
            files: HashMap::new(),
            synced_max_steps: HashMap::new(),
            loaded_db_steps: false,
        }
    }

    pub fn default_brain_dir() -> Option<PathBuf> {
        dirs::home_dir().map(|home| home.join(".gemini").join("antigravity").join("brain"))
    }

    /// Scans for newly appended `PLANNER_RESPONSE` entries across all local conversations.
    pub async fn sync_once(&mut self, store: &Store) -> Result<usize> {
        if !self.loaded_db_steps {
            self.synced_max_steps = store
                .imported_max_step_by_conversation(CALL_ID_PREFIX)
                .await?;
            self.loaded_db_steps = true;
        }
        if !self.brain_dir.is_dir() {
            return Ok(0);
        }

        let cutoff_ms = store
            .retention_settings()
            .await
            .ok()
            .and_then(|settings| settings.cutoff_ms(now_ms()));

        let Ok(entries) = fs::read_dir(&self.brain_dir) else {
            return Ok(0);
        };

        let mut pending: Vec<ImportedLlmCall> = Vec::new();
        let mut total_synced = 0usize;

        for entry in entries.flatten() {
            let conv_dir = entry.path();
            if !conv_dir.is_dir() {
                continue;
            }
            let Some(conv_id) = conv_dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if conv_id.is_empty() || conv_id == "tempmediaStorage" {
                continue;
            }
            let transcript_path = conv_dir
                .join(".system_generated")
                .join("logs")
                .join("transcript.jsonl");
            let Ok(meta) = fs::metadata(&transcript_path) else {
                continue;
            };
            let file_len = meta.len();
            let modified = meta.modified().ok();
            let fallback_ms = modified
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or_else(now_ms);

            let cursor = self.files.entry(transcript_path.clone()).or_default();
            if cursor.offset == file_len && cursor.modified == modified {
                continue;
            }
            if file_len < cursor.offset {
                *cursor = FileCursor::default();
            }

            let Ok(mut file) = File::open(&transcript_path) else {
                continue;
            };
            if file.seek(SeekFrom::Start(cursor.offset)).is_err() {
                continue;
            }
            let mut buf = Vec::new();
            if file.read_to_end(&mut buf).is_err() {
                continue;
            }

            // Only process complete newline-terminated lines so concurrent writes never break parsing.
            let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else {
                continue;
            };
            let complete = &buf[..=last_nl];
            cursor.offset += complete.len() as u64;
            cursor.modified = modified;

            let persisted_max = self.synced_max_steps.get(conv_id).copied();
            let transcript_label = transcript_path.to_string_lossy().into_owned();

            for raw_line in complete.split(|&b| b == b'\n') {
                let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
                if line.is_empty() {
                    continue;
                }
                let Ok(parsed) = serde_json::from_slice::<TranscriptLine>(line) else {
                    continue;
                };
                match parsed.kind.as_deref() {
                    Some("USER_INPUT") => {
                        cursor.push_message(json!({
                            "role": "user",
                            "content": truncate_chars(parsed.content.as_deref().unwrap_or(""), MAX_MESSAGE_CHARS),
                        }));
                    }
                    Some("SYSTEM_MESSAGE") => {
                        cursor.push_message(json!({
                            "role": "system",
                            "content": truncate_chars(parsed.content.as_deref().unwrap_or(""), MAX_MESSAGE_CHARS),
                        }));
                    }
                    Some("GENERIC") => {
                        cursor.push_message(json!({
                            "role": "tool",
                            "content": truncate_chars(parsed.content.as_deref().unwrap_or(""), MAX_MESSAGE_CHARS),
                        }));
                    }
                    Some("PLANNER_RESPONSE") => {
                        let Some(status) = map_status(parsed.status.as_deref()) else {
                            continue;
                        };
                        let model_id = parsed
                            .model
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("antigravity");
                        let step_index = parsed.step_index.unwrap_or(cursor.message_count);
                        let created_at_ms = parsed
                            .created_at
                            .as_deref()
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                            .map(|dt| dt.timestamp_millis())
                            .unwrap_or(fallback_ms);

                        let messages_snapshot: Vec<Value> =
                            cursor.recent_messages.iter().cloned().collect();
                        let message_count = cursor.message_count;

                        let mut assistant_msg = json!({
                            "role": "assistant",
                            "content": truncate_chars(parsed.content.as_deref().unwrap_or(""), MAX_MESSAGE_CHARS),
                        });
                        if !parsed.tool_calls.is_empty() {
                            assistant_msg["tool_calls"] = Value::Array(parsed.tool_calls.clone());
                        }
                        cursor.push_message(assistant_msg);

                        if cutoff_ms.is_some_and(|cut| created_at_ms < cut) {
                            continue;
                        }
                        if persisted_max.is_some_and(|max| step_index <= max) {
                            continue;
                        }

                        let call = build_imported_call(
                            conv_id,
                            step_index,
                            model_id,
                            status,
                            created_at_ms,
                            &parsed,
                            message_count,
                            messages_snapshot,
                            &transcript_label,
                        );
                        pending.push(call);

                        if pending.len() >= BATCH_SIZE {
                            total_synced +=
                                flush_batch(store, &mut self.synced_max_steps, &mut pending)
                                    .await?;
                        }
                    }
                    _ => {}
                }
            }
        }

        if !pending.is_empty() {
            total_synced += flush_batch(store, &mut self.synced_max_steps, &mut pending).await?;
        }
        Ok(total_synced)
    }
}

async fn flush_batch(
    store: &Store,
    synced_max_steps: &mut HashMap<String, i64>,
    pending: &mut Vec<ImportedLlmCall>,
) -> Result<usize> {
    let count = store.upsert_imported_llm_calls(pending).await?;
    for call in pending.drain(..) {
        let entry = synced_max_steps
            .entry(call.conversation_id)
            .or_insert(i64::MIN);
        if call.provider_call_index > *entry {
            *entry = call.provider_call_index;
        }
    }
    Ok(count)
}

#[allow(clippy::too_many_arguments)]
fn build_imported_call(
    conv_id: &str,
    step_index: i64,
    model_id: &str,
    status: &'static str,
    created_at_ms: i64,
    parsed: &TranscriptLine,
    message_count: i64,
    messages: Vec<Value>,
    transcript_path: &str,
) -> ImportedLlmCall {
    // Antigravity's `input_tokens` reports non-cached prompt tokens separately from
    // `cache_read_tokens`; combine them into total context input so overview SQL and
    // desktop token charts compute fresh input and cache hit rate accurately.
    let fresh_input = parsed.input_tokens;
    let cache_read = parsed.cache_read_tokens;
    let output = parsed.output_tokens;
    let total_input = match (fresh_input, cache_read) {
        (Some(i), Some(c)) => Some(i.saturating_add(c)),
        (Some(i), None) => Some(i),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    };
    let total_tokens = match (total_input, output) {
        (Some(i), Some(o)) => Some(i.saturating_add(o)),
        (Some(i), None) => Some(i),
        (None, Some(o)) => Some(o),
        (None, None) => None,
    };
    let usage = Usage {
        input_tokens: total_input,
        context_input_tokens: total_input,
        output_tokens: output,
        total_tokens,
        cache_read_tokens: cache_read,
        cache_write_tokens: None,
        reasoning_tokens: None,
    };
    let finish_reason = if !parsed.tool_calls.is_empty() {
        Some("tool_calls".into())
    } else if status == "completed" {
        Some("stop".into())
    } else {
        None
    };
    let request_headers = json!({
        "x-source": "antigravity-local-transcript",
        "x-transcript-path": transcript_path,
    });
    let request_body = json!({
        "model": model_id,
        "conversation_id": conv_id,
        "step_index": step_index,
        "messages": messages,
    });
    let mut response_obj = json!({
        "model": model_id,
        "status": status,
        "usage": {
            "fresh_input_tokens": fresh_input,
            "cache_read_tokens": cache_read,
            "total_input_tokens": total_input,
            "output_tokens": output,
            "total_tokens": total_tokens,
        },
    });
    if let Some(thinking) = parsed.thinking.as_deref().filter(|s| !s.trim().is_empty()) {
        response_obj["thinking"] = json!(truncate_chars(thinking, MAX_RESPONSE_CHARS));
    }
    if let Some(content) = parsed.content.as_deref().filter(|s| !s.trim().is_empty()) {
        response_obj["content"] = json!(truncate_chars(content, MAX_RESPONSE_CHARS));
    }
    if !parsed.tool_calls.is_empty() {
        response_obj["tool_calls"] = Value::Array(parsed.tool_calls.clone());
    }
    let response_payload = serde_json::to_vec_pretty(&response_obj).unwrap_or_default();

    ImportedLlmCall {
        call_id: format!("{CALL_ID_PREFIX}{conv_id}:{step_index}"),
        run_id: format!("{CALL_ID_PREFIX}{conv_id}"),
        conversation_id: conv_id.to_owned(),
        provider_call_index: step_index,
        model_hash: Some(format!("antigravity:official:{model_id}")),
        provider_type: PROVIDER_TYPE.into(),
        provider_url: PROVIDER_URL.into(),
        request_type: REQUEST_TYPE.into(),
        request_url: REQUEST_URL.into(),
        model_id: model_id.to_owned(),
        display_name: model_id.to_owned(),
        reasoning_effort: extract_effort(model_id),
        status: status.into(),
        finish_reason,
        created_at_ms,
        usage,
        message_count,
        tool_count: parsed.tool_calls.len() as i64,
        request_headers,
        request_body,
        response_payload,
    }
}

fn map_status(raw: Option<&str>) -> Option<&'static str> {
    match raw?.trim().to_ascii_uppercase().as_str() {
        "DONE" | "COMPLETED" | "OK" => Some("completed"),
        "ERROR" | "FAILED" => Some("error"),
        "CANCELLED" | "CANCELED" => Some("cancelled"),
        "RUNNING" | "PENDING" | "IN_PROGRESS" => None,
        _ => Some("completed"),
    }
}

fn extract_effort(model_id: &str) -> Option<String> {
    let lower = model_id.to_ascii_lowercase();
    for level in ["xhigh", "high", "medium", "low", "minimal"] {
        if lower.ends_with(&format!("-{level}")) {
            return Some(level.into());
        }
    }
    None
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in text.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Runs the background incremental scanner until `shutdown` is cancelled.
pub fn spawn(store: Store, shutdown: CancellationToken) {
    let Some(brain_dir) = AntigravitySync::default_brain_dir() else {
        return;
    };
    tokio::spawn(async move {
        let mut sync = AntigravitySync::new(brain_dir);
        if let Err(error) = sync.sync_once(&store).await {
            tracing::warn!(%error, "initial Antigravity transcript sync failed");
        }
        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await;
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                _ = ticker.tick() => {
                    if let Err(error) = sync.sync_once(&store).await {
                        tracing::debug!(%error, "Antigravity transcript sync tick failed");
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use std::{io::Write, path::Path};

    use super::*;

    fn write_transcript(brain: &Path, conv_id: &str, content: &str) -> PathBuf {
        let dir = brain.join(conv_id).join(".system_generated").join("logs");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("transcript.jsonl");
        fs::write(&path, content).unwrap();
        path
    }

    #[tokio::test]
    async fn incremental_sync_imports_completed_steps_handles_partial_writes_and_deduplicates_across_restarts(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let brain = tmp.path().join("brain");
        let store = Store::connect(&format!(
            "sqlite://{}",
            tmp.path().join("state.db").display()
        ))
        .await
        .unwrap();

        let now_rfc3339 = chrono::Utc::now().to_rfc3339();
        let initial = format!(
            concat!(
                "{{\"step_index\":0,\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"created_at\":\"{t}\",\"content\":\"fix bug\"}}\n",
                "{{\"step_index\":1,\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"{t}\",\"model\":\"gemini-4-neon-xhigh\",\"input_tokens\":1000,\"cache_read_tokens\":0,\"output_tokens\":200,\"thinking\":\"plan\",\"tool_calls\":[{{\"name\":\"read_file\",\"args\":{{}}}}]}}\n",
                "{{\"step_index\":2,\"type\":\"GENERIC\",\"status\":\"DONE\",\"created_at\":\"{t}\",\"content\":\"file contents\"}}\n",
                "{{\"step_index\":3,\"type\":\"PLANNER_RESPONSE\",\"status\":\"RUNNING\",\"created_at\":\"{t}\",\"model\":\"gemini-4-neon-xhigh\"}}\n",
                "{{\"step_index\":4,\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"{t}\""
            ),
            t = now_rfc3339
        );
        let transcript_path = write_transcript(&brain, "conv-abc", &initial);

        let mut sync = AntigravitySync::new(brain.clone());
        // First scan imports step 1, skips RUNNING step 3 and unfinished partial line step 4.
        let imported = sync.sync_once(&store).await.unwrap();
        assert_eq!(imported, 1);

        let calls = store.llm_calls(10).await.unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].call_id, "antigravity:conv-abc:1");
        assert_eq!(calls[0].model_id, "gemini-4-neon-xhigh");
        assert_eq!(calls[0].reasoning_effort.as_deref(), Some("xhigh"));
        assert_eq!(calls[0].input_tokens, Some(1000));
        assert_eq!(calls[0].cache_read_tokens, Some(0));
        assert_eq!(calls[0].output_tokens, Some(200));
        assert_eq!(calls[0].finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(calls[0].message_count, 1);
        assert_eq!(calls[0].tool_count, 1);

        // Complete the partial line (step 4) and append newline.
        {
            let mut f = fs::OpenOptions::new()
                .append(true)
                .open(&transcript_path)
                .unwrap();
            writeln!(
                f,
                ",\"model\":\"gemini-4-neon-xhigh\",\"input_tokens\":500,\"cache_read_tokens\":1000,\"output_tokens\":300,\"content\":\"done!\"}}"
            )
            .unwrap();
        }

        let imported2 = sync.sync_once(&store).await.unwrap();
        assert_eq!(imported2, 1);
        let calls = store.llm_calls(10).await.unwrap();
        assert_eq!(calls.len(), 2);

        let step4 = store
            .llm_call("antigravity:conv-abc:4")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(step4.input_tokens, Some(1500));
        assert_eq!(step4.cache_read_tokens, Some(1000));
        assert_eq!(step4.output_tokens, Some(300));
        assert_eq!(step4.total_tokens, Some(1800));
        assert_eq!(step4.finish_reason.as_deref(), Some("stop"));

        let req = store
            .llm_call_request("antigravity:conv-abc:4")
            .await
            .unwrap()
            .unwrap();
        let msgs = req.body["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[2]["role"], "tool");

        let chunks = store
            .llm_call_chunks("antigravity:conv-abc:4")
            .await
            .unwrap();
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].data.contains("done!"));

        // Overview totals compute exact non-cached input (1000 + 500) and cache read (1000).
        let overview = store.overview(None, None, None, None).await.unwrap();
        assert_eq!(overview.metrics.llm_calls, 2);
        assert_eq!(overview.metrics.input_tokens, 1500);
        assert_eq!(overview.metrics.cache_read_tokens, 1000);
        assert_eq!(overview.metrics.prompt_tokens, 2500);
        assert_eq!(overview.metrics.output_tokens, 500);

        // Fresh sync instance (simulating server restart) does not duplicate existing steps.
        let mut restarted = AntigravitySync::new(brain);
        let reimported = restarted.sync_once(&store).await.unwrap();
        assert_eq!(reimported, 0);
        assert_eq!(store.llm_calls(10).await.unwrap().len(), 2);
    }
}
