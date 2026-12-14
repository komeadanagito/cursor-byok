//! Incrementally syncs local Zed and Delta official agent threads from threads.db into llm_calls.
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};

use crate::{
    model::Usage,
    store::{ImportedLlmCall, Store},
    Result,
};

use super::{
    now_ms, parse_rfc3339_ms, truncate_chars, BATCH_SIZE, MAX_CONTEXT_MESSAGES, MAX_MESSAGE_CHARS,
    MAX_RESPONSE_CHARS,
};

pub(crate) const CALL_ID_PREFIX: &str = "zed:";
const PROVIDER_TYPE: &str = "zed-official";
const PROVIDER_URL: &str = "https://cloud.zed.dev";
const REQUEST_TYPE: &str = "zed-transcript";
const REQUEST_URL: &str = "https://cloud.zed.dev/completions";

#[derive(Default, PartialEq, Eq)]
struct DbStamp {
    db_len: u64,
    db_mod: Option<SystemTime>,
    wal_len: u64,
    wal_mod: Option<SystemTime>,
}

#[derive(Default, Deserialize)]
struct ZedModel {
    provider: Option<String>,
    model: Option<String>,
}

#[derive(Default, Deserialize)]
struct ZedUsage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct ZedThread {
    model: Option<ZedModel>,
    thinking_effort: Option<String>,
    #[serde(default)]
    messages: Vec<Value>,
    #[serde(default)]
    request_token_usage: HashMap<String, ZedUsage>,
}

pub struct ZedSync {
    db_paths: Vec<PathBuf>,
    stamps: HashMap<PathBuf, DbStamp>,
    /// Tracks each thread's last seen `updated_at` string so unchanged threads are skipped.
    thread_updated: HashMap<String, String>,
}

impl ZedSync {
    pub fn new(db_paths: Vec<PathBuf>) -> Self {
        Self {
            db_paths,
            stamps: HashMap::new(),
            thread_updated: HashMap::new(),
        }
    }

    pub fn default_db_paths() -> Vec<PathBuf> {
        let mut paths = Vec::new();
        let Some(home) = dirs::home_dir() else {
            return paths;
        };
        #[cfg(windows)]
        {
            let local = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("AppData/Local"));
            paths.push(local.join("Zed").join("threads").join("threads.db"));
            paths.push(local.join("Delta").join("threads").join("threads.db"));
        }
        #[cfg(target_os = "macos")]
        {
            let support = home.join("Library/Application Support");
            paths.push(support.join("Zed").join("threads").join("threads.db"));
            paths.push(support.join("Delta").join("threads").join("threads.db"));
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let data = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".local/share"));
            paths.push(data.join("zed").join("threads").join("threads.db"));
            paths.push(data.join("delta").join("threads").join("threads.db"));
        }
        paths
    }

    pub async fn sync_once(&mut self, store: &Store) -> Result<usize> {
        let cutoff_ms = store
            .retention_settings()
            .await
            .ok()
            .and_then(|settings| settings.cutoff_ms(now_ms()));

        let mut total_synced = 0usize;
        let db_paths = self.db_paths.clone();
        for db_path in db_paths {
            if !db_path.is_file() {
                continue;
            }
            let stamp = read_db_stamp(&db_path);
            if self.stamps.get(&db_path) == Some(&stamp) {
                continue;
            }
            match self.sync_db(&db_path, store, cutoff_ms).await {
                Ok(n) => {
                    total_synced += n;
                    self.stamps.insert(db_path, stamp);
                }
                Err(error) => {
                    tracing::debug!(%error, path = %db_path.display(), "Zed threads.db read skipped");
                }
            }
        }
        Ok(total_synced)
    }

    async fn sync_db(
        &mut self,
        db_path: &Path,
        store: &Store,
        cutoff_ms: Option<i64>,
    ) -> Result<usize> {
        let opts = SqliteConnectOptions::new()
            .filename(db_path)
            .read_only(true)
            .busy_timeout(std::time::Duration::from_secs(2));
        let mut conn = SqliteConnection::connect_with(&opts).await?;
        let rows = sqlx::query(
            "SELECT id, updated_at, data_type, data FROM threads ORDER BY updated_at ASC",
        )
        .fetch_all(&mut conn)
        .await?;
        let _ = conn.close().await;

        let db_label = db_path.to_string_lossy().into_owned();
        let mut pending = Vec::new();
        let mut total_synced = 0usize;

        for row in rows {
            let thread_id: String = row.try_get("id")?;
            let updated_at: String = row.try_get("updated_at")?;
            if self.thread_updated.get(&thread_id) == Some(&updated_at) {
                continue;
            }
            let updated_ms = parse_rfc3339_ms(Some(&updated_at)).unwrap_or_else(now_ms);
            if cutoff_ms.is_some_and(|cut| updated_ms < cut) {
                self.thread_updated.insert(thread_id, updated_at);
                continue;
            }

            let data_type: String = row.try_get("data_type")?;
            let raw_data: Vec<u8> = row.try_get("data")?;
            let Ok(json_bytes) = decode_thread_data(&data_type, &raw_data) else {
                self.thread_updated.insert(thread_id, updated_at);
                continue;
            };
            let Ok(thread) = serde_json::from_slice::<ZedThread>(&json_bytes) else {
                self.thread_updated.insert(thread_id, updated_at);
                continue;
            };

            let provider = thread
                .model
                .as_ref()
                .and_then(|m| m.provider.as_deref())
                .unwrap_or("");
            // Skip threads routed through QueryOne BYOK gateway (already logged natively).
            if provider.eq_ignore_ascii_case(crate::local_app::zed::ZED_PROVIDER_KEY) {
                self.thread_updated.insert(thread_id, updated_at);
                continue;
            }
            let model_id = thread
                .model
                .as_ref()
                .and_then(|m| m.model.as_deref())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("zed-agent");

            let calls = extract_thread_calls(
                &thread_id,
                provider,
                model_id,
                thread.thinking_effort.as_deref(),
                updated_ms,
                &thread,
                &db_label,
            );
            for call in calls {
                pending.push(call);
                if pending.len() >= BATCH_SIZE {
                    total_synced += store.upsert_imported_llm_calls(&pending).await?;
                    pending.clear();
                }
            }
            self.thread_updated.insert(thread_id, updated_at);
        }

        if !pending.is_empty() {
            total_synced += store.upsert_imported_llm_calls(&pending).await?;
        }
        Ok(total_synced)
    }
}

