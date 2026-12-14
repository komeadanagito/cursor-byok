//! Subscribes Cursor RunSSE clients to replayable Transport output.
use std::{convert::Infallible, io::Read};

use axum::{
    body::Body,
    http::{header, HeaderValue, Response, StatusCode},
};
use bytes::Bytes;
use flate2::read::GzDecoder;
use prost::Message;
use serde_json::json;
use tokio_stream::StreamExt;

use crate::{
    cursor::{
        protocol::{
            connect::{self, END_STREAM_FLAG},
            proto::agent::v1 as pb,
        },
        services::observability::CursorTraceRecorder,
        transport::{OutputSubscription, TransportHandle, TransportRegistry, UpstreamCallMeta},
    },
    model::Usage,
    store::{ImportedLlmCall, Store},
    Result,
};

const CURSOR_OFFICIAL_PREFIX: &str = "cursor_official:";
const MAX_OFFICIAL_TEXT_BYTES: usize = 16 * 1024;

pub async fn stream(registry: &TransportRegistry, request_id: &str) -> Result<Response<Body>> {
    let handle = registry.get_or_create(request_id).await?;
    let receiver = handle.subscribe();
    let trace = handle.trace().cloned();
    if let Some(trace) = &trace {
        trace.response_started(StatusCode::OK.as_u16());
    }
    let body_stream = local_body_stream(receiver, handle, trace);
    let mut response = Response::new(Body::from_stream(body_stream));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
        .headers_mut()
        .insert("connect-protocol-version", HeaderValue::from_static("1"));
    Ok(response)
}

fn local_body_stream(
    mut receiver: OutputSubscription,
    handle: TransportHandle,
    trace: Option<CursorTraceRecorder>,
) -> impl tokio_stream::Stream<Item = std::result::Result<Bytes, Infallible>> {
    async_stream::stream! {
        let mut guard = LocalRunGuard::new(handle);
        let mut trace = TraceStreamSink::new(trace, "byok_server");
        while let Some(chunk) = receiver.recv().await {
            let terminal = is_end_stream_frame(&chunk);
            trace.chunk(&chunk);
            if terminal {
                guard.complete();
                trace.finish(end_stream_error(&chunk));
            }
            yield Ok::<Bytes, Infallible>(chunk);
            if terminal {
                return;
            }
        }
        guard.complete();
        trace.finish(None);
    }
}

fn is_end_stream_frame(frame: &Bytes) -> bool {
    frame
        .first()
        .is_some_and(|flags| flags & END_STREAM_FLAG != 0)
}

fn end_stream_error(frame: &Bytes) -> Option<String> {
    connect::decode_frames(frame)
        .ok()?
        .into_iter()
        .find_map(|(flags, payload)| {
            if flags & END_STREAM_FLAG == 0 {
                return None;
            }
            let value = serde_json::from_slice::<serde_json::Value>(&payload).ok()?;
            let error = value.get("error")?;
            let code = error.get("code").and_then(serde_json::Value::as_str);
            let message = error
                .get("message")
                .and_then(serde_json::Value::as_str)
                .filter(|message| !message.is_empty());
            Some(match (code, message) {
                (Some(code), Some(message)) => format!("{code}: {message}"),
                (Some(code), None) => code.to_string(),
                (None, Some(message)) => message.to_string(),
                (None, None) => error.to_string(),
            })
        })
}

struct LocalRunGuard {
    handle: TransportHandle,
    completed: bool,
}

impl LocalRunGuard {
    fn new(handle: TransportHandle) -> Self {
        Self {
            handle,
            completed: false,
        }
    }

    fn complete(&mut self) {
        self.completed = true;
    }
}

impl Drop for LocalRunGuard {
    fn drop(&mut self) {
        if !self.completed {
            let handle = self.handle.clone();
            tokio::spawn(async move {
                handle.disconnect().await;
            });
        }
    }
}

pub fn record_upstream_start(store: Store, request_id: &str, meta: &UpstreamCallMeta) {
    let call = build_official_call(
        request_id,
        meta,
        "running",
        None,
        None,
        None,
        None,
        None,
        None,
        Usage::default(),
        0,
        Vec::new(),
    );
    tokio::spawn(async move {
        if let Err(error) = store.upsert_imported_llm_calls(&[call]).await {
            tracing::debug!(%error, "failed to record cursor official call start");
        }
    });
}

