//! Persists provider call payloads, timing, and usage.
use std::collections::{HashMap, HashSet};

use sqlx::Row;

use crate::{
    model::{LlmCallRequest, LlmCallResponseChunk, LlmCallSummary, NewLlmCall, Usage},
    Result,
};

use super::{now_ms, Store};

/// Call id prefix of a model connectivity test. A test is not conversation
/// traffic: its one uncached prompt would skew the overview's cache hit rate
/// and token totals, so the overview leaves these calls out.
pub(crate) const MODEL_TEST_CALL_PREFIX: &str = "model-test-";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ContextUsageAnchor {
    pub(crate) context_input_tokens: u64,
    pub(crate) message_count: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct BufferedLlmChunk {
    pub(crate) seq: i64,
    pub(crate) elapsed_ms: i64,
    pub(crate) data: Option<Vec<u8>>,
    pub(crate) byte_count: usize,
}

impl BufferedLlmChunk {
    pub(crate) fn new(seq: i64, elapsed_ms: i64, data: &[u8]) -> Self {
        Self {
            seq,
            elapsed_ms,
            data: Some(data.to_vec()),
            byte_count: data.len(),
        }
    }

    pub(crate) fn metrics(seq: i64, elapsed_ms: i64, byte_count: usize) -> Self {
        Self {
            seq,
            elapsed_ms,
            data: None,
            byte_count,
        }
    }
}

/// Complete call record imported from an external agent's local transcript or upstream pass-through.
#[derive(Clone, Debug)]
pub(crate) struct ImportedLlmCall {
    pub(crate) call_id: String,
    pub(crate) run_id: String,
    pub(crate) conversation_id: String,
    pub(crate) provider_call_index: i64,
    pub(crate) model_hash: Option<String>,
    pub(crate) provider_type: String,
    pub(crate) provider_url: String,
    pub(crate) request_type: String,
    pub(crate) request_url: String,
    pub(crate) model_id: String,
    pub(crate) display_name: String,
    pub(crate) reasoning_effort: Option<String>,
    pub(crate) status: String,
    pub(crate) finish_reason: Option<String>,
    pub(crate) created_at_ms: i64,
    pub(crate) ttfb_ms: Option<i64>,
    pub(crate) ttft_ms: Option<i64>,
    pub(crate) duration_ms: Option<i64>,
    pub(crate) http_status: Option<i64>,
    pub(crate) error_message: Option<String>,
    pub(crate) usage: Usage,
    pub(crate) message_count: i64,
    pub(crate) tool_count: i64,
    pub(crate) request_headers: serde_json::Value,
    pub(crate) request_body: serde_json::Value,
    pub(crate) response_payload: Vec<u8>,
}

impl Store {
    pub async fn detailed_logging(&self) -> Result<bool> {
        let value: String = sqlx::query_scalar(
            "SELECT value_json FROM service_settings WHERE setting_key = 'llm_detailed_logging'",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(serde_json::from_str(&value)?)
    }

    pub async fn set_detailed_logging(&self, enabled: bool) -> Result<()> {
        let _write = self.writes.lock().await;
        sqlx::query(
            "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES ('llm_detailed_logging', ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms",
        )
        .bind(serde_json::to_string(&enabled)?)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn start_llm_call(&self, call: &NewLlmCall) -> Result<()> {
        let _write = self.writes.lock().await;
        let now = now_ms();
        sqlx::query(
            r#"INSERT INTO llm_calls(
                call_id, run_id, conversation_id, provider_call_index, model_hash,
                provider_type, provider_url, request_type, request_url, model_id, display_name,
                reasoning_effort, fast, status,
                created_at_ms, request_started_at_ms, queue_ms, message_count, tool_count, detailed
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'running', ?, ?, 0, ?, ?, ?)"#,
        )
        .bind(&call.call_id)
        .bind(&call.run_id)
        .bind(&call.conversation_id)
        .bind(call.provider_call_index)
        .bind(&call.model_hash)
        .bind(call.provider_type.as_str())
        .bind(&call.provider_url)
        .bind(call.request_type.as_str())
        .bind(&call.request_url)
        .bind(&call.model_id)
        .bind(&call.display_name)
        .bind(&call.reasoning_effort)
        .bind(call.fast)
        .bind(now)
        .bind(now)
        .bind(call.message_count as i64)
        .bind(call.tool_count as i64)
        .bind(call.detailed)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn record_llm_request(
        &self,
        call_id: &str,
        headers: &serde_json::Value,
        body: &serde_json::Value,
        detailed: bool,
    ) -> Result<()> {
        let body_json = serde_json::to_string(body)?;
        let headers_json = detailed
            .then(|| serde_json::to_string(headers))
            .transpose()?;
        let mut session = self.write_session().await?;
        let mut transaction = session.begin().await?;
        if detailed {
            sqlx::query("INSERT INTO llm_call_requests(call_id, headers_json, body_json, byte_count) SELECT ?, ?, ?, ? WHERE EXISTS (SELECT 1 FROM llm_calls WHERE call_id = ?)")
                .bind(call_id)
                .bind(headers_json)
                .bind(&body_json)
                .bind(body_json.len() as i64)
                .bind(call_id)
                .execute(&mut *transaction)
                .await?;
        }
        sqlx::query("UPDATE llm_calls SET request_bytes = ? WHERE call_id = ?")
            .bind(body_json.len() as i64)
            .bind(call_id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        session.committed();
        Ok(())
    }

    pub async fn record_llm_response_headers(
        &self,
        call_id: &str,
        elapsed_ms: i64,
        http_status: u16,
    ) -> Result<()> {
        let _write = self.writes.lock().await;
        sqlx::query("UPDATE llm_calls SET response_headers_at_ms = ?, ttfb_ms = ?, http_status = ? WHERE call_id = ?")
            .bind(now_ms())
            .bind(elapsed_ms)
            .bind(http_status as i64)
            .bind(call_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn record_llm_chunk(
        &self,
        call_id: &str,
        seq: i64,
        elapsed_ms: i64,
        data: &[u8],
        detailed: bool,
    ) -> Result<()> {
        let chunk = if detailed {
            BufferedLlmChunk::new(seq, elapsed_ms, data)
        } else {
            BufferedLlmChunk::metrics(seq, elapsed_ms, data.len())
        };
        self.record_llm_chunks(call_id, &[chunk], detailed).await
    }

    pub(crate) async fn record_llm_chunks(
        &self,
        call_id: &str,
        chunks: &[BufferedLlmChunk],
        detailed: bool,
    ) -> Result<()> {
        if chunks.is_empty() {
            return Ok(());
        }
        let byte_count = chunks
            .iter()
            .map(|chunk| chunk.byte_count as i64)
            .sum::<i64>();
        let event_count = chunks.len() as i64;
        let mut session = self.write_session().await?;
        let mut transaction = session.begin().await?;
        if detailed {
            for chunk in chunks {
                let data = chunk.data.as_deref().ok_or_else(|| {
                    crate::Error::Store("detailed LLM chunk is missing payload data".into())
                })?;
                sqlx::query("INSERT INTO llm_call_response_chunks(call_id, seq, received_offset_ms, data, byte_count) SELECT ?, ?, ?, ?, ? WHERE EXISTS (SELECT 1 FROM llm_calls WHERE call_id = ?)")
                    .bind(call_id)
                    .bind(chunk.seq)
                    .bind(chunk.elapsed_ms)
                    .bind(data)
                    .bind(chunk.byte_count as i64)
                    .bind(call_id)
                    .execute(&mut *transaction)
                    .await?;
            }
        }
        sqlx::query("UPDATE llm_calls SET first_event_at_ms = COALESCE(first_event_at_ms, ?), response_bytes = response_bytes + ?, stream_event_count = stream_event_count + ? WHERE call_id = ?")
            .bind(now_ms())
            .bind(byte_count)
            .bind(event_count)
            .bind(call_id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        session.committed();
        Ok(())
    }

    pub async fn record_llm_first_valid_response(
        &self,
        call_id: &str,
        elapsed_ms: i64,
    ) -> Result<()> {
        let _write = self.writes.lock().await;
        sqlx::query("UPDATE llm_calls SET first_valid_response_at_ms = COALESCE(first_valid_response_at_ms, ?), ttfr_ms = COALESCE(ttfr_ms, ?) WHERE call_id = ?")
            .bind(now_ms())
            .bind(elapsed_ms)
            .bind(call_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn record_llm_first_text(&self, call_id: &str, elapsed_ms: i64) -> Result<()> {
        let _write = self.writes.lock().await;
        sqlx::query("UPDATE llm_calls SET first_text_at_ms = COALESCE(first_text_at_ms, ?), ttft_ms = COALESCE(ttft_ms, ?) WHERE call_id = ?")
            .bind(now_ms())
            .bind(elapsed_ms)
            .bind(call_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn record_llm_usage(&self, call_id: &str, usage: Usage) -> Result<()> {
        let usage_json = serde_json::to_string(&usage)?;
        let _write = self.writes.lock().await;
        sqlx::query("UPDATE llm_calls SET input_tokens = ?, output_tokens = ?, total_tokens = ?, cache_read_tokens = ?, cache_write_tokens = ?, reasoning_tokens = ?, usage_json = ? WHERE call_id = ?")
            .bind(as_i64(usage.input_tokens))
            .bind(as_i64(usage.output_tokens))
            .bind(as_i64(usage.total_tokens))
            .bind(as_i64(usage.cache_read_tokens))
            .bind(as_i64(usage.cache_write_tokens))
            .bind(as_i64(usage.reasoning_tokens))
            .bind(usage_json)
            .bind(call_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn finish_llm_call(
        &self,
        call_id: &str,
        status: &str,
        finish_reason: Option<&str>,
        elapsed_ms: i64,
        error_kind: Option<&str>,
        error_message: Option<&str>,
    ) -> Result<()> {
        let _write = self.writes.lock().await;
        sqlx::query("UPDATE llm_calls SET status = ?, finish_reason = ?, finished_at_ms = ?, duration_ms = ?, error_kind = ?, error_message = ? WHERE call_id = ? AND status = 'running'")
            .bind(status)
            .bind(finish_reason)
            .bind(now_ms())
            .bind(elapsed_ms)
            .bind(error_kind)
            .bind(error_message)
            .bind(call_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Only the model about to read the history: another model's tokenizer, or
    /// a bridge that trims what it forwards, counts the same messages differently.
    pub(crate) async fn latest_context_usage(
        &self,
        conversation_id: &str,
        model_hash: &str,
    ) -> Result<Option<ContextUsageAnchor>> {
        let row = sqlx::query(
            "SELECT usage_json, message_count FROM llm_calls
             WHERE conversation_id = ? AND model_hash = ?
               AND call_id NOT LIKE '%:vision'
               AND json_extract(usage_json, '$.context_input_tokens') > 0
             ORDER BY created_at_ms DESC, rowid DESC
             LIMIT 1",
        )
        .bind(conversation_id)
        .bind(model_hash)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let usage: Usage = serde_json::from_str(row.try_get("usage_json")?)?;
        let Some(context_input_tokens) = usage.context_input_tokens else {
            return Ok(None);
        };
        let message_count = row.try_get::<i64, _>("message_count")?;
        let Ok(message_count) = usize::try_from(message_count) else {
            return Ok(None);
        };
        Ok(Some(ContextUsageAnchor {
            context_input_tokens,
            message_count,
        }))
    }

    pub(crate) async fn llm_call_page(
        &self,
        (limit, offset): (i64, i64),
        time: std::ops::RangeInclusive<i64>,
        status: &str,
        model: Option<&str>,
        error_kind: Option<&str>,
        search: Option<&str>,
    ) -> Result<Vec<LlmCallSummary>> {
        let rows = sqlx::query(&format!(
            "WITH candidates AS (
                SELECT call_id, 0 AS official, created_at_ms, status, model_hash, model_id,
                    display_name, run_id, conversation_id, http_status, first_event_at_ms, error_kind, error_message
                FROM llm_calls WHERE created_at_ms BETWEEN ?1 AND ?2
                UNION ALL
                SELECT 'cursor:' || request_id, 1, received_at_ms, status, NULL, COALESCE(model_id, 'Cursor'),
                    COALESCE(model_id, 'Cursor'), request_id, COALESCE(conversation_id, request_id), http_status,
                    first_response_at_ms, 'cursor_official', error_message
                FROM cursor_run_traces
                WHERE route = 'cursor_official'
                  AND received_at_ms BETWEEN ?1 AND ?2
                  AND NOT EXISTS (
                      SELECT 1 FROM llm_calls lc
                      WHERE lc.call_id = 'cursor_official:' || cursor_run_traces.request_id
                  )
            ), diagnosed AS (
                SELECT call_id, official, created_at_ms, status, model_hash, model_id,
                    display_name, run_id, conversation_id, http_status, first_event_at_ms,
                    error_kind, error_message, {CALL_DIAGNOSIS} AS diagnosis
                FROM candidates
            ), page AS MATERIALIZED (
                SELECT call_id, official, diagnosis FROM diagnosed
                WHERE (?3 = 'all' OR status = ?3 OR (?3 = 'success' AND status = 'completed')
                       OR (?3 = 'failed' AND status IN ('error', 'interrupted', 'cancelled')))
                  AND (?4 IS NULL OR ?4 IN (model_hash, model_id) OR display_name = ?4 COLLATE NOCASE)
                  AND (?5 IS NULL OR diagnosis = ?5)
                  AND (?6 IS NULL OR instr(lower(call_id || char(10) || run_id || char(10) ||
                    conversation_id || char(10) || model_id || char(10) || display_name || char(10) ||
                    coalesce(error_message, '')), lower(?6)) > 0)
                ORDER BY created_at_ms DESC, call_id DESC, official DESC
                LIMIT ?7 OFFSET ?8
            )
            {CALL_SUMMARY_FIELDS}, p.diagnosis {CALL_SUMMARY_FROM}
            INNER JOIN page p ON p.official = 0 AND p.call_id = l.call_id
            UNION ALL
            {OFFICIAL_CALL_FIELDS}, p.diagnosis FROM page p
            INNER JOIN cursor_run_traces t ON p.official = 1 AND t.request_id = substr(p.call_id, 8)
            ORDER BY created_at_ms DESC, call_id DESC, provider_type DESC"
        ))
        .bind(*time.start())
        .bind(*time.end())
        .bind(status)
        .bind(model)
        .bind(error_kind)
        .bind(search)
        .bind(limit.clamp(1, 500))
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(diagnosed_from_row).collect()
    }

    pub(crate) async fn diagnostic_call(&self, call_id: &str) -> Result<Option<LlmCallSummary>> {
        let (id, source) = if let Some(id) = call_id.strip_prefix("cursor:") {
            (
                id,
                format!(
                    "{OFFICIAL_CALL_FIELDS} FROM cursor_run_traces t
                WHERE t.route = 'cursor_official' AND t.request_id = ?"
                ),
            )
        } else {
            (
                call_id,
                format!("{CALL_SUMMARY_FIELDS} {CALL_SUMMARY_FROM} WHERE l.call_id = ?"),
            )
        };
        sqlx::query(&format!(
            "SELECT call_id, run_id, conversation_id, provider_call_index, model_hash,
                provider_type, provider_url, request_type, request_url, model_id, display_name,
                reasoning_effort, fast, status, finish_reason, created_at_ms,
                request_started_at_ms, response_headers_at_ms, first_event_at_ms, first_text_at_ms,
                first_valid_response_at_ms, finished_at_ms, queue_ms, ttfb_ms, ttft_ms, ttfr_ms,
                duration_ms, input_tokens, output_tokens, total_tokens, cache_read_tokens,
                cache_write_tokens, reasoning_tokens, usage_json, message_count, tool_count,
                launched_tool_count, run_kind, subagent_kind, request_bytes, response_bytes,
                stream_event_count, http_status, error_kind, error_message, detailed,
                {CALL_DIAGNOSIS} AS diagnosis
            FROM ({source}) source"
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .map(diagnosed_from_row)
        .transpose()
    }

    pub async fn llm_calls(&self, limit: i64) -> Result<Vec<LlmCallSummary>> {
        let rows = sqlx::query(&format!(
            "{CALL_SUMMARY_FIELDS} {CALL_SUMMARY_FROM} ORDER BY l.created_at_ms DESC LIMIT ?"
        ))
        .bind(limit.clamp(1, 500))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(summary_from_row).collect()
    }

    pub async fn llm_call(&self, call_id: &str) -> Result<Option<LlmCallSummary>> {
        sqlx::query(&format!(
            "{CALL_SUMMARY_FIELDS} {CALL_SUMMARY_FROM} WHERE l.call_id = ?"
        ))
        .bind(call_id)
        .fetch_optional(&self.pool)
        .await?
        .map(summary_from_row)
        .transpose()
    }

    pub async fn llm_call_request(&self, call_id: &str) -> Result<Option<LlmCallRequest>> {
        let row = sqlx::query(
            "SELECT headers_json, body_json, byte_count FROM llm_call_requests WHERE call_id = ?",
        )
        .bind(call_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(LlmCallRequest {
                headers: serde_json::from_str(row.try_get("headers_json")?)?,
                body: serde_json::from_str(row.try_get("body_json")?)?,
                byte_count: row.try_get("byte_count")?,
            })
        })
        .transpose()
    }

    pub async fn llm_call_chunks(&self, call_id: &str) -> Result<Vec<LlmCallResponseChunk>> {
        let rows = sqlx::query("SELECT seq, received_offset_ms, data, byte_count FROM llm_call_response_chunks WHERE call_id = ? ORDER BY seq")
            .bind(call_id)
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|row| {
                Ok(LlmCallResponseChunk {
                    seq: row.try_get("seq")?,
                    received_offset_ms: row.try_get("received_offset_ms")?,
                    data: String::from_utf8_lossy(&row.try_get::<Vec<u8>, _>("data")?).into_owned(),
                    byte_count: row.try_get("byte_count")?,
                })
            })
            .collect()
    }

    /// Returns the highest imported `provider_call_index` per conversation for a `call_id` prefix.
    pub(crate) async fn imported_max_step_by_conversation(
        &self,
        prefix: &str,
    ) -> Result<HashMap<String, i64>> {
        let rows = sqlx::query(
            "SELECT conversation_id, MAX(provider_call_index) AS max_step
             FROM llm_calls
             WHERE call_id LIKE ? || '%'
             GROUP BY conversation_id",
        )
        .bind(prefix)
        .fetch_all(&self.pool)
        .await?;
        let mut map = HashMap::with_capacity(rows.len());
        for row in rows {
            let conversation_id: String = row.try_get("conversation_id")?;
            let max_step: i64 = row.try_get("max_step")?;
            map.insert(conversation_id, max_step);
        }
        Ok(map)
    }

    /// Returns existing `call_id`s matching a prefix so restart syncs avoid redundant writes.
    pub(crate) async fn imported_call_ids_with_prefix(
        &self,
        prefix: &str,
    ) -> Result<HashSet<String>> {
        let rows = sqlx::query("SELECT call_id FROM llm_calls WHERE call_id LIKE ? || '%'")
            .bind(prefix)
            .fetch_all(&self.pool)
            .await?;
        let mut set = HashSet::with_capacity(rows.len());
        for row in rows {
            set.insert(row.try_get("call_id")?);
        }
        Ok(set)
    }

    /// Atomically upserts imported transcript calls with their request/response payloads.
    pub(crate) async fn upsert_imported_llm_calls(
        &self,
        calls: &[ImportedLlmCall],
    ) -> Result<usize> {
        if calls.is_empty() {
            return Ok(0);
        }
        let mut session = self.write_session().await?;
        let mut tx = session.begin().await?;
        for call in calls {
            let usage_json = serde_json::to_string(&call.usage)?;
            let headers_json = serde_json::to_string(&call.request_headers)?;
            let body_json = serde_json::to_string(&call.request_body)?;
            let request_bytes = body_json.len() as i64;
            let response_bytes = call.response_payload.len() as i64;
            let stream_event_count = i64::from(!call.response_payload.is_empty());
            let finished_at_ms = if call.status == "running" {
                None
            } else {
                Some(
                    call.created_at_ms
                        .saturating_add(call.duration_ms.unwrap_or(0)),
                )
            };
            let response_headers_at_ms =
                call.ttfb_ms.map(|ms| call.created_at_ms.saturating_add(ms));
            let first_text_at_ms = call.ttft_ms.map(|ms| call.created_at_ms.saturating_add(ms));

            sqlx::query(
                r#"INSERT INTO llm_calls(
                    call_id, run_id, conversation_id, provider_call_index, model_hash,
                    provider_type, provider_url, request_type, request_url, model_id, display_name,
                    reasoning_effort, fast, status, finish_reason,
                    created_at_ms, request_started_at_ms, response_headers_at_ms, first_text_at_ms,
                    finished_at_ms, queue_ms, ttfb_ms, ttft_ms, duration_ms,
                    input_tokens, output_tokens, total_tokens,
                    cache_read_tokens, cache_write_tokens, reasoning_tokens, usage_json,
                    message_count, tool_count, request_bytes, response_bytes,
                    stream_event_count, http_status, error_message, detailed
                ) VALUES (
                    ?, ?, ?, ?, ?,
                    ?, ?, ?, ?, ?, ?,
                    ?, 0, ?, ?,
                    ?, ?, ?, ?,
                    ?, 0, ?, ?, ?,
                    ?, ?, ?,
                    ?, ?, ?, ?,
                    ?, ?, ?, ?,
                    ?, ?, ?, 1
                )
                ON CONFLICT(call_id) DO UPDATE SET
                    model_hash = excluded.model_hash,
                    model_id = excluded.model_id,
                    display_name = excluded.display_name,
                    reasoning_effort = excluded.reasoning_effort,
                    status = excluded.status,
                    finish_reason = excluded.finish_reason,
                    response_headers_at_ms = COALESCE(excluded.response_headers_at_ms, llm_calls.response_headers_at_ms),
                    first_text_at_ms = COALESCE(excluded.first_text_at_ms, llm_calls.first_text_at_ms),
                    finished_at_ms = excluded.finished_at_ms,
                    ttfb_ms = COALESCE(excluded.ttfb_ms, llm_calls.ttfb_ms),
                    ttft_ms = COALESCE(excluded.ttft_ms, llm_calls.ttft_ms),
                    duration_ms = COALESCE(excluded.duration_ms, llm_calls.duration_ms),
                    input_tokens = excluded.input_tokens,
                    output_tokens = excluded.output_tokens,
                    total_tokens = excluded.total_tokens,
                    cache_read_tokens = excluded.cache_read_tokens,
                    cache_write_tokens = excluded.cache_write_tokens,
                    reasoning_tokens = excluded.reasoning_tokens,
                    usage_json = excluded.usage_json,
                    message_count = excluded.message_count,
                    tool_count = excluded.tool_count,
                    request_bytes = excluded.request_bytes,
                    response_bytes = excluded.response_bytes,
                    stream_event_count = excluded.stream_event_count,
                    http_status = COALESCE(excluded.http_status, llm_calls.http_status),
                    error_message = excluded.error_message,
                    detailed = 1"#,
            )
            .bind(&call.call_id)
            .bind(&call.run_id)
            .bind(&call.conversation_id)
            .bind(call.provider_call_index)
            .bind(&call.model_hash)
            .bind(&call.provider_type)
            .bind(&call.provider_url)
            .bind(&call.request_type)
            .bind(&call.request_url)
            .bind(&call.model_id)
            .bind(&call.display_name)
            .bind(&call.reasoning_effort)
            .bind(&call.status)
            .bind(&call.finish_reason)
            .bind(call.created_at_ms)
            .bind(call.created_at_ms)
            .bind(response_headers_at_ms)
            .bind(first_text_at_ms)
            .bind(finished_at_ms)
            .bind(call.ttfb_ms)
            .bind(call.ttft_ms)
            .bind(call.duration_ms)
            .bind(as_i64(call.usage.input_tokens))
            .bind(as_i64(call.usage.output_tokens))
            .bind(as_i64(call.usage.total_tokens))
            .bind(as_i64(call.usage.cache_read_tokens))
            .bind(as_i64(call.usage.cache_write_tokens))
            .bind(as_i64(call.usage.reasoning_tokens))
            .bind(&usage_json)
            .bind(call.message_count)
            .bind(call.tool_count)
            .bind(request_bytes)
            .bind(response_bytes)
            .bind(stream_event_count)
            .bind(call.http_status)
            .bind(&call.error_message)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                "INSERT INTO llm_call_requests(call_id, headers_json, body_json, byte_count)
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT(call_id) DO UPDATE SET
                    headers_json = excluded.headers_json,
                    body_json = excluded.body_json,
                    byte_count = excluded.byte_count",
            )
            .bind(&call.call_id)
            .bind(&headers_json)
            .bind(&body_json)
            .bind(request_bytes)
            .execute(&mut *tx)
            .await?;

            if !call.response_payload.is_empty() {
                sqlx::query(
                    "INSERT INTO llm_call_response_chunks(call_id, seq, received_offset_ms, data, byte_count)
                     VALUES (?, 0, 0, ?, ?)
                     ON CONFLICT(call_id, seq) DO UPDATE SET
                        data = excluded.data,
                        byte_count = excluded.byte_count",
                )
                .bind(&call.call_id)
                .bind(&call.response_payload)
                .bind(response_bytes)
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        session.committed();
        Ok(calls.len())
    }
}

const CALL_SUMMARY_FIELDS: &str = "SELECT
    l.call_id, l.run_id, l.conversation_id, l.provider_call_index, l.model_hash,
    l.provider_type, l.provider_url, l.request_type, l.request_url, l.model_id, l.display_name,
    l.reasoning_effort, l.fast, l.status, l.finish_reason, l.created_at_ms, l.request_started_at_ms,
    l.response_headers_at_ms, l.first_event_at_ms, l.first_text_at_ms, l.first_valid_response_at_ms,
    l.finished_at_ms, l.queue_ms, l.ttfb_ms, l.ttft_ms, l.ttfr_ms, l.duration_ms, l.input_tokens,
    l.output_tokens, l.total_tokens, l.cache_read_tokens, l.cache_write_tokens, l.reasoning_tokens,
    l.usage_json, l.message_count, l.tool_count, l.request_bytes, l.response_bytes, l.stream_event_count,
    l.http_status, l.error_kind, l.error_message, l.detailed, r.run_kind, r.subagent_kind,
    CASE WHEN r.run_id IS NOT NULL THEN (
        SELECT COUNT(*) FROM tool_rounds tr JOIN tool_round_calls tc USING (round_id)
        WHERE tr.run_id = l.run_id AND tc.model_call_id = l.call_id
    ) END AS launched_tool_count";
const CALL_SUMMARY_FROM: &str = "FROM llm_calls l LEFT JOIN runs r ON r.run_id = l.run_id";

const OFFICIAL_CALL_FIELDS: &str = "SELECT
    'cursor:' || t.request_id AS call_id, t.request_id AS run_id,
    coalesce(t.conversation_id, t.request_id) AS conversation_id, 0 AS provider_call_index,
    NULL AS model_hash, 'cursor-official' AS provider_type, 'https://api2.cursor.sh' AS provider_url,
    'cursor-run-sse' AS request_type, 'https://api2.cursor.sh/agent.v1.AgentService/RunSSE' AS request_url,
    coalesce(t.model_id, 'Cursor') AS model_id, coalesce(t.model_id, 'Cursor') AS display_name,
    NULL AS reasoning_effort, NULL AS fast, t.status, NULL AS finish_reason,
    t.received_at_ms AS created_at_ms, t.received_at_ms AS request_started_at_ms,
    t.first_response_at_ms AS response_headers_at_ms, t.first_response_at_ms AS first_event_at_ms,
    NULL AS first_text_at_ms, NULL AS first_valid_response_at_ms, t.finished_at_ms, NULL AS queue_ms,
    max(0, t.first_response_at_ms - t.received_at_ms) AS ttfb_ms,
    NULL AS ttft_ms, NULL AS ttfr_ms, max(0, t.finished_at_ms - t.received_at_ms) AS duration_ms,
    NULL AS input_tokens, NULL AS output_tokens, NULL AS total_tokens,
    NULL AS cache_read_tokens, NULL AS cache_write_tokens, NULL AS reasoning_tokens,
    NULL AS usage_json, 0 AS message_count, 0 AS tool_count, t.request_bytes, t.response_bytes,
    t.response_event_count AS stream_event_count, t.http_status, 'cursor_official' AS error_kind,
    t.error_message, 1 AS detailed, NULL AS run_kind, NULL AS subagent_kind, NULL AS launched_tool_count";

// Keep the filter and detail projection in agreement, including historical calls
// written before there were specific categories for provider failures.
const CALL_DIAGNOSIS: &str = "CASE
    WHEN status IN ('cancelled', 'interrupted') THEN status
    WHEN status NOT IN ('error', 'failed') THEN NULL
    WHEN http_status IN (401, 403) THEN 'authentication'
    WHEN http_status = 429 THEN 'rate_limit'
    WHEN http_status = 413 OR lower(error_message) LIKE '%context%exceed%'
        OR lower(error_message) LIKE '%maximum context%'
        OR lower(error_message) LIKE '%prompt%too long%' THEN 'context_overflow'
    WHEN lower(error_message) LIKE '%stream idle%'
        OR lower(error_message) LIKE '%stream ended%'
        OR lower(error_message) LIKE '%stream disconnect%'
        OR (first_event_at_ms IS NOT NULL AND lower(error_message) LIKE '%body%error%')
        THEN 'stream_interrupted'
    WHEN lower(error_message) LIKE 'protocol error%'
        OR lower(error_message) LIKE '%invalid sse%'
        OR lower(error_message) LIKE '%decode%' THEN 'protocol'
    WHEN http_status IN (408, 504) OR lower(error_message) LIKE '%timed out%' THEN 'timeout'
    ELSE coalesce(error_kind, 'provider')
END";

fn diagnosed_from_row(row: sqlx::sqlite::SqliteRow) -> Result<LlmCallSummary> {
    let diagnosis = row.try_get("diagnosis")?;
    let mut call = summary_from_row(row)?;
    call.error_kind = diagnosis;
    Ok(call)
}

fn as_i64(value: Option<u64>) -> Option<i64> {
    value.map(|value| value.min(i64::MAX as u64) as i64)
}

fn summary_from_row(row: sqlx::sqlite::SqliteRow) -> Result<LlmCallSummary> {
    let usage = row.try_get::<Option<String>, _>("usage_json")?;
    Ok(LlmCallSummary {
        call_id: row.try_get("call_id")?,
        run_id: row.try_get("run_id")?,
        conversation_id: row.try_get("conversation_id")?,
        provider_call_index: row.try_get("provider_call_index")?,
        model_hash: row.try_get("model_hash")?,
        provider_type: row.try_get("provider_type")?,
        provider_url: row.try_get("provider_url")?,
        request_type: row.try_get("request_type")?,
        request_url: row.try_get("request_url")?,
        model_id: row.try_get("model_id")?,
        display_name: row.try_get("display_name")?,
        reasoning_effort: row.try_get("reasoning_effort")?,
        fast: row.try_get("fast")?,
        status: row.try_get("status")?,
        finish_reason: row.try_get("finish_reason")?,
        created_at_ms: row.try_get("created_at_ms")?,
        request_started_at_ms: row.try_get("request_started_at_ms")?,
        response_headers_at_ms: row.try_get("response_headers_at_ms")?,
        first_event_at_ms: row.try_get("first_event_at_ms")?,
        first_text_at_ms: row.try_get("first_text_at_ms")?,
        first_valid_response_at_ms: row.try_get("first_valid_response_at_ms")?,
        finished_at_ms: row.try_get("finished_at_ms")?,
        queue_ms: row.try_get("queue_ms")?,
        ttfb_ms: row.try_get("ttfb_ms")?,
        ttft_ms: row.try_get("ttft_ms")?,
        ttfr_ms: row.try_get("ttfr_ms")?,
        duration_ms: row.try_get("duration_ms")?,
        input_tokens: row.try_get("input_tokens")?,
        output_tokens: row.try_get("output_tokens")?,
        total_tokens: row.try_get("total_tokens")?,
        cache_read_tokens: row.try_get("cache_read_tokens")?,
        cache_write_tokens: row.try_get("cache_write_tokens")?,
        reasoning_tokens: row.try_get("reasoning_tokens")?,
        usage: usage
            .map(|value| serde_json::from_str(&value))
            .transpose()?,
        message_count: row.try_get("message_count")?,
        tool_count: row.try_get("tool_count")?,
        launched_tool_count: row.try_get("launched_tool_count")?,
        run_kind: row.try_get("run_kind")?,
        subagent_kind: row.try_get("subagent_kind")?,
        request_bytes: row.try_get("request_bytes")?,
        response_bytes: row.try_get("response_bytes")?,
        stream_event_count: row.try_get("stream_event_count")?,
        http_status: row.try_get("http_status")?,
        error_kind: row.try_get("error_kind")?,
        error_message: row.try_get("error_message")?,
        detailed: row.try_get("detailed")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProviderType;

    #[tokio::test]
    async fn filtered_pages_include_older_calls_and_interleave_official_history() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();
        let mut call = NewLlmCall {
            call_id: String::new(),
            run_id: "run".into(),
            conversation_id: "session%literal".into(),
            provider_call_index: 0,
            model_hash: "test-model-hash".into(),
            provider_type: ProviderType::Plugin,
            provider_url: "plugin://test".into(),
            request_type: ProviderType::Plugin,
            request_url: "plugin://test".into(),
            model_id: "test-model".into(),
            display_name: "Test Model".into(),
            reasoning_effort: None,
            fast: false,
            message_count: 0,
            tool_count: 0,
            detailed: false,
        };
        for (id, status, message) in [
            ("p-error", "error", Some("Too Many Requests")),
            ("p-interrupted", "interrupted", None),
            ("p-cancelled", "cancelled", None),
            ("p-success", "completed", None),
            ("p-running", "running", None),
        ] {
            call.call_id = id.into();
            store.start_llm_call(&call).await.unwrap();
            if id == "p-error" {
                store.record_llm_response_headers(id, 2, 429).await.unwrap();
            }
            if status != "running" {
                store
                    .finish_llm_call(id, status, None, 4, message.map(|_| "provider"), message)
                    .await
                    .unwrap();
            }
        }
        sqlx::query("UPDATE llm_calls SET created_at_ms = 100 WHERE call_id LIKE 'p-%'")
            .execute(&store.pool)
            .await
            .unwrap();
        store.set_detailed_logging(true).await.unwrap();
        assert!(store
            .start_cursor_trace_if_detailed("official", None, "cursor_official", Some("test-model"))
            .await
            .unwrap());
        store
            .finish_cursor_trace("official", Some("upstream unavailable"))
            .await
            .unwrap();
        sqlx::query(
            "UPDATE cursor_run_traces SET received_at_ms = 100 WHERE request_id = 'official'",
        )
        .execute(&store.pool)
        .await
        .unwrap();
        call.model_id = "recent-model".into();
        for i in 0..501 {
            call.call_id = format!("recent-{i:03}");
            store.start_llm_call(&call).await.unwrap();
        }

        let ids = |rows: Vec<LlmCallSummary>| {
            rows.into_iter()
                .map(|call| call.call_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(store
                .llm_call_page((6, 501), i64::MIN..=i64::MAX, "all", None, None, None)
                .await
                .unwrap()),
            [
                "p-success",
                "p-running",
                "p-interrupted",
                "p-error",
                "p-cancelled",
                "cursor:official"
            ]
        );
        let page = |offset| {
            store.llm_call_page(
                (2, offset),
                100..=100,
                "failed",
                Some("test-model"),
                None,
                None,
            )
        };
        assert_eq!(ids(page(0).await.unwrap()), ["p-interrupted", "p-error"]);
        assert_eq!(
            ids(page(2).await.unwrap()),
            ["p-cancelled", "cursor:official"]
        );
        assert_eq!(
            ids(store
                .llm_call_page((2, 0), 100..=100, "success", Some("Test Model"), None, None)
                .await
                .unwrap()),
            ["p-success"]
        );
        assert_eq!(
            ids(store
                .llm_call_page(
                    (2, 0),
                    100..=100,
                    "error",
                    Some("test-model-hash"),
                    Some("rate_limit"),
                    Some("%literal")
                )
                .await
                .unwrap()),
            ["p-error"]
        );
        assert!(store
            .llm_call_page((2, 0), 101..=101, "all", None, None, None)
            .await
            .unwrap()
            .is_empty());
    }

    /// 插件模型不在 model_configs 中,调用记录必须照常落库并可按其稳定 ID 筛选。
    #[tokio::test]
    async fn plugin_calls_record_without_a_model_config_row() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();
        let plugin_model = "plugin:dev.example/codex/gpt-test";
        store
            .start_llm_call(&NewLlmCall {
                call_id: "plugin-call".into(),
                run_id: "run".into(),
                conversation_id: "conversation".into(),
                provider_call_index: 0,
                model_hash: plugin_model.into(),
                provider_type: ProviderType::Plugin,
                provider_url: "plugin://dev.example/codex".into(),
                request_type: ProviderType::Plugin,
                request_url: "plugin://dev.example/codex".into(),
                model_id: "gpt-test".into(),
                display_name: "GPT Test".into(),
                reasoning_effort: None,
                fast: false,
                message_count: 1,
                tool_count: 0,
                detailed: false,
            })
            .await
            .unwrap();
        store
            .finish_llm_call("plugin-call", "completed", None, 10, None, None)
            .await
            .unwrap();
        let overview = store
            .overview(None, None, Some(&format!("[\"{plugin_model}\"]")), None)
            .await
            .unwrap();
        assert_eq!(overview.metrics.llm_calls, 1);
        assert_eq!(overview.metrics.successful_calls, 1);
    }

    #[tokio::test]
    async fn latest_context_usage_follows_conversation_chronology() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();

        for (call_id, model_id, context_input_tokens, message_count) in [
            ("call-a-1", "model-a", 100_u64, 3_usize),
            ("call-b", "model-b", 200_u64, 5_usize),
            ("call-a-2", "model-a", 300_u64, 7_usize),
            // An ACP bridge answers a queued sibling tool call without a model
            // request and reports zero for it; that measures nothing.
            ("call-sibling", "model-a", 0_u64, 9_usize),
            ("call-reader:vision", "reader", 50_u64, 1_usize),
        ] {
            store
                .start_llm_call(&NewLlmCall {
                    call_id: call_id.into(),
                    run_id: format!("run-{call_id}"),
                    conversation_id: "conversation".into(),
                    provider_call_index: 0,
                    model_hash: model_id.into(),
                    provider_type: ProviderType::Plugin,
                    provider_url: "plugin://test".into(),
                    request_type: ProviderType::Plugin,
                    request_url: "plugin://test".into(),
                    model_id: model_id.into(),
                    display_name: model_id.into(),
                    reasoning_effort: None,
                    fast: false,
                    message_count,
                    tool_count: 0,
                    detailed: false,
                })
                .await
                .unwrap();
            store
                .record_llm_usage(
                    call_id,
                    Usage {
                        input_tokens: Some(context_input_tokens),
                        context_input_tokens: Some(context_input_tokens),
                        output_tokens: Some(10),
                        total_tokens: Some(context_input_tokens + 10),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
        }

        assert_eq!(
            store
                .latest_context_usage("conversation", "model-a")
                .await
                .unwrap(),
            Some(ContextUsageAnchor {
                context_input_tokens: 300,
                message_count: 7,
            })
        );
        assert_eq!(
            store
                .latest_context_usage("other", "model-a")
                .await
                .unwrap(),
            None
        );
    }

    /// Each model counts the same history in its own tokens: a bridge reported
    /// 374k for a conversation GLM counts at 1.26M. Anchored on the other
    /// model's count, the switched-to model was sent a prompt over its window
    /// with no compaction first.
    #[tokio::test]
    async fn context_usage_is_measured_by_the_model_that_will_read_it() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();
        for (call_id, model, context_input_tokens, message_count) in [
            ("call-glm", "glm", 900_000_u64, 10_usize),
            ("call-bridge", "bridge", 374_000_u64, 2_000_usize),
        ] {
            store
                .start_llm_call(&NewLlmCall {
                    call_id: call_id.into(),
                    run_id: format!("run-{call_id}"),
                    conversation_id: "conversation".into(),
                    provider_call_index: 0,
                    model_hash: model.into(),
                    provider_type: ProviderType::Plugin,
                    provider_url: "plugin://test".into(),
                    request_type: ProviderType::Plugin,
                    request_url: "plugin://test".into(),
                    model_id: model.into(),
                    display_name: model.into(),
                    reasoning_effort: None,
                    fast: false,
                    message_count,
                    tool_count: 0,
                    detailed: false,
                })
                .await
                .unwrap();
            store
                .record_llm_usage(
                    call_id,
                    Usage {
                        input_tokens: Some(context_input_tokens),
                        context_input_tokens: Some(context_input_tokens),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
        }

        assert_eq!(
            store
                .latest_context_usage("conversation", "glm")
                .await
                .unwrap(),
            Some(ContextUsageAnchor {
                context_input_tokens: 900_000,
                message_count: 10,
            }),
            "the newer bridge count must not stand for GLM's"
        );
        assert_eq!(
            store
                .latest_context_usage("conversation", "never-used")
                .await
                .unwrap(),
            None,
            "a model that never read the conversation has no count to reuse"
        );
    }

    #[tokio::test]
    async fn imported_calls_upsert_idempotently_and_aggregate_exact_overview_tokens() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();

        let call = ImportedLlmCall {
            call_id: "antigravity:conv-1:6".into(),
            run_id: "antigravity:conv-1".into(),
            conversation_id: "conv-1".into(),
            provider_call_index: 6,
            model_hash: Some("antigravity:official:gemini-4-neon-medium".into()),
            provider_type: "antigravity-official".into(),
            provider_url: "https://cloudcode-pa.googleapis.com".into(),
            request_type: "antigravity-transcript".into(),
            request_url: "antigravity://local-transcript".into(),
            model_id: "gemini-4-neon-medium".into(),
            display_name: "gemini-4-neon-medium".into(),
            reasoning_effort: Some("medium".into()),
            status: "completed".into(),
            finish_reason: Some("tool_calls".into()),
            created_at_ms: now_ms(),
            ttfb_ms: None,
            ttft_ms: None,
            duration_ms: None,
            http_status: None,
            error_message: None,
            usage: Usage {
                input_tokens: Some(21_043),
                context_input_tokens: Some(21_043),
                output_tokens: Some(424),
                total_tokens: Some(21_467),
                cache_read_tokens: Some(15_694),
                cache_write_tokens: None,
                reasoning_tokens: None,
            },
            message_count: 5,
            tool_count: 2,
            request_headers: serde_json::json!({ "x-source": "antigravity-transcript" }),
            request_body: serde_json::json!({ "messages": [{ "role": "user", "content": "hi" }] }),
            response_payload: br#"{"content":"ok"}"#.to_vec(),
        };

        store
            .upsert_imported_llm_calls(std::slice::from_ref(&call))
            .await
            .unwrap();
        // Second upsert with same call_id updates in place without duplicating rows.
        store
            .upsert_imported_llm_calls(std::slice::from_ref(&call))
            .await
            .unwrap();

        let calls = store.llm_calls(10).await.unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].call_id, "antigravity:conv-1:6");
        assert_eq!(calls[0].cache_read_tokens, Some(15_694));
        assert_eq!(calls[0].input_tokens, Some(21_043));

        let req = store
            .llm_call_request("antigravity:conv-1:6")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(req.headers["x-source"], "antigravity-transcript");
        let chunks = store.llm_call_chunks("antigravity:conv-1:6").await.unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].data, r#"{"content":"ok"}"#);

        let max_steps = store
            .imported_max_step_by_conversation("antigravity:")
            .await
            .unwrap();
        assert_eq!(max_steps.get("conv-1"), Some(&6));

        let overview = store.overview(None, None, None, None).await.unwrap();
        assert_eq!(overview.metrics.llm_calls, 1);
        assert_eq!(overview.metrics.successful_calls, 1);
        assert_eq!(overview.metrics.input_tokens, 5_349);
        assert_eq!(overview.metrics.cache_read_tokens, 15_694);
        assert_eq!(overview.metrics.prompt_tokens, 21_043);
        assert_eq!(overview.metrics.output_tokens, 424);
        assert_eq!(overview.metrics.token_usage, 21_467);
    }
}