fn read_db_stamp(db_path: &Path) -> DbStamp {
    let db_meta = fs::metadata(db_path).ok();
    let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
    let wal_meta = fs::metadata(&wal_path).ok();
    DbStamp {
        db_len: db_meta.as_ref().map_or(0, fs::Metadata::len),
        db_mod: db_meta.and_then(|m| m.modified().ok()),
        wal_len: wal_meta.as_ref().map_or(0, fs::Metadata::len),
        wal_mod: wal_meta.and_then(|m| m.modified().ok()),
    }
}

fn decode_thread_data(data_type: &str, data: &[u8]) -> std::io::Result<Vec<u8>> {
    match data_type {
        "zstd" => zstd::stream::decode_all(data),
        _ => Ok(data.to_vec()),
    }
}

fn extract_thread_calls(
    thread_id: &str,
    provider: &str,
    model_id: &str,
    effort: Option<&str>,
    updated_ms: i64,
    thread: &ZedThread,
    db_label: &str,
) -> Vec<ImportedLlmCall> {
    let mut out = Vec::new();
    let mut recent: VecDeque<Value> = VecDeque::new();
    let mut msg_count: i64 = 0;

    // Partition messages into turns starting at each `User` message.
    let mut i = 0;
    let mut turn_idx: i64 = 0;
    while i < thread.messages.len() {
        let Some(user_obj) = thread.messages[i].get("User") else {
            i += 1;
            continue;
        };
        let user_id = user_obj
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let user_text = extract_zed_user_text(user_obj.get("content"));
        msg_count += 1;
        if recent.len() >= MAX_CONTEXT_MESSAGES {
            recent.pop_front();
        }
        recent.push_back(json!({
            "role": "user",
            "content": truncate_chars(&user_text, MAX_MESSAGE_CHARS),
        }));
        let request_snapshot: Vec<Value> = recent.iter().cloned().collect();
        let request_msg_count = msg_count;

        i += 1;
        let mut thinking_parts = Vec::new();
        let mut text_parts = Vec::new();
        let mut tool_calls = Vec::new();
        while i < thread.messages.len() && thread.messages[i].get("User").is_none() {
            if let Some(agent_obj) = thread.messages[i].get("Agent") {
                extract_zed_agent_parts(
                    agent_obj.get("content"),
                    &mut thinking_parts,
                    &mut text_parts,
                    &mut tool_calls,
                );
            }
            i += 1;
        }

        if !text_parts.is_empty() {
            msg_count += 1;
            if recent.len() >= MAX_CONTEXT_MESSAGES {
                recent.pop_front();
            }
            recent.push_back(json!({
                "role": "assistant",
                "content": truncate_chars(&text_parts.join("\n"), MAX_MESSAGE_CHARS),
            }));
        }

        let Some(zed_usage) = thread.request_token_usage.get(&user_id) else {
            continue;
        };
        turn_idx += 1;

        // Zed normalizes `input_tokens` to fresh non-cached input across providers.
        let fresh = zed_usage.input_tokens.unwrap_or(0);
        let cache_read = zed_usage.cache_read_input_tokens.unwrap_or(0);
        let cache_write = zed_usage.cache_creation_input_tokens.unwrap_or(0);
        let total_input = fresh.saturating_add(cache_read).saturating_add(cache_write);
        let output = zed_usage.output_tokens.unwrap_or(0);
        let total_tokens = total_input.saturating_add(output);

        let usage = Usage {
            input_tokens: Some(total_input),
            context_input_tokens: Some(total_input),
            output_tokens: Some(output),
            total_tokens: Some(total_tokens),
            cache_read_tokens: Some(cache_read),
            cache_write_tokens: (cache_write > 0).then_some(cache_write),
            reasoning_tokens: None,
        };
        let finish_reason = if !tool_calls.is_empty() {
            Some("tool_calls".into())
        } else {
            Some("stop".into())
        };
        let request_headers = json!({
            "x-source": "zed-local-threads-db",
            "x-zed-provider": provider,
            "x-threads-db": db_label,
        });
        let request_body = json!({
            "model": model_id,
            "provider": provider,
            "thread_id": thread_id,
            "turn_id": user_id,
            "messages": request_snapshot,
        });
        let mut response_obj = json!({
            "model": model_id,
            "provider": provider,
            "usage": {
                "fresh_input_tokens": fresh,
                "cache_read_input_tokens": cache_read,
                "cache_creation_input_tokens": cache_write,
                "output_tokens": output,
            },
        });
        if !thinking_parts.is_empty() {
            response_obj["thinking"] = json!(truncate_chars(
                &thinking_parts.join("\n"),
                MAX_RESPONSE_CHARS
            ));
        }
        if !text_parts.is_empty() {
            response_obj["content"] =
                json!(truncate_chars(&text_parts.join("\n"), MAX_RESPONSE_CHARS));
        }
        if !tool_calls.is_empty() {
            response_obj["tool_calls"] = Value::Array(tool_calls.clone());
        }
        let response_payload = serde_json::to_vec_pretty(&response_obj).unwrap_or_default();

        out.push(ImportedLlmCall {
            call_id: format!("{CALL_ID_PREFIX}{thread_id}:{user_id}"),
            run_id: format!("{CALL_ID_PREFIX}{thread_id}"),
            conversation_id: thread_id.to_owned(),
            provider_call_index: turn_idx,
            model_hash: Some(format!("zed:official:{model_id}")),
            provider_type: PROVIDER_TYPE.into(),
            provider_url: PROVIDER_URL.into(),
            request_type: REQUEST_TYPE.into(),
            request_url: REQUEST_URL.into(),
            model_id: model_id.to_owned(),
            display_name: model_id.to_owned(),
            reasoning_effort: effort.map(ToOwned::to_owned),
            status: "completed".into(),
            finish_reason,
            // Order turns stably within a thread when Zed stores only thread-level `updated_at`.
            created_at_ms: updated_ms.saturating_add(turn_idx),
            ttfb_ms: None,
            ttft_ms: None,
            duration_ms: None,
            http_status: None,
            error_message: None,
            usage,
            message_count: request_msg_count,
            tool_count: tool_calls.len() as i64,
            request_headers,
            request_body,
            response_payload,
        });
    }
    out
}