pub async fn upstream(
    registry: TransportRegistry,
    request_id: String,
    generation: u64,
    response: Response<Body>,
    trace: Option<CursorTraceRecorder>,
) -> Response<Body> {
    let (parts, body) = response.into_parts();
    let http_status = parts.status.as_u16();
    if let Some(trace) = &trace {
        trace.response_started(http_status);
    }
    let meta = registry.take_upstream_meta(&request_id).await;
    let store = registry.store().clone();
    let ttfb_ms = meta
        .as_ref()
        .map(|m| m.started_at.elapsed().as_millis() as i64);
    let connect_encoding = parts
        .headers
        .get("connect-content-encoding")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_ascii_lowercase());

    let stream = async_stream::stream! {
        let mut observer = meta.map(|meta| OfficialStreamObserver::new(
            store,
            request_id.clone(),
            meta,
            i64::from(http_status),
            ttfb_ms,
            connect_encoding,
        ));
        let _guard = UpstreamRunGuard {
            registry,
            request_id,
            generation,
        };
        let mut trace = TraceStreamSink::new(trace, "cursor_official");
        let mut body = body.into_data_stream();
        while let Some(chunk) = body.next().await {
            match chunk {
                Ok(chunk) => {
                    trace.chunk(&chunk);
                    if let Some(obs) = observer.as_mut() {
                        obs.push(&chunk);
                    }
                    yield Ok::<Bytes, axum::Error>(chunk);
                }
                Err(error) => {
                    let msg = error.to_string();
                    trace.finish(Some(msg.clone()));
                    if let Some(mut obs) = observer.take() {
                        obs.finish(Some(msg));
                    }
                    yield Err(error);
                    return;
                }
            }
        }
        trace.finish(None);
        if let Some(mut obs) = observer.take() {
            obs.finish(None);
        }
    };
    Response::from_parts(parts, Body::from_stream(stream))
}

#[allow(clippy::too_many_arguments)]
fn build_official_call(
    request_id: &str,
    meta: &UpstreamCallMeta,
    status: &str,
    finish_reason: Option<String>,
    ttfb_ms: Option<i64>,
    ttft_ms: Option<i64>,
    duration_ms: Option<i64>,
    http_status: Option<i64>,
    error_message: Option<String>,
    usage: Usage,
    tool_count: i64,
    response_payload: Vec<u8>,
) -> ImportedLlmCall {
    let user_preview = truncate_utf8(&meta.user_text, 4_000);
    let request_headers = json!({
        "x-source": "cursor-official-proxy",
        "x-request-id": request_id,
    });
    let request_body = json!({
        "model": meta.model_id,
        "conversation_id": meta.conversation_id,
        "messages": if user_preview.is_empty() {
            json!([])
        } else {
            json!([{ "role": "user", "content": user_preview }])
        },
    });
    ImportedLlmCall {
        call_id: format!("{CURSOR_OFFICIAL_PREFIX}{request_id}"),
        run_id: request_id.to_owned(),
        conversation_id: meta.conversation_id.clone(),
        provider_call_index: 0,
        model_hash: Some(format!("cursor:official:{}", meta.model_id)),
        provider_type: "cursor-official".into(),
        provider_url: "https://api2.cursor.sh".into(),
        request_type: "cursor-run-sse".into(),
        request_url: "https://api2.cursor.sh/agent.v1.AgentService/RunSSE".into(),
        model_id: meta.model_id.clone(),
        display_name: meta.model_id.clone(),
        reasoning_effort: None,
        status: status.into(),
        finish_reason,
        created_at_ms: meta.created_at_ms,
        ttfb_ms,
        ttft_ms,
        duration_ms,
        http_status,
        error_message,
        usage,
        message_count: meta.message_count,
        tool_count,
        request_headers,
        request_body,
        response_payload,
    }
}

struct OfficialStreamObserver {
    store: Store,
    request_id: String,
    meta: UpstreamCallMeta,
    http_status: i64,
    ttfb_ms: Option<i64>,
    ttft_ms: Option<i64>,
    connect_encoding: Option<String>,
    buffer: Vec<u8>,
    text: String,
    thinking: String,
    tool_count: i64,
    token_deltas: u64,
    turn_usage: Option<Usage>,
    stream_error: Option<String>,
    finished: bool,
}

impl OfficialStreamObserver {
    fn new(
        store: Store,
        request_id: String,
        meta: UpstreamCallMeta,
        http_status: i64,
        ttfb_ms: Option<i64>,
        connect_encoding: Option<String>,
    ) -> Self {
        Self {
            store,
            request_id,
            meta,
            http_status,
            ttfb_ms,
            ttft_ms: None,
            connect_encoding,
            buffer: Vec::new(),
            text: String::new(),
            thinking: String::new(),
            tool_count: 0,
            token_deltas: 0,
            turn_usage: None,
            stream_error: None,
            finished: false,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        // Bound buffer on non-2xx plain-text/HTML error bodies that are not Connect frames.
        const MAX_ERROR_BUFFER_BYTES: usize = 64 * 1024;
        if self.http_status >= 400 && self.buffer.len() >= MAX_ERROR_BUFFER_BYTES {
            return;
        }
        self.buffer.extend_from_slice(chunk);
        loop {
            if self.buffer.len() < 5 {
                break;
            }
            let flags = self.buffer[0];
            let len = u32::from_be_bytes([
                self.buffer[1],
                self.buffer[2],
                self.buffer[3],
                self.buffer[4],
            ]) as usize;
            if self.buffer.len() < 5 + len {
                break;
            }
            let raw_payload = self.buffer[5..5 + len].to_vec();
            self.buffer.drain(..5 + len);

            let payload = if flags & 0x01 != 0 {
                let Some(decoded) =
                    decompress_connect_payload(&raw_payload, self.connect_encoding.as_deref())
                else {
                    continue;
                };
                decoded
            } else {
                raw_payload
            };

            if flags & END_STREAM_FLAG != 0 {
                if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&payload) {
                    if let Some(error) = value.get("error") {
                        let code = error.get("code").and_then(serde_json::Value::as_str);
                        let msg = error
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .filter(|m| !m.is_empty());
                        self.stream_error = Some(match (code, msg) {
                            (Some(c), Some(m)) => format!("{c}: {m}"),
                            (Some(c), None) => c.to_owned(),
                            (None, Some(m)) => m.to_owned(),
                            (None, None) => error.to_string(),
                        });
                    }
                }
                continue;
            }

            if let Ok(msg) = pb::AgentServerMessage::decode(payload.as_slice()) {
                self.observe_message(msg);
            }
        }
    }

    fn observe_message(&mut self, msg: pb::AgentServerMessage) {
        let Some(pb::agent_server_message::Message::InteractionUpdate(update)) = msg.message else {
            return;
        };
        let Some(inner) = update.message else {
            return;
        };
        match inner {
            pb::interaction_update::Message::TextDelta(delta) => {
                if self.ttft_ms.is_none() && !delta.text.is_empty() {
                    self.ttft_ms = Some(self.meta.started_at.elapsed().as_millis() as i64);
                }
                append_capped(&mut self.text, &delta.text, MAX_OFFICIAL_TEXT_BYTES);
            }
            pb::interaction_update::Message::ThinkingDelta(delta) => {
                append_capped(&mut self.thinking, &delta.text, MAX_OFFICIAL_TEXT_BYTES);
            }
            pb::interaction_update::Message::ToolCallStarted(_) => {
                self.tool_count += 1;
            }
            pb::interaction_update::Message::TokenDelta(delta) => {
                if delta.tokens > 0 {
                    self.token_deltas = self.token_deltas.saturating_add(delta.tokens as u64);
                }
            }
            pb::interaction_update::Message::TurnEnded(ended) => {
                let raw_in = ended.input_tokens.and_then(|v| u64::try_from(v).ok());
                let cache_read = ended.cache_read_tokens.and_then(|v| u64::try_from(v).ok());
                let cache_write = ended.cache_write_tokens.and_then(|v| u64::try_from(v).ok());
                let out = ended.output_tokens.and_then(|v| u64::try_from(v).ok());
                let reasoning = ended
                    .reasoning_tokens
                    .and_then(|v| u64::try_from(v).ok())
                    .filter(|&v| v > 0);
                // Ensure `input_tokens` covers cached tokens if the upstream reports fresh separately.
                let cache_sum = cache_read
                    .unwrap_or(0)
                    .saturating_add(cache_write.unwrap_or(0));
                let total_in = match raw_in {
                    Some(i) if i < cache_sum => Some(i.saturating_add(cache_sum)),
                    Some(i) => Some(i),
                    None if cache_sum > 0 => Some(cache_sum),
                    None => None,
                };
                let total_tokens = match (total_in, out) {
                    (Some(i), Some(o)) => Some(i.saturating_add(o)),
                    (Some(i), None) => Some(i),
                    (None, Some(o)) => Some(o),
                    (None, None) => None,
                };
                self.turn_usage = Some(Usage {
                    input_tokens: total_in,
                    context_input_tokens: total_in,
                    output_tokens: out,
                    total_tokens,
                    cache_read_tokens: cache_read,
                    cache_write_tokens: cache_write.filter(|&v| v > 0),
                    reasoning_tokens: reasoning,
                });
            }
            _ => {}
        }
    }