fn extract_zed_user_text(content: Option<&Value>) -> String {
    let Some(arr) = content.and_then(Value::as_array) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in arr {
        if let Some(t) = item.get("Text").and_then(Value::as_str) {
            parts.push(t.to_owned());
        } else if item.get("Image").is_some() {
            parts.push("[image]".into());
        }
    }
    parts.join("\n")
}

fn extract_zed_agent_parts(
    content: Option<&Value>,
    thinking: &mut Vec<String>,
    texts: &mut Vec<String>,
    tool_calls: &mut Vec<Value>,
) {
    let Some(arr) = content.and_then(Value::as_array) else {
        return;
    };
    for item in arr {
        if let Some(t) = item.get("Text").and_then(Value::as_str) {
            if !t.is_empty() {
                texts.push(t.to_owned());
            }
        } else if let Some(th) = item.pointer("/Thinking/text").and_then(Value::as_str) {
            if !th.is_empty() {
                thinking.push(th.to_owned());
            }
        } else if let Some(tool) = item.get("ToolUse") {
            tool_calls.push(json!({
                "id": tool.get("id").cloned().unwrap_or(Value::Null),
                "name": tool.get("name").cloned().unwrap_or(Value::Null),
                "input": tool.get("input").cloned().unwrap_or(Value::Null),
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn zed_sync_decompresses_zstd_threads_skips_queryone_and_computes_exact_cache_tokens() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            tmp.path().join("state.db").display()
        ))
        .await
        .unwrap();

        let zed_db = tmp.path().join("threads.db");
        let opts = SqliteConnectOptions::new()
            .filename(&zed_db)
            .create_if_missing(true);
        let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
        sqlx::query(
            "CREATE TABLE threads (
                id TEXT PRIMARY KEY,
                summary TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                data_type TEXT NOT NULL,
                data BLOB NOT NULL
            )",
        )
        .execute(&mut conn)
        .await
        .unwrap();

        let ts = chrono::Utc::now().to_rfc3339();
        let official_payload = json!({
            "model": { "provider": "zed.dev", "model": "claude-sonnet-5-5" },
            "thinking_effort": "high",
            "request_token_usage": {
                "u1": {
                    "input_tokens": 4,
                    "output_tokens": 48,
                    "cache_creation_input_tokens": 7504,
                    "cache_read_input_tokens": 11510
                }
            },
            "messages": [
                { "User": { "id": "u1", "content": [{ "Text": "hello zed" }] } },
                { "Agent": { "content": [{ "Thinking": { "text": "plan" } }, { "Text": "hi from zed" }] } }
            ]
        });
        let compressed =
            zstd::stream::encode_all(serde_json::to_vec(&official_payload).unwrap().as_slice(), 1)
                .unwrap();

        let gateway_payload = json!({
            "model": { "provider": "QueryOne", "model": "custom" },
            "request_token_usage": { "u2": { "input_tokens": 10, "output_tokens": 5 } },
            "messages": [{ "User": { "id": "u2", "content": [{ "Text": "via byok" }] } }]
        });
        let gateway_bytes = serde_json::to_vec(&gateway_payload).unwrap();

        sqlx::query(
            "INSERT INTO threads(id, summary, updated_at, data_type, data) VALUES (?, ?, ?, ?, ?)",
        )
        .bind("t-official")
        .bind("test")
        .bind(&ts)
        .bind("zstd")
        .bind(&compressed)
        .execute(&mut conn)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO threads(id, summary, updated_at, data_type, data) VALUES (?, ?, ?, ?, ?)",
        )
        .bind("t-gateway")
        .bind("gw")
        .bind(&ts)
        .bind("json")
        .bind(&gateway_bytes)
        .execute(&mut conn)
        .await
        .unwrap();
        let _ = conn.close().await;

        let mut sync = ZedSync::new(vec![zed_db]);
        assert_eq!(sync.sync_once(&store).await.unwrap(), 1);
        // Second tick with unchanged DB does zero work.
        assert_eq!(sync.sync_once(&store).await.unwrap(), 0);

        let calls = store.llm_calls(10).await.unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].call_id, "zed:t-official:u1");
        assert_eq!(calls[0].provider_type, "zed-official");
        assert_eq!(calls[0].input_tokens, Some(19018));
        assert_eq!(calls[0].cache_read_tokens, Some(11510));
        assert_eq!(calls[0].cache_write_tokens, Some(7504));
        assert_eq!(calls[0].output_tokens, Some(48));

        let overview = store.overview(None, None, None, None).await.unwrap();
        assert_eq!(overview.metrics.input_tokens, 4);
        assert_eq!(overview.metrics.cache_read_tokens, 11510);
        assert_eq!(overview.metrics.cache_write_tokens, 7504);
        assert_eq!(overview.metrics.output_tokens, 48);
    }
}