    fn finish(&mut self, error: Option<String>) {
        if self.finished {
            return;
        }
        self.finished = true;
        let duration_ms = Some(self.meta.started_at.elapsed().as_millis() as i64);
        let fallback_http_error = if self.http_status >= 400 && !self.buffer.is_empty() {
            let preview = String::from_utf8_lossy(&self.buffer);
            let trimmed = preview.trim();
            (!trimmed.is_empty()).then(|| truncate_utf8(trimmed, 500))
        } else {
            None
        };
        let err = error
            .or_else(|| self.stream_error.take())
            .or(fallback_http_error);
        let status = if err.is_some() || self.http_status >= 400 {
            "error"
        } else {
            "completed"
        };
        let mut usage = self.turn_usage.unwrap_or_default();
        if usage.output_tokens.is_none() && self.token_deltas > 0 {
            usage.output_tokens = Some(self.token_deltas);
            usage.total_tokens = Some(
                usage
                    .input_tokens
                    .unwrap_or(0)
                    .saturating_add(self.token_deltas),
            );
        }
        let finish_reason = if status == "error" {
            None
        } else if self.tool_count > 0 {
            Some("tool_calls".into())
        } else {
            Some("stop".into())
        };
        let mut response_obj = json!({
            "model": self.meta.model_id,
            "status": status,
            "http_status": self.http_status,
            "tool_calls_started": self.tool_count,
            "usage": usage,
        });
        if !self.thinking.is_empty() {
            response_obj["thinking"] = json!(self.thinking);
        }
        if !self.text.is_empty() {
            response_obj["content"] = json!(self.text);
        }
        let response_payload = serde_json::to_vec_pretty(&response_obj).unwrap_or_default();

        let call = build_official_call(
            &self.request_id,
            &self.meta,
            status,
            finish_reason,
            self.ttfb_ms,
            self.ttft_ms,
            duration_ms,
            Some(self.http_status),
            err,
            usage,
            self.tool_count,
            response_payload,
        );
        let store = self.store.clone();
        tokio::spawn(async move {
            if let Err(error) = store.upsert_imported_llm_calls(&[call]).await {
                tracing::debug!(%error, "failed to record cursor official call finish");
            }
        });
    }
}

impl Drop for OfficialStreamObserver {
    fn drop(&mut self) {
        if !self.finished {
            self.finish(Some("response stream dropped before completion".into()));
        }
    }
}

fn decompress_connect_payload(raw: &[u8], encoding: Option<&str>) -> Option<Vec<u8>> {
    let is_zstd_magic = raw.len() >= 4 && raw[..4] == [0x28, 0xb5, 0x2f, 0xfd];
    let is_gzip_magic = raw.len() >= 2 && raw[..2] == [0x1f, 0x8b];
    if matches!(encoding, Some("zstd")) || (encoding.is_none() && is_zstd_magic) {
        return zstd::stream::decode_all(raw).ok();
    }
    if matches!(encoding, Some("gzip")) || is_gzip_magic {
        let mut dec = GzDecoder::new(raw);
        let mut out = Vec::new();
        return dec.read_to_end(&mut out).ok().map(|_| out);
    }
    if is_zstd_magic {
        return zstd::stream::decode_all(raw).ok();
    }
    None
}

fn append_capped(target: &mut String, delta: &str, max_bytes: usize) {
    if target.len() >= max_bytes {
        return;
    }
    let remaining = max_bytes - target.len();
    if delta.len() <= remaining {
        target.push_str(delta);
    } else {
        target.push_str(&truncate_utf8(delta, remaining));
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

struct TraceStreamSink {
    trace: Option<CursorTraceRecorder>,
    source: &'static str,
}

impl TraceStreamSink {
    fn new(trace: Option<CursorTraceRecorder>, source: &'static str) -> Self {
        Self { trace, source }
    }

    fn chunk(&self, chunk: &Bytes) {
        if let Some(trace) = &self.trace {
            trace.response_chunk(self.source, chunk.clone());
        }
    }

    fn finish(&mut self, error: Option<String>) {
        if let Some(trace) = self.trace.take() {
            trace.finish(error.as_deref());
        }
    }
}

impl Drop for TraceStreamSink {
    fn drop(&mut self) {
        if self.trace.is_some() {
            self.finish(Some(
                "response stream dropped before completion".to_string(),
            ));
        }
    }
}

struct UpstreamRunGuard {
    registry: TransportRegistry,
    request_id: String,
    generation: u64,
}

impl Drop for UpstreamRunGuard {
    fn drop(&mut self) {
        self.registry
            .finish_upstream(self.request_id.clone(), self.generation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cursor::protocol::events;

    #[tokio::test]
    async fn official_stream_observer_decodes_split_connect_frames_and_records_tokens() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            tmp.path().join("state.db").display()
        ))
        .await
        .unwrap();

        let meta = UpstreamCallMeta {
            conversation_id: "conv-cursor".into(),
            model_id: "grok-code-fast".into(),
            user_text: "explain this".into(),
            message_count: 2,
            started_at: std::time::Instant::now(),
            created_at_ms: 1_797_200_000_000,
        };
        let mut obs =
            OfficialStreamObserver::new(store.clone(), "req-99".into(), meta, 200, Some(12), None);

        let f1 = connect::encode_message(
            &events::response_event(
                &crate::provider::ModelEvent::ThinkingDelta("hmm".into()),
                "mc1",
                &Default::default(),
            )
            .unwrap()
            .unwrap(),
        )
        .unwrap();
        let f2 = connect::encode_message(
            &events::response_event(
                &crate::provider::ModelEvent::TextDelta("hello cursor".into()),
                "mc1",
                &Default::default(),
            )
            .unwrap()
            .unwrap(),
        )
        .unwrap();
        let f3 = connect::encode_message(&events::turn_ended(Some(Usage {
            input_tokens: Some(400),
            output_tokens: Some(50),
            cache_read_tokens: Some(1200),
            cache_write_tokens: None,
            reasoning_tokens: Some(20),
            ..Default::default()
        })))
        .unwrap();
        let f4 = connect::encode_end_stream();

        let mut combined = Vec::new();
        combined.extend_from_slice(&f1);
        combined.extend_from_slice(&f2);
        combined.extend_from_slice(&f3);
        combined.extend_from_slice(&f4);

        // Feed in small split chunks to exercise envelope reassembly.
        for chunk in combined.chunks(7) {
            obs.push(chunk);
        }
        obs.finish(None);
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;

        let call = store
            .llm_call("cursor_official:req-99")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(call.status, "completed");
        assert_eq!(call.provider_type, "cursor-official");
        assert_eq!(call.model_id, "grok-code-fast");
        assert_eq!(call.input_tokens, Some(1600));
        assert_eq!(call.cache_read_tokens, Some(1200));
        assert_eq!(call.output_tokens, Some(50));
        assert_eq!(call.reasoning_tokens, Some(20));

        let chunks = store
            .llm_call_chunks("cursor_official:req-99")
            .await
            .unwrap();
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].data.contains("hello cursor"));
        assert!(chunks[0].data.contains("hmm"));
    }

    #[tokio::test]
    async fn official_stream_observer_decodes_zstd_connect_frames_and_records_tokens() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            tmp.path().join("state.db").display()
        ))
        .await
        .unwrap();

        let meta = UpstreamCallMeta {
            conversation_id: "conv-zstd".into(),
            model_id: "claude-4.5-sonnet".into(),
            user_text: "hello zstd".into(),
            message_count: 1,
            started_at: std::time::Instant::now(),
            created_at_ms: 1_797_200_100_000,
        };
        let mut obs = OfficialStreamObserver::new(
            store.clone(),
            "req-zstd".into(),
            meta,
            200,
            Some(10),
            Some("zstd".into()),
        );

        let encode_zstd_frame = |msg: &pb::AgentServerMessage| {
            let raw = msg.encode_to_vec();
            let compressed = zstd::stream::encode_all(raw.as_slice(), 1).unwrap();
            let mut frame = Vec::with_capacity(5 + compressed.len());
            frame.push(0x01);
            frame.extend_from_slice(&(compressed.len() as u32).to_be_bytes());
            frame.extend_from_slice(&compressed);
            frame
        };

        let f1 = encode_zstd_frame(
            &events::response_event(
                &crate::provider::ModelEvent::TextDelta("zstd reply".into()),
                "mc1",
                &Default::default(),
            )
            .unwrap()
            .unwrap(),
        );
        let f2 = encode_zstd_frame(&events::turn_ended(Some(Usage {
            input_tokens: Some(300),
            output_tokens: Some(40),
            cache_read_tokens: Some(700),
            ..Default::default()
        })));
        let f3 = connect::encode_end_stream();

        obs.push(&f1);
        obs.push(&f2);
        obs.push(&f3);
        obs.finish(None);
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;

        let call = store
            .llm_call("cursor_official:req-zstd")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(call.status, "completed");
        assert_eq!(call.input_tokens, Some(1000));
        assert_eq!(call.cache_read_tokens, Some(700));
        assert_eq!(call.output_tokens, Some(40));

        let chunks = store
            .llm_call_chunks("cursor_official:req-zstd")
            .await
            .unwrap();
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].data.contains("zstd reply"));
    }
}
