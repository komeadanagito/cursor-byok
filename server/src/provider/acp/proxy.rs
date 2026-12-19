//! Stateful Antigravity ACP proxy sessions for `/byok/v1/*` (OpenAI / Anthropic)
//! and non-native Cursor turns: bridges client `tools` through the local loopback
//! MCP server with suspended `tools/call` continuation, and reuses live ACP
//! sessions across multi-turn conversations by matching history prefixes.
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::FutureExt;
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex};
use tokio_util::sync::CancellationToken;

use crate::{
    model::{
        ContentPart, ModelInvocation, ModelRequest, ProjectedContent, ProjectedMessage, Role,
        ToolDefinition, ToolResultContent, Usage,
    },
    provider::{CallRecorder, FinishReason, ModelEvent},
    Error, Result,
};

use super::{
    connection::AcpConnection,
    mcp_server::{AcpMcpServer, McpEndpointGuard},
    pool::AcpPool,
    provider::{acp_usage, options_support, set_option},
};

/// MCP server name exposed to `agy acp` for client-declared tools; agy exposes
/// every tool from this server under `mcp_client_<name>`.
pub(crate) const SERVER_NAME: &str = "client";
pub(crate) const TOOL_PREFIX: &str = "mcp_client_";

const MAX_PROXY_SESSIONS: usize = 8;
/// Keep idle ACP sessions alive across normal user pauses so follow-up turns
/// send only the new user delta instead of replaying full history.
const SESSION_TTL: Duration = Duration::from_secs(3_600);
const SETUP_TIMEOUT: Duration = Duration::from_secs(30);
/// Coalesces parallel `tools/call` HTTP requests emitted by a single agy turn
/// before ending the OpenAI/Anthropic response with `FinishReason::ToolUse`.
const TOOL_BATCH_WINDOW: Duration = Duration::from_millis(60);
/// Hard UTF-8 byte ceiling across all text blocks in one `session/prompt`.
/// `agy acp` hard-truncates `USER_INPUT` text at ~159 KB by chopping off the
/// tail, which would silently drop the user's latest prompt if unbounded.
pub(crate) const ACP_MAX_PROMPT_BYTES: usize = 135_000;
const MAX_INLINE_IMAGES: usize = 8;
const MAX_INLINE_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const TRUNCATED_HISTORY: &str =
    "[History truncated to fit the ACP prompt limit; recent context and any available summary are retained within the budget.]\n";
const RECENT_FULL_MESSAGES: usize = 6;
const RECENT_TOOL_RESULT_MAX_CHARS: usize = 4_000;
const OLD_TOOL_RESULT_MAX_CHARS: usize = 600;
const OLD_TOOL_ARGS_MAX_CHARS: usize = 400;
const OLD_TEXT_PART_MAX_CHARS: usize = 4_000;
const MAX_SUMMARY_HEADER_BYTES: usize = 12_000;

#[derive(Clone, PartialEq, Eq)]
struct SessionKeySpec {
    model_id: String,
    effort: Option<String>,
    instructions: String,
    tools: Vec<(String, String)>,
}

impl SessionKeySpec {
    fn from_request(request: &ModelRequest) -> Self {
        Self {
            model_id: request.model.model_id.clone(),
            effort: request.model.reasoning.effort.clone(),
            instructions: request.prompt.instructions.trim().to_owned(),
            tools: tool_fingerprint(&request.prompt.tools),
        }
    }
}

pub(crate) fn tool_fingerprint(tools: &[ToolDefinition]) -> Vec<(String, String)> {
    tools
        .iter()
        .map(|tool| (tool.name.clone(), tool.parameters.to_string()))
        .collect()
}

/// One intercepted `tools/call` from `agy acp`, holding the HTTP reply channel
/// open until the external OpenAI/Anthropic client sends back its `ToolResult`.
struct PendingToolCall {
    call_id: String,
    name: String,
    arguments: Value,
    reply: oneshot::Sender<Value>,
}

/// Events produced by the background `session/prompt` task for the active turn.
enum PromptSignal {
    RawNotification(Value),
    ThinkingDelta(String),
    TextDelta(String),
    ContextUsage(u64),
    Finished(Result<Value>),
}

/// A live `agy acp` session currently waiting between tool rounds or turns.
struct IdleSession {
    connection: AcpConnection,
    session_id: String,
    spec: SessionKeySpec,
    committed_history: Vec<ProjectedMessage>,
    /// Receives future `tools/call` requests from this session's MCP endpoint.
    tool_calls_rx: mpsc::UnboundedReceiver<PendingToolCall>,
    _mcp_guard: Option<McpEndpointGuard>,
    last_used: Instant,
}

/// A live `agy acp` session paused mid-`session/prompt` because agy invoked one
/// or more `client` MCP tools and is waiting on their HTTP responses.
struct SuspendedSession {
    conversation_id: String,
    _retired: oneshot::Sender<()>,
    connection: AcpConnection,
    session_id: String,
    spec: SessionKeySpec,
    pending_calls: HashMap<String, oneshot::Sender<Value>>,
    events_rx: mpsc::UnboundedReceiver<PromptSignal>,
    tool_calls_rx: mpsc::UnboundedReceiver<PendingToolCall>,
    latest_context_used: Option<u64>,
    _mcp_guard: Option<McpEndpointGuard>,
    last_used: Instant,
}

#[derive(Default)]
struct ProxyState {
    idle: Vec<IdleSession>,
    suspended: HashMap<String, SuspendedSession>,
    /// Maps each suspended `call_id` to its entry key in `suspended`.
    call_index: HashMap<String, String>,
    closed: bool,
}

/// Shared across all `/byok/v1/*` and non-native ACP calls on one `AcpPool`.
pub(crate) struct ProxySessions {
    state: Mutex<ProxyState>,
}

impl ProxySessions {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(ProxyState::default()),
        }
    }

    /// Retires every cached/suspended session (e.g. when the agy binary changes).
    pub(crate) async fn clear(&self) {
        let (connections, waiters) = {
            let mut state = self.state.lock().await;
            drain_all(&mut state)
        };
        fail_waiters(waiters, "Antigravity proxy session reset");
        kill_all(connections).await;
    }

    /// Ends every proxy session and prevents new ones from being cached.
    pub(crate) async fn shutdown(&self) {
        let (connections, waiters) = {
            let mut state = self.state.lock().await;
            state.closed = true;
            drain_all(&mut state)
        };
        fail_waiters(waiters, "Antigravity proxy shut down");
        kill_all(connections).await;
    }

    /// Reaps expired or dead sessions before touching the pool.
    async fn reap_expired(&self) {
        let now = Instant::now();
        let (connections, waiters) = {
            let mut state = self.state.lock().await;
            let mut connections = Vec::new();
            let mut waiters = Vec::new();
            let mut kept_idle = Vec::with_capacity(state.idle.len());
            for session in state.idle.drain(..) {
                if session.connection.is_alive()
                    && now.duration_since(session.last_used) < SESSION_TTL
                {
                    kept_idle.push(session);
                } else {
                    connections.push(session.connection);
                }
            }
            state.idle = kept_idle;

            let expired_keys: Vec<String> = state
                .suspended
                .iter()
                .filter(|(_, session)| {
                    !session.connection.is_alive()
                        || now.duration_since(session.last_used) >= SESSION_TTL
                })
                .map(|(key, _)| key.clone())
                .collect();
            for key in expired_keys {
                if let Some(session) = state.suspended.remove(&key) {
                    for call_id in session.pending_calls.keys() {
                        state.call_index.remove(call_id);
                    }
                    waiters.extend(session.pending_calls.into_values());
                    connections.push(session.connection);
                }
            }
            (connections, waiters)
        };
        fail_waiters(waiters, "tool call timed out waiting for client result");
        kill_all(connections).await;
    }

    // HTTP requests have no stable conversation ID. Their opaque tool IDs
    // authorize continuation, but never retire another request's sessions.
    async fn take_suspended(
        &self,
        conversation_id: &str,
        spec: &SessionKeySpec,
        history: &[ProjectedMessage],
    ) -> Option<SuspendedSession> {
        let stateless = conversation_id.starts_with("external-api:");
        let (resumed, superseded) = {
            let mut state = self.state.lock().await;
            let matching_key = trailing_tool_results(history).iter().find_map(|result| {
                let key = state.call_index.get(&result.call_id)?;
                let session = state.suspended.get(key)?;
                (session.spec == *spec
                    && (session.conversation_id == conversation_id
                        || (stateless && session.conversation_id.starts_with("external-api:"))))
                .then(|| key.clone())
            });
            let resumed = matching_key.and_then(|key| remove_suspended(&mut state, &key));
            let keys: Vec<_> = state
                .suspended
                .iter()
                .filter(|(_, session)| session.conversation_id == conversation_id)
                .map(|(key, _)| key.clone())
                .collect();
            let superseded: Vec<_> = keys
                .iter()
                .filter_map(|key| remove_suspended(&mut state, key))
                .collect();
            (resumed, superseded)
        };
        retire_suspended(superseded, "ACP prompt was superseded").await;
        resumed
    }

    /// Finds an idle session with identical spec whose `committed_history` is a
    /// strict prefix of `history` followed only by new user/system messages.
    async fn take_idle_prefix(
        &self,
        spec: &SessionKeySpec,
        history: &[ProjectedMessage],
    ) -> Option<(IdleSession, usize)> {
        let mut state = self.state.lock().await;
        let best = state
            .idle
            .iter()
            .enumerate()
            .filter_map(|(idx, session)| {
                if !session.connection.is_alive() || &session.spec != spec {
                    return None;
                }
                let suffix = matching_user_suffix(&session.committed_history, history)?;
                Some((idx, suffix))
            })
            .max_by_key(|(_, prefix_len)| *prefix_len);
        let (idx, prefix_len) = best?;
        Some((state.idle.swap_remove(idx), prefix_len))
    }

    async fn put_idle(&self, session: IdleSession) {
        let (idle, suspended) = {
            let mut state = self.state.lock().await;
            if state.closed || !session.connection.is_alive() {
                (vec![session.connection], Vec::new())
            } else {
                state.idle.push(session);
                evict_over_cap(&mut state)
            }
        };
        retire_suspended(suspended, "ACP proxy session limit reached").await;
        kill_all(idle).await;
    }

    async fn put_suspended(
        self: &Arc<Self>,
        mut session: SuspendedSession,
        cancellation: CancellationToken,
        retired: oneshot::Receiver<()>,
    ) {
        let key = uuid::Uuid::new_v4().to_string();
        let (idle, suspended) = {
            let mut state = self.state.lock().await;
            if state.closed || !session.connection.is_alive() || cancellation.is_cancelled() {
                (Vec::new(), vec![session])
            } else {
                for call_id in session.pending_calls.keys() {
                    state.call_index.insert(call_id.clone(), key.clone());
                }
                session.last_used = Instant::now();
                state.suspended.insert(key.clone(), session);
                evict_over_cap(&mut state)
            }
        };
        let sessions = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::select! {
                _ = retired => {}
                () = cancellation.cancelled() => {
                    let Some(sessions) = sessions.upgrade() else { return; };
                    let session = remove_suspended(&mut *sessions.state.lock().await, &key);
                    retire_suspended(session.into_iter().collect(), "ACP prompt cancelled").await;
                }
            }
        });
        retire_suspended(suspended, "ACP proxy session no longer available").await;
        kill_all(idle).await;
    }
}

fn remove_suspended(state: &mut ProxyState, key: &str) -> Option<SuspendedSession> {
    let session = state.suspended.remove(key)?;
    for call_id in session.pending_calls.keys() {
        state.call_index.remove(call_id);
    }
    Some(session)
}

fn evict_over_cap(state: &mut ProxyState) -> (Vec<AcpConnection>, Vec<SuspendedSession>) {
    let mut idle = Vec::new();
    let mut suspended = Vec::new();
    while state.idle.len() + state.suspended.len() > MAX_PROXY_SESSIONS {
        let oldest_idle = state
            .idle
            .iter()
            .enumerate()
            .min_by_key(|(_, s)| s.last_used);
        let oldest_suspended = state.suspended.iter().min_by_key(|(_, s)| s.last_used);
        if let Some((idx, _)) = oldest_idle.filter(|(_, s)| {
            oldest_suspended.is_none_or(|(_, other)| s.last_used <= other.last_used)
        }) {
            idle.push(state.idle.swap_remove(idx).connection);
        } else if let Some((key, _)) = oldest_suspended {
            let key = key.clone();
            suspended.extend(remove_suspended(state, &key));
        }
    }
    (idle, suspended)
}

async fn retire_suspended(sessions: Vec<SuspendedSession>, reason: &str) {
    for session in sessions {
        let _ = tokio::time::timeout(
            Duration::from_millis(100),
            session
                .connection
                .notify("session/cancel", json!({"sessionId": session.session_id})),
        )
        .await;
        fail_waiters(session.pending_calls.into_values().collect(), reason);
        session.connection.kill().await;
    }
}

fn drain_all(state: &mut ProxyState) -> (Vec<AcpConnection>, Vec<oneshot::Sender<Value>>) {
    let mut connections = Vec::new();
    let mut waiters = Vec::new();
    for session in state.idle.drain(..) {
        connections.push(session.connection);
    }
    state.call_index.clear();
    for (_, session) in state.suspended.drain() {
        waiters.extend(session.pending_calls.into_values());
        connections.push(session.connection);
    }
    (connections, waiters)
}

fn fail_waiters(waiters: Vec<oneshot::Sender<Value>>, reason: &str) {
    for waiter in waiters {
        let _ = waiter.send(mcp_tool_reply(reason, true));
    }
}

async fn kill_all(connections: Vec<AcpConnection>) {
    for connection in connections {
        connection.kill().await;
    }
}

/// Runs one BYOK `ModelInvocation` over native ACP + loopback MCP, streaming
/// `ModelEvent`s directly into `output`.
pub(crate) async fn run_invocation(
    pool: Arc<AcpPool>,
    mcp: Option<AcpMcpServer>,
    recorder: Option<CallRecorder>,
    invocation: ModelInvocation,
    cancellation: CancellationToken,
    output: mpsc::Sender<Result<ModelEvent>>,
) {
    let result = run_inner(
        pool,
        mcp,
        recorder,
        invocation,
        cancellation.clone(),
        &output,
    )
    .await;
    if let Err(error) = result {
        if !matches!(error, Error::Cancelled) && !cancellation.is_cancelled() {
            let _ = output.send(Err(error)).await;
        }
    }
}

async fn run_inner(
    pool: Arc<AcpPool>,
    mcp: Option<AcpMcpServer>,
    recorder: Option<CallRecorder>,
    invocation: ModelInvocation,
    cancellation: CancellationToken,
    output: &mpsc::Sender<Result<ModelEvent>>,
) -> Result<()> {
    let sessions = pool.proxy_sessions().clone();
    sessions.reap_expired().await;

    let ModelInvocation {
        call_id,
        conversation_id,
        mut request,
        ..
    } = invocation;
    let spec = SessionKeySpec::from_request(&request);

    // Path 1: Resume a suspended ACP session waiting on client MCP tool results.
    if let Some(mut suspended) = sessions
        .take_suspended(&conversation_id, &spec, &request.history)
        .await
    {
        if suspended.connection.is_alive() {
            let results = trailing_tool_results(&request.history);
            for tool_result in &results {
                if let Some(reply) = suspended.pending_calls.remove(&tool_result.call_id) {
                    let _ = reply.send(tool_result_to_mcp(tool_result));
                }
            }
            // Any tool call the client omitted must still receive an error so
            // agy's HTTP request does not hang until timeout.
            for (_, reply) in suspended.pending_calls.drain() {
                let _ = reply.send(mcp_tool_reply("tool result was not provided", true));
            }
            if let Some(recorder) = &recorder {
                recorder
                    .request(
                        recorded_headers(&request.model.model_id, &suspended.session_id, "resume"),
                        &json!({
                            "sessionId": suspended.session_id,
                            "toolResults": results.len(),
                        }),
                    )
                    .await?;
            }
            emit(
                output,
                ModelEvent::Start {
                    model_call_id: call_id,
                },
            )
            .await?;
            return consume_turn(
                &sessions,
                ActiveTurn {
                    conversation_id,
                    connection: suspended.connection,
                    session_id: suspended.session_id,
                    spec: suspended.spec,
                    history_before_reply: request.history,
                    events_rx: suspended.events_rx,
                    tool_calls_rx: suspended.tool_calls_rx,
                    latest_context_used: suspended.latest_context_used,
                    mcp_guard: suspended._mcp_guard,
                },
                recorder,
                cancellation,
                output,
            )
            .await;
        } else {
            fail_waiters(
                suspended.pending_calls.into_values().collect(),
                "agent exited before tool results arrived",
            );
            suspended.connection.kill().await;
        }
    }

    // Path 2: Reuse an idle ACP session when `request.history` extends its
    // committed prefix with new user messages.
    let (connection, session_id, tool_calls_rx, mcp_guard, prompt) = if let Some((
        idle,
        prefix_len,
    )) =
        sessions.take_idle_prefix(&spec, &request.history).await
    {
        let prompt = render_messages(&request.history[prefix_len..])?;
        (
            idle.connection,
            idle.session_id,
            idle.tool_calls_rx,
            idle._mcp_guard,
            prompt,
        )
    } else {
        // Path 3: Start a fresh native ACP session (with client MCP server
        // whenever the request declares tools).
        let (tool_calls_tx, tool_calls_rx) = mpsc::unbounded_channel();
        let (mcp_servers, mcp_guard) = if !request.prompt.tools.is_empty() {
            let Some(server) = mcp.as_ref() else {
                return Err(Error::Provider(
                    "ACP MCP bridge is unavailable for tool-calling requests".into(),
                ));
            };
            let (config, guard) =
                serve_client_tools(server, &call_id, &request.prompt.tools, tool_calls_tx).await;
            (vec![config], Some(guard))
        } else {
            (Vec::new(), None)
        };
        let history = request.history;
        let handoff_dir = pool.handoff_dir().map(std::path::Path::to_owned);
        let archive_id = conversation_id.clone();
        let (history, prompt) = tokio::task::spawn_blocking(move || {
            let prompt =
                render_messages_with_handoff(&history, handoff_dir.as_deref(), Some(&archive_id));
            (history, prompt)
        })
        .await
        .map_err(|error| Error::Provider(format!("ACP replay renderer failed: {error}")))?;
        request.history = history;
        let prompt = prompt?;
        let connection = pool.spawn_connection().await?;
        let session_id =
            match setup_fresh_session(&connection, pool.cwd(), &request, &mcp_servers).await {
                Ok(id) => id,
                Err(error) => {
                    connection.kill().await;
                    return Err(error);
                }
            };
        (connection, session_id, tool_calls_rx, mcp_guard, prompt)
    };

    let params = json!({
        "sessionId": session_id,
        "prompt": prompt,
    });
    if let Some(recorder) = &recorder {
        recorder
            .request(
                recorded_headers(&request.model.model_id, &session_id, "prompt"),
                &params,
            )
            .await?;
    }
    emit(
        output,
        ModelEvent::Start {
            model_call_id: call_id,
        },
    )
    .await?;

    let events_rx = spawn_prompt_driver(connection.clone(), session_id.clone(), params);
    consume_turn(
        &sessions,
        ActiveTurn {
            conversation_id,
            connection,
            session_id,
            spec,
            history_before_reply: request.history,
            events_rx,
            tool_calls_rx,
            latest_context_used: None,
            mcp_guard,
        },
        recorder,
        cancellation,
        output,
    )
    .await
}

struct ActiveTurn {
    conversation_id: String,
    connection: AcpConnection,
    session_id: String,
    spec: SessionKeySpec,
    history_before_reply: Vec<ProjectedMessage>,
    events_rx: mpsc::UnboundedReceiver<PromptSignal>,
    tool_calls_rx: mpsc::UnboundedReceiver<PendingToolCall>,
    latest_context_used: Option<u64>,
    mcp_guard: Option<McpEndpointGuard>,
}

async fn consume_turn(
    sessions: &Arc<ProxySessions>,
    mut active: ActiveTurn,
    recorder: Option<CallRecorder>,
    cancellation: CancellationToken,
    output: &mpsc::Sender<Result<ModelEvent>>,
) -> Result<()> {
    let mut thinking_open = false;
    let mut text_open = false;
    let mut reply_text = String::new();
    let mut reply_thinking = String::new();

    loop {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                let _ = active
                    .connection
                    .notify("session/cancel", json!({"sessionId": active.session_id}))
                    .await;
                active.connection.kill().await;
                return Err(Error::Cancelled);
            }
            Some(first_call) = active.tool_calls_rx.recv() => {
                // Drain any text/thinking chunks queued right before the tool call.
                while let Ok(signal) = active.events_rx.try_recv() {
                    if let Some(finished) = handle_signal(
                        signal,
                        &recorder,
                        &mut thinking_open,
                        &mut text_open,
                        &mut reply_thinking,
                        &mut reply_text,
                        &mut active.latest_context_used,
                        output,
                    ).await? {
                        return finish_completed(
                            sessions,
                            active,
                            finished,
                            &mut thinking_open,
                            &mut text_open,
                            reply_text,
                            reply_thinking,
                            output,
                        ).await;
                    }
                }
                close_blocks(&mut thinking_open, &mut text_open, output).await?;

                // Coalesce parallel calls emitted together by the same model step.
                let mut batch = vec![first_call];
                let deadline = tokio::time::Instant::now() + TOOL_BATCH_WINDOW;
                while let Ok(Some(extra)) =
                    tokio::time::timeout_at(deadline, active.tool_calls_rx.recv()).await
                {
                    batch.push(extra);
                }

                let mut pending_calls = HashMap::with_capacity(batch.len());
                for (index, pending) in batch.into_iter().enumerate() {
                    let args_str = serde_json::to_string(&pending.arguments)
                        .unwrap_or_else(|_| "{}".into());
                    emit(
                        output,
                        ModelEvent::ToolCallStart {
                            index,
                            call_id: pending.call_id.clone(),
                            name: pending.name.clone(),
                        },
                    )
                    .await?;
                    emit(
                        output,
                        ModelEvent::ToolCallArgumentsDelta {
                            index,
                            delta: args_str,
                        },
                    )
                    .await?;
                    emit(output, ModelEvent::ToolCallEnd { index }).await?;
                    pending_calls.insert(pending.call_id, pending.reply);
                }

                let latest_context_used = active.latest_context_used;
                let (retired, retired_rx) = oneshot::channel();
                sessions
                    .put_suspended(SuspendedSession {
                        conversation_id: active.conversation_id,
                        _retired: retired,
                        connection: active.connection,
                        session_id: active.session_id,
                        spec: active.spec,
                        pending_calls,
                        events_rx: active.events_rx,
                        tool_calls_rx: active.tool_calls_rx,
                        latest_context_used,
                        _mcp_guard: active.mcp_guard,
                        last_used: Instant::now(),
                    }, cancellation.clone(), retired_rx)
                    .await;
                if let Some(used) = latest_context_used {
                    // Report live context occupancy between suspended tool
                    // rounds without double-counting billed prompt totals.
                    emit(
                        output,
                        ModelEvent::Usage(Usage {
                            context_input_tokens: Some(used),
                            ..Default::default()
                        }),
                    )
                    .await?;
                }
                emit(output, ModelEvent::Done(FinishReason::ToolUse)).await?;
                return Ok(());
            }
            signal = active.events_rx.recv() => {
                let Some(signal) = signal else {
                    active.connection.kill().await;
                    return Err(Error::Provider("agy prompt driver closed unexpectedly".into()));
                };
                if let Some(finished) = handle_signal(
                    signal,
                    &recorder,
                    &mut thinking_open,
                    &mut text_open,
                    &mut reply_thinking,
                    &mut reply_text,
                    &mut active.latest_context_used,
                    output,
                ).await? {
                    return finish_completed(
                        sessions,
                        active,
                        finished,
                        &mut thinking_open,
                        &mut text_open,
                        reply_text,
                        reply_thinking,
                        output,
                    ).await;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_signal(
    signal: PromptSignal,
    recorder: &Option<CallRecorder>,
    thinking_open: &mut bool,
    text_open: &mut bool,
    reply_thinking: &mut String,
    reply_text: &mut String,
    latest_context_used: &mut Option<u64>,
    output: &mpsc::Sender<Result<ModelEvent>>,
) -> Result<Option<Result<Value>>> {
    match signal {
        PromptSignal::RawNotification(value) => {
            if let Some(recorder) = recorder {
                recorder
                    .response_chunk(value.to_string().as_bytes())
                    .await?;
            }
            Ok(None)
        }
        PromptSignal::ThinkingDelta(delta) => {
            if !*thinking_open {
                *thinking_open = true;
                emit(output, ModelEvent::ThinkingStart).await?;
            }
            reply_thinking.push_str(&delta);
            emit(output, ModelEvent::ThinkingDelta(delta)).await?;
            Ok(None)
        }
        PromptSignal::TextDelta(delta) => {
            if *thinking_open {
                *thinking_open = false;
                emit(output, ModelEvent::ThinkingEnd).await?;
            }
            if !*text_open {
                *text_open = true;
                emit(output, ModelEvent::TextStart).await?;
            }
            reply_text.push_str(&delta);
            emit(output, ModelEvent::TextDelta(delta)).await?;
            Ok(None)
        }
        PromptSignal::ContextUsage(used) => {
            *latest_context_used = Some(used);
            Ok(None)
        }
        PromptSignal::Finished(result) => Ok(Some(result)),
    }
}

#[allow(clippy::too_many_arguments)]
async fn finish_completed(
    sessions: &Arc<ProxySessions>,
    mut active: ActiveTurn,
    finished: Result<Value>,
    thinking_open: &mut bool,
    text_open: &mut bool,
    reply_text: String,
    reply_thinking: String,
    output: &mpsc::Sender<Result<ModelEvent>>,
) -> Result<()> {
    let result = match finished {
        Ok(value) => value,
        Err(error) => {
            active.connection.kill().await;
            return Err(error);
        }
    };
    close_blocks(thinking_open, text_open, output).await?;
    let mut usage = result.get("usage").map(acp_usage);
    if let Some(used) = active.latest_context_used.filter(|used| *used > 0) {
        // `agy acp`'s `usage_update.used` reports the real context window
        // occupancy; `result.usage.inputTokens` only reports uncached tokens
        // on cached turns (or sums across internal tool steps).
        let entry = usage.get_or_insert_with(Usage::default);
        entry.context_input_tokens = Some(used);
    }
    if let Some(usage) = usage {
        emit(output, ModelEvent::Usage(usage)).await?;
    }
    let stop_reason = result.get("stopReason").and_then(Value::as_str);
    let reason = if stop_reason == Some("max_tokens") {
        FinishReason::Length
    } else {
        FinishReason::Stop
    };
    active.history_before_reply.push(ProjectedMessage {
        message_id: format!("acp-assistant-{}", uuid::Uuid::new_v4().simple()),
        role: Role::Assistant,
        content: ProjectedContent::Assistant {
            text: reply_text,
            thinking: reply_thinking,
            replay_state: None,
            calls: Vec::new(),
        },
    });
    sessions
        .put_idle(IdleSession {
            connection: active.connection,
            session_id: active.session_id,
            spec: active.spec,
            committed_history: active.history_before_reply,
            tool_calls_rx: active.tool_calls_rx,
            _mcp_guard: active.mcp_guard,
            last_used: Instant::now(),
        })
        .await;
    emit(output, ModelEvent::Done(reason)).await?;
    Ok(())
}

async fn close_blocks(
    thinking_open: &mut bool,
    text_open: &mut bool,
    output: &mpsc::Sender<Result<ModelEvent>>,
) -> Result<()> {
    if *thinking_open {
        *thinking_open = false;
        emit(output, ModelEvent::ThinkingEnd).await?;
    }
    if *text_open {
        *text_open = false;
        emit(output, ModelEvent::TextEnd).await?;
    }
    Ok(())
}

async fn emit(output: &mpsc::Sender<Result<ModelEvent>>, event: ModelEvent) -> Result<()> {
    output.send(Ok(event)).await.map_err(|_| Error::Cancelled)
}

/// Spawns a background task that drives `session/prompt` and forwards matching
/// `session/update` notifications into `PromptSignal`s. Running in a spawned
/// task lets `consume_turn` suspend and later resume the exact same prompt.
fn spawn_prompt_driver(
    connection: AcpConnection,
    session_id: String,
    params: Value,
) -> mpsc::UnboundedReceiver<PromptSignal> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut notifications = connection.notifications();
        let prompting = connection.request("session/prompt", params);
        let mut prompting = std::pin::pin!(prompting);
        let result = loop {
            tokio::select! {
                reason = connection.closed() => {
                    break Err(Error::Provider(format!("agy stopped mid-prompt: {reason}")));
                }
                result = &mut prompting => break result,
                notification = notifications.recv() => {
                    match notification {
                        Ok(value) => {
                            if !forward_notification(&value, &session_id, &tx) {
                                return;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(missed)) => {
                            tracing::warn!(missed, "agy proxy updates dropped by slow reader");
                        }
                        Err(broadcast::error::RecvError::Closed) => {}
                    }
                }
            }
        };
        while let Ok(value) = notifications.try_recv() {
            if !forward_notification(&value, &session_id, &tx) {
                return;
            }
        }
        let _ = tx.send(PromptSignal::Finished(result));
    });
    rx
}

fn forward_notification(
    notification: &Value,
    session_id: &str,
    tx: &mpsc::UnboundedSender<PromptSignal>,
) -> bool {
    if tx
        .send(PromptSignal::RawNotification(notification.clone()))
        .is_err()
    {
        return false;
    }
    if notification.get("method").and_then(Value::as_str) != Some("session/update") {
        return true;
    }
    let params = notification.get("params").unwrap_or(&Value::Null);
    if params.get("sessionId").and_then(Value::as_str) != Some(session_id) {
        return true;
    }
    let update = params.get("update").unwrap_or(&Value::Null);
    match update.get("sessionUpdate").and_then(Value::as_str) {
        Some("usage_update") => {
            if let Some(used) = update
                .get("used")
                .and_then(Value::as_u64)
                .filter(|used| *used > 0)
            {
                return tx.send(PromptSignal::ContextUsage(used)).is_ok();
            }
            true
        }
        Some("agent_thought_chunk") => {
            let text = update
                .get("content")
                .and_then(|content| content.get("text"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            if text.is_empty() {
                return true;
            }
            tx.send(PromptSignal::ThinkingDelta(text.to_owned()))
                .is_ok()
        }
        Some("agent_message_chunk") => {
            let text = update
                .get("content")
                .and_then(|content| content.get("text"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            if text.is_empty() {
                return true;
            }
            tx.send(PromptSignal::TextDelta(text.to_owned())).is_ok()
        }
        _ => true,
    }
}

async fn setup_fresh_session(
    connection: &AcpConnection,
    cwd: &std::path::Path,
    request: &ModelRequest,
    mcp_servers: &[Value],
) -> Result<String> {
    tokio::time::timeout(SETUP_TIMEOUT, connection.ensure_initialized())
        .await
        .map_err(|_| Error::Provider("agy initialize timed out".into()))??;

    let mut params = json!({
        "cwd": cwd.to_string_lossy(),
        "mcpServers": mcp_servers,
    });
    let append = session_system_append(&request.prompt.instructions, !mcp_servers.is_empty());
    if let Some(append) = append {
        params["_meta"] = json!({
            "antigravity": {
                "systemPrompt": {"append": append},
            }
        });
    }
    let session = tokio::time::timeout(SETUP_TIMEOUT, connection.request("session/new", params))
        .await
        .map_err(|_| Error::Provider("agy session/new timed out".into()))??;
    let mut options = session.get("configOptions").cloned();
    let session_id = session
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Provider("agy session/new returned no sessionId".into()))?
        .to_owned();
    if let Some(fresh) = tokio::time::timeout(
        SETUP_TIMEOUT,
        set_option(connection, &session_id, "model", &request.model.model_id),
    )
    .await
    .map_err(|_| Error::Provider("agy set_config_option(model) timed out".into()))??
    {
        options = Some(fresh);
    }
    if let Some(effort) = &request.model.reasoning.effort {
        if options_support(options.as_ref(), "thought_level", effort) {
            tokio::time::timeout(
                SETUP_TIMEOUT,
                set_option(connection, &session_id, "thought_level", effort),
            )
            .await
            .map_err(|_| {
                Error::Provider("agy set_config_option(thought_level) timed out".into())
            })??;
        }
    }
    Ok(session_id)
}

fn session_system_append(instructions: &str, has_client_tools: bool) -> Option<String> {
    const CLIENT_TOOLS_GUIDANCE: &str = "When external tools are needed, call the provided `client` MCP tools. For `client` tool calls, use paths from the user's `<user_info>` Workspace Path or relative paths within that workspace.";
    let trimmed = instructions.trim();
    match (trimmed.is_empty(), has_client_tools) {
        (true, false) => None,
        (false, false) => Some(trimmed.to_owned()),
        (true, true) => Some(CLIENT_TOOLS_GUIDANCE.into()),
        (false, true) => Some(format!("{trimmed}\n\n{CLIENT_TOOLS_GUIDANCE}")),
    }
}

/// Registers the client's `ToolDefinition`s on the local loopback MCP server.
async fn serve_client_tools(
    server: &AcpMcpServer,
    call_id: &str,
    tools: &[ToolDefinition],
    calls_tx: mpsc::UnboundedSender<PendingToolCall>,
) -> (Value, McpEndpointGuard) {
    let mut mcp_tools = Vec::with_capacity(tools.len());
    let mut name_map = HashMap::<String, String>::with_capacity(tools.len());
    for tool in tools {
        let mut mcp_name = sanitize_mcp_name(&tool.name);
        if name_map.contains_key(&mcp_name) {
            let mut suffix = 2usize;
            while name_map.contains_key(&format!("{mcp_name}_{suffix}")) {
                suffix += 1;
            }
            mcp_name = format!("{mcp_name}_{suffix}");
        }
        name_map.insert(mcp_name.clone(), tool.name.clone());
        let schema = if tool.parameters.is_object() {
            tool.parameters.clone()
        } else {
            json!({"type": "object"})
        };
        mcp_tools.push(json!({
            "name": mcp_name,
            "description": tool.description,
            "inputSchema": schema,
        }));
    }
    let mcp_tools = Arc::new(mcp_tools);
    let name_map = Arc::new(name_map);
    let key = format!("client-{}-{}", call_id, uuid::Uuid::new_v4().simple());
    server
        .serve(key, SERVER_NAME, move |message| {
            let mcp_tools = mcp_tools.clone();
            let name_map = name_map.clone();
            let calls_tx = calls_tx.clone();
            async move {
                match message.get("method").and_then(Value::as_str)? {
                    "tools/list" => Some(json!({"tools": *mcp_tools})),
                    "tools/call" => {
                        let params = message.get("params").cloned().unwrap_or(Value::Null);
                        let mcp_name = params
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let Some(original_name) = name_map.get(mcp_name).cloned() else {
                            return Some(mcp_tool_reply(
                                &format!("unknown tool: {mcp_name}"),
                                true,
                            ));
                        };
                        let arguments = params
                            .get("arguments")
                            .cloned()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({}));
                        let (reply_tx, reply_rx) = oneshot::channel();
                        let tool_call_id = format!("call_acp_{}", uuid::Uuid::new_v4().simple());
                        if calls_tx
                            .send(PendingToolCall {
                                call_id: tool_call_id,
                                name: original_name,
                                arguments,
                                reply: reply_tx,
                            })
                            .is_err()
                        {
                            return Some(mcp_tool_reply("client session ended", true));
                        }
                        match tokio::time::timeout(SESSION_TTL, reply_rx).await {
                            Ok(Ok(answer)) => Some(answer),
                            Ok(Err(_)) => Some(mcp_tool_reply("tool call cancelled", true)),
                            Err(_) => Some(mcp_tool_reply(
                                "timed out waiting for client tool result",
                                true,
                            )),
                        }
                    }
                    _ => None,
                }
            }
            .boxed()
        })
        .await
}

fn sanitize_mcp_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "tool".into()
    } else {
        cleaned
    }
}

fn mcp_tool_reply(text: &str, is_error: bool) -> Value {
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": is_error,
    })
}

fn tool_result_to_mcp(result: &ToolResultContent) -> Value {
    let mut content = Vec::new();
    if !result.content.is_empty() {
        content.push(json!({"type": "text", "text": result.content}));
    }
    for part in &result.provider_parts {
        match part {
            ContentPart::Text { text } if !text.is_empty() => {
                content.push(json!({"type": "text", "text": text}));
            }
            ContentPart::Image { mime_type, data } => {
                content.push(json!({
                    "type": "image",
                    "mimeType": mime_type,
                    "data": STANDARD.encode(data),
                }));
            }
            _ => {}
        }
    }
    if content.is_empty() {
        content.push(json!({"type": "text", "text": ""}));
    }
    json!({
        "content": content,
        "isError": result.is_error,
    })
}

/// Renders one or more `ProjectedMessage`s into ACP `session/prompt` content
/// blocks. Single plain user turns are sent verbatim (text + images) so they
/// look identical to typing in the official Antigravity CLI.
pub(crate) fn render_messages(messages: &[ProjectedMessage]) -> Result<Vec<Value>> {
    render_messages_with_handoff(messages, None, None)
}

/// Renders `messages` into ACP `session/prompt` content blocks within
/// `ACP_MAX_PROMPT_BYTES`, omitting stale images from earlier turns and saving a
/// lossless Markdown transcript into `handoff_dir` when replay compaction drops
/// or trims older history.
pub(crate) fn render_messages_with_handoff(
    messages: &[ProjectedMessage],
    handoff_dir: Option<&std::path::Path>,
    conversation_id: Option<&str>,
) -> Result<Vec<Value>> {
    if let [single] = messages {
        if single.role == Role::User {
            if let ProjectedContent::Parts(parts) = &single.content {
                let mut blocks = parts_to_blocks(parts);
                if text_blocks_bytes(&blocks) > ACP_MAX_PROMPT_BYTES {
                    archive_proxy_history(handoff_dir, conversation_id, messages);
                    cap_text_blocks_preserving_tail(
                        &mut blocks,
                        ACP_MAX_PROMPT_BYTES - TRUNCATED_HISTORY.len(),
                    );
                    blocks.insert(0, json!({"type":"text","text":TRUNCATED_HISTORY}));
                }
                if !blocks.is_empty() {
                    return Ok(blocks);
                }
            }
        }
    }

    let last_user_idx = messages.iter().rposition(|msg| {
        msg.role == Role::User && matches!(msg.content, ProjectedContent::Parts(_))
    });
    let include_images_from = last_user_idx.unwrap_or(0);

    let verbatim = render_verbatim_slice(messages, messages.len() > 1, include_images_from);
    if verbatim.is_empty() {
        return Err(Error::Protocol("ACP prompt has no content".into()));
    }
    if text_blocks_bytes(&verbatim) <= ACP_MAX_PROMPT_BYTES {
        return Ok(verbatim);
    }

    archive_proxy_history(handoff_dir, conversation_id, messages);
    render_budgeted_blocks(messages, include_images_from, TRUNCATED_HISTORY)
}

fn render_verbatim_slice(
    messages: &[ProjectedMessage],
    label_parts: bool,
    include_images_from: usize,
) -> Vec<Value> {
    let mut blocks = Vec::new();
    let mut text = String::new();
    let mut images = ImageBudget::default();
    for (idx, message) in messages.iter().enumerate() {
        let include_images = idx >= include_images_from;
        append_projected_message(
            &mut blocks,
            &mut text,
            message,
            label_parts,
            include_images,
            &mut images,
        );
    }
    flush_text_block(&mut blocks, &mut text);
    blocks
}

fn append_projected_message(
    blocks: &mut Vec<Value>,
    text: &mut String,
    message: &ProjectedMessage,
    label_parts: bool,
    include_images: bool,
    images: &mut ImageBudget,
) {
    match &message.content {
        ProjectedContent::Parts(parts) => {
            if label_parts {
                text.push_str(&format!("[{}]\n", role_label(&message.role)));
            }
            for part in parts {
                match part {
                    ContentPart::Text { text: part } => {
                        text.push_str(part);
                        text.push('\n');
                    }
                    ContentPart::Image { mime_type, data } => {
                        if !include_images {
                            text.push_str("[earlier image omitted]\n");
                        } else if let Some(block) = images.encode(mime_type, data) {
                            flush_text_block(blocks, text);
                            blocks.push(block);
                        } else {
                            text.push_str("[image omitted to fit ACP attachment limit]\n");
                        }
                    }
                    ContentPart::Media { filename, .. } => {
                        let label = filename.as_deref().unwrap_or("attachment");
                        text.push_str(&format!("[media attachment omitted: {label}]\n"));
                    }
                }
            }
        }
        ProjectedContent::Assistant {
            text: reply, calls, ..
        } => {
            text.push_str("[Assistant]\n");
            if !reply.is_empty() {
                text.push_str(reply);
                text.push('\n');
            }
            for call in calls {
                text.push_str(&format!(
                    "[Tool call {} ({}): {}]\n",
                    call.name,
                    call.call_id,
                    serde_json::to_string(&call.arguments).unwrap_or_default()
                ));
            }
        }
        ProjectedContent::ToolResult(result) => {
            text.push_str(&format!(
                "[Tool result {} ({}) error={}]: {}\n",
                result.name, result.call_id, result.is_error, result.content
            ));
            for part in &result.provider_parts {
                match part {
                    ContentPart::Text { text: part } => {
                        text.push_str(part);
                        text.push('\n');
                    }
                    ContentPart::Image { mime_type, data } => {
                        if !include_images {
                            text.push_str("[earlier image omitted]\n");
                        } else if let Some(block) = images.encode(mime_type, data) {
                            flush_text_block(blocks, text);
                            blocks.push(block);
                        } else {
                            text.push_str("[image omitted to fit ACP attachment limit]\n");
                        }
                    }
                    ContentPart::Media { filename, .. } => {
                        let label = filename.as_deref().unwrap_or("attachment");
                        text.push_str(&format!("[media attachment omitted: {label}]\n"));
                    }
                }
            }
        }
    }
}

struct CompactMessage {
    text: String,
    had_image: bool,
    atomic_tool_round: bool,
    message_count: usize,
}

fn render_budgeted_blocks(
    messages: &[ProjectedMessage],
    tail_start: usize,
    export_note: &str,
) -> Result<Vec<Value>> {
    // Always pin the trailing turn verbatim so `<user_query>` and its own
    // screenshots are preserved even when the prior conversation is huge.
    let mut tail_blocks = render_verbatim_slice(&messages[tail_start..], messages.len() > 1, 0);
    let prefix = &messages[..tail_start];
    let is_context = |m: &ProjectedMessage| m.message_id.starts_with("request-context:");
    let mut header_text = String::new();
    for message in [
        prefix.iter().rfind(|m| is_context(m)),
        prefix
            .iter()
            .rfind(|m| message_contains_conversation_summary(m)),
    ]
    .into_iter()
    .flatten()
    {
        let rendered = render_compact_message(message, true);
        header_text.push_str(&truncate_head_tail_bytes(
            &rendered.text,
            MAX_SUMMARY_HEADER_BYTES,
        ));
    }
    cap_text_blocks_preserving_tail(
        &mut tail_blocks,
        ACP_MAX_PROMPT_BYTES - header_text.len() - export_note.len() - 1024,
    );
    let tail_bytes = text_blocks_bytes(&tail_blocks);
    let mut prefix_items = Vec::new();
    for (abs_idx, msg) in prefix.iter().enumerate() {
        if is_context(msg) || message_contains_conversation_summary(msg) {
            continue;
        }
        let is_recent = tail_start.saturating_sub(abs_idx) <= RECENT_FULL_MESSAGES;
        let item = render_compact_message(msg, is_recent);
        if matches!(msg.content, ProjectedContent::ToolResult(_)) {
            if let Some(round) = prefix_items
                .last_mut()
                .filter(|round: &&mut CompactMessage| round.atomic_tool_round)
            {
                round.text.push_str(&item.text);
                round.had_image |= item.had_image;
                round.message_count += 1;
            }
        } else {
            prefix_items.push(item);
        }
    }

    let base_budget = ACP_MAX_PROMPT_BYTES
        .saturating_sub(tail_bytes)
        .saturating_sub(header_text.len() + export_note.len());
    let any_prefix_image = prefix_items.iter().any(|item| item.had_image);
    let total_prefix_bytes: usize = prefix_items.iter().map(|item| item.text.len()).sum();

    let (kept_texts, notice) = if total_prefix_bytes <= base_budget {
        let texts: Vec<String> = prefix_items.into_iter().map(|item| item.text).collect();
        (texts, String::new())
    } else {
        let max_notice = format_omission_notice(prefix.len(), any_prefix_image);
        let pack_budget = base_budget.saturating_sub(max_notice.len());
        let mut kept_indices = Vec::new();
        let mut kept_rev = Vec::new();
        let mut used = 0usize;
        for (idx, item) in prefix_items.iter().enumerate().rev() {
            if used + item.text.len() <= pack_budget {
                used += item.text.len();
                kept_rev.push(item.text.clone());
                kept_indices.push(idx);
            } else if kept_rev.is_empty() && !item.atomic_tool_round && pack_budget >= 512 {
                let trimmed = truncate_head_tail_bytes(&item.text, pack_budget);
                kept_rev.push(trimmed);
                kept_indices.push(idx);
                break;
            } else {
                break;
            }
        }
        kept_rev.reverse();
        let first_kept = kept_indices.into_iter().min().unwrap_or(prefix_items.len());
        let omitted_count = prefix_items[..first_kept]
            .iter()
            .map(|item| item.message_count)
            .sum();
        let omitted_image = prefix_items[..first_kept].iter().any(|item| item.had_image);
        let kept_already_has_image_marker = kept_rev
            .iter()
            .any(|text| text.contains("[earlier image omitted]"));
        let notice = if omitted_count > 0 {
            format_omission_notice(
                omitted_count,
                omitted_image && !kept_already_has_image_marker,
            )
        } else {
            String::new()
        };
        (kept_rev, notice)
    };

    let mut kept_texts = kept_texts;
    let notice = if notice.len() > base_budget {
        String::new()
    } else {
        notice
    };
    let max_kept_bytes = base_budget.saturating_sub(notice.len());
    let mut kept_bytes: usize = kept_texts.iter().map(String::len).sum();
    if kept_bytes > max_kept_bytes {
        let mut dropped = 0usize;
        while kept_bytes > max_kept_bytes && dropped < kept_texts.len() {
            kept_bytes = kept_bytes.saturating_sub(kept_texts[dropped].len());
            dropped += 1;
        }
        if dropped > 0 {
            kept_texts.drain(..dropped);
        }
    }

    let mut blocks = Vec::new();
    let mut pending_text = String::new();
    if !header_text.is_empty() {
        pending_text.push_str(&header_text);
    }
    pending_text.push_str(export_note);
    if !notice.is_empty() {
        pending_text.push_str(&notice);
    }
    for item in kept_texts {
        pending_text.push_str(&item);
    }
    for block in tail_blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    pending_text.push_str(text);
                }
            }
            _ => {
                flush_text_block(&mut blocks, &mut pending_text);
                blocks.push(block);
            }
        }
    }
    flush_text_block(&mut blocks, &mut pending_text);

    if blocks.is_empty() {
        return Err(Error::Protocol("ACP prompt has no content".into()));
    }
    Ok(blocks)
}

fn render_compact_message(message: &ProjectedMessage, is_recent: bool) -> CompactMessage {
    let mut text = String::new();
    let mut had_image = false;
    let text_char_limit = if is_recent {
        usize::MAX
    } else {
        OLD_TEXT_PART_MAX_CHARS
    };
    let tool_result_char_limit = if is_recent {
        RECENT_TOOL_RESULT_MAX_CHARS
    } else {
        OLD_TOOL_RESULT_MAX_CHARS
    };

    match &message.content {
        ProjectedContent::Parts(parts) => {
            text.push_str(&format!("[{}]\n", role_label(&message.role)));
            for part in parts {
                match part {
                    ContentPart::Text { text: chunk } => {
                        let (formatted, _) = truncate_head_tail_chars(chunk, text_char_limit);

                        text.push_str(&formatted);
                        text.push('\n');
                    }
                    ContentPart::Image { .. } => {
                        had_image = true;
                        text.push_str("[earlier image omitted]\n");
                    }
                    ContentPart::Media { filename, .. } => {
                        let label = filename.as_deref().unwrap_or("attachment");
                        text.push_str(&format!("[media attachment omitted: {label}]\n"));
                    }
                }
            }
        }
        ProjectedContent::Assistant {
            text: reply, calls, ..
        } => {
            text.push_str("[Assistant]\n");
            if !reply.is_empty() {
                let (formatted, _) = truncate_head_tail_chars(reply, text_char_limit);

                text.push_str(&formatted);
                text.push('\n');
            }
            for call in calls {
                let raw_args = serde_json::to_string(&call.arguments).unwrap_or_default();
                let (args, _) = if is_recent {
                    (raw_args, false)
                } else {
                    truncate_chars_with_ellipsis(&raw_args, OLD_TOOL_ARGS_MAX_CHARS)
                };

                text.push_str(&format!(
                    "[Tool call {} ({}): {}]\n",
                    call.name, call.call_id, args
                ));
            }
        }
        ProjectedContent::ToolResult(result) => {
            let (content, _) = truncate_head_tail_chars(&result.content, tool_result_char_limit);

            text.push_str(&format!(
                "[Tool result {} ({}) error={}]: {}\n",
                result.name, result.call_id, result.is_error, content
            ));
            for part in &result.provider_parts {
                match part {
                    ContentPart::Text { text: chunk } => {
                        let (formatted, _) =
                            truncate_head_tail_chars(chunk, tool_result_char_limit);

                        text.push_str(&formatted);
                        text.push('\n');
                    }
                    ContentPart::Image { .. } => {
                        had_image = true;
                        text.push_str("[earlier image omitted]\n");
                    }
                    ContentPart::Media { filename, .. } => {
                        let label = filename.as_deref().unwrap_or("attachment");
                        text.push_str(&format!("[media attachment omitted: {label}]\n"));
                    }
                }
            }
        }
    }

    CompactMessage {
        text,
        had_image,
        atomic_tool_round: matches!(&message.content, ProjectedContent::Assistant { calls, .. } if !calls.is_empty()),
        message_count: 1,
    }
}

fn format_omission_notice(omitted: usize, include_image_note: bool) -> String {
    let mut note = format!(
        "[Earlier conversation history omitted ({omitted} messages) to stay under ACP prompt limit"
    );
    if include_image_note {
        note.push_str("; [earlier image omitted]");
    }
    note.push_str("]\n");
    note
}

fn message_contains_conversation_summary(message: &ProjectedMessage) -> bool {
    let ProjectedContent::Parts(parts) = &message.content else {
        return false;
    };
    parts.iter().any(|part| match part {
        ContentPart::Text { text } => {
            message.role == Role::User
                && text.trim().starts_with("<conversation_summary>")
                && text.trim().ends_with("</conversation_summary>")
        }
        ContentPart::Image { .. } | ContentPart::Media { .. } => false,
    })
}

fn archive_proxy_history(
    dir: Option<&std::path::Path>,
    conversation_id: Option<&str>,
    messages: &[ProjectedMessage],
) {
    if let Some(dir) = dir {
        if let Err(error) = write_proxy_transcript(dir, messages) {
            tracing::warn!(?conversation_id, %error, "failed to archive truncated ACP proxy replay");
        }
    }
}

fn write_proxy_transcript(
    handoff_dir: &std::path::Path,
    messages: &[ProjectedMessage],
) -> Result<()> {
    let mut sections = Vec::new();
    for (idx, message) in messages.iter().enumerate() {
        let turn = idx + 1;
        match &message.content {
            ProjectedContent::Parts(parts) => {
                let mut body = Vec::new();
                for part in parts {
                    match part {
                        ContentPart::Text { text } => {
                            body.push(text.to_owned());
                        }
                        ContentPart::Image { mime_type, data } => body.push(format!(
                            "![Image](data:{mime_type};base64,{})",
                            STANDARD.encode(data)
                        )),
                        ContentPart::Media { filename, .. } => {
                            let label = filename.as_deref().unwrap_or("attachment");
                            body.push(format!("[media attachment omitted: {label}]"));
                        }
                    }
                }
                if !body.is_empty() {
                    sections.push(format!(
                        "## [{turn}] {}\n\n{}",
                        role_label(&message.role),
                        body.join("\n\n")
                    ));
                }
            }
            ProjectedContent::Assistant { text, calls, .. } => {
                let mut body = Vec::new();
                if !text.trim().is_empty() {
                    body.push(text.to_owned());
                }
                for call in calls {
                    let args = serde_json::to_string_pretty(&call.arguments)
                        .unwrap_or_else(|_| "{}".to_owned());
                    body.push(format!(
                        "### Tool Call: {} ({})\n```json\n{}\n```",
                        call.name, call.call_id, args
                    ));
                }
                if !body.is_empty() {
                    sections.push(format!("## [{turn}] Assistant\n\n{}", body.join("\n\n")));
                }
            }
            ProjectedContent::ToolResult(result) => {
                let flag = if result.is_error { " [ERROR]" } else { "" };
                let mut body = format!(
                    "### Tool Result {} ({}){}\n{}",
                    result.name, result.call_id, flag, result.content
                );
                for part in &result.provider_parts {
                    match part {
                        ContentPart::Text { text } => {
                            body.push_str("\n\n");
                            body.push_str(text);
                        }
                        ContentPart::Image { mime_type, data } => body.push_str(&format!(
                            "\n\n![Image](data:{mime_type};base64,{})",
                            STANDARD.encode(data)
                        )),
                        ContentPart::Media { filename, .. } => {
                            let label = filename.as_deref().unwrap_or("attachment");
                            body.push_str(&format!("\n\n[media attachment omitted: {label}]"));
                        }
                    }
                }
                sections.push(body);
            }
        }
    }
    std::fs::create_dir_all(handoff_dir)?;
    // Retain only the latest diagnostic export; concurrent renders replace it
    // atomically and no request depends on the archive being available.
    let target = handoff_dir.join("latest-proxy-replay.md");
    let temp = handoff_dir.join(format!(".latest-proxy-replay.{}.tmp", uuid::Uuid::new_v4()));
    let content = format!(
        "# ACP Proxy Replay (local diagnostic archive)\n\n{}\n",
        sections.join("\n\n---\n\n")
    );
    std::fs::write(&temp, content)?;
    if let Err(error) = std::fs::rename(&temp, &target) {
        let _ = std::fs::remove_file(&temp);
        return Err(error.into());
    }
    Ok(())
}

fn cap_text_blocks_preserving_tail(blocks: &mut Vec<Value>, max_bytes: usize) {
    let total = text_blocks_bytes(blocks);
    if total <= max_bytes {
        return;
    }
    const GAP: &str = "\n...[truncated]...\n";
    let head = max_bytes.saturating_sub(GAP.len()) * 3 / 10;
    let tail = total - max_bytes.saturating_sub(GAP.len() + head);
    let mut offset = 0;
    let mut gap = Some(GAP);
    blocks.retain_mut(|block| {
        let Some(text) = block.get("text").and_then(Value::as_str) else {
            return true;
        };
        let start = offset;
        offset += text.len();
        if offset <= head || start >= tail {
            return true;
        }
        let first = floor_char_boundary(text, head.saturating_sub(start).min(text.len()));
        let last = ceil_char_boundary(text, tail.saturating_sub(start).min(text.len()));
        let kept = format!(
            "{}{}{}",
            &text[..first],
            gap.take().unwrap_or(""),
            &text[last..]
        );
        if kept.is_empty() {
            return false;
        }
        block["text"] = Value::String(kept);
        true
    });
}

fn text_blocks_bytes(blocks: &[Value]) -> usize {
    blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .map(str::len)
        .sum()
}

fn truncate_head_tail_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    const GAP: &str = "\n...[truncated]...\n";
    if max_bytes <= GAP.len() {
        return text[..floor_char_boundary(text, max_bytes)].to_owned();
    }
    let avail = max_bytes - GAP.len();
    let head_budget = (avail * 3) / 10;
    let tail_budget = avail - head_budget;
    let head_end = floor_char_boundary(text, head_budget);
    let tail_start = ceil_char_boundary(text, text.len().saturating_sub(tail_budget));
    format!("{}{GAP}{}", &text[..head_end], &text[tail_start..])
}

fn truncate_head_tail_chars(text: &str, max_chars: usize) -> (String, bool) {
    let count = text.chars().count();
    if count <= max_chars {
        return (text.to_owned(), false);
    }
    const GAP: &str = "\n…[truncated]…\n";
    let gap_chars = GAP.chars().count();
    if max_chars <= gap_chars + 4 {
        let kept: String = text.chars().take(max_chars).collect();
        return (kept, true);
    }
    let avail = max_chars - gap_chars;
    let head_chars = (avail * 4) / 10;
    let tail_chars = avail - head_chars;
    let head: String = text.chars().take(head_chars).collect();
    let tail_rev: String = text.chars().rev().take(tail_chars).collect();
    let tail: String = tail_rev.chars().rev().collect();
    (format!("{head}{GAP}{tail}"), true)
}

fn truncate_chars_with_ellipsis(text: &str, max_chars: usize) -> (String, bool) {
    let mut chars = text.chars();
    let kept: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        (format!("{kept}…"), true)
    } else {
        (kept, false)
    }
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

fn role_label(role: &Role) -> &'static str {
    match role {
        Role::System => "System",
        Role::User => "User",
        Role::Assistant => "Assistant",
        Role::Tool => "Tool",
    }
}

fn flush_text_block(blocks: &mut Vec<Value>, text: &mut String) {
    if !text.is_empty() {
        blocks.push(json!({"type": "text", "text": std::mem::take(text)}));
    }
}

#[derive(Default)]
struct ImageBudget {
    count: usize,
    bytes: usize,
}

impl ImageBudget {
    fn encode(&mut self, mime_type: &str, data: &[u8]) -> Option<Value> {
        let bytes = data.len().div_ceil(3).saturating_mul(4);
        if self.count >= MAX_INLINE_IMAGES || bytes > MAX_INLINE_IMAGE_BYTES - self.bytes {
            return None;
        }
        self.count += 1;
        self.bytes += bytes;
        Some(image_block(mime_type, data))
    }
}

fn image_block(mime_type: &str, data: &[u8]) -> Value {
    json!({
        "type": "image",
        "mimeType": mime_type,
        "data": STANDARD.encode(data),
    })
}

fn parts_to_blocks(parts: &[ContentPart]) -> Vec<Value> {
    let mut blocks = Vec::new();
    let mut images = ImageBudget::default();
    for part in parts {
        match part {
            ContentPart::Text { text } if !text.is_empty() => {
                blocks.push(json!({"type": "text", "text": text}));
            }
            ContentPart::Image { mime_type, data } => {
                blocks.push(images.encode(mime_type, data).unwrap_or_else(
                    || json!({"type":"text", "text":"[image omitted to fit ACP attachment limit]"}),
                ));
            }
            _ => {}
        }
    }
    blocks
}

fn trailing_tool_results(history: &[ProjectedMessage]) -> Vec<&ToolResultContent> {
    let mut results = Vec::new();
    for message in history.iter().rev() {
        match &message.content {
            ProjectedContent::ToolResult(result) => results.push(result),
            _ => break,
        }
    }
    results.reverse();
    results
}

/// Checks whether `committed` matches the prefix of `incoming` (ignoring
/// regenerated `message_id` / `thinking` / `replay_state` from stateless HTTP
/// clients), and that the appended suffix is non-empty and contains only user/
/// system messages (no unpaired `ToolResult`).
pub(crate) fn matching_user_suffix(
    committed: &[ProjectedMessage],
    incoming: &[ProjectedMessage],
) -> Option<usize> {
    if committed.is_empty() || incoming.len() <= committed.len() {
        return None;
    }
    for (left, right) in committed.iter().zip(incoming.iter()) {
        if !same_projected_message(left, right) {
            return None;
        }
    }
    let suffix = &incoming[committed.len()..];
    if suffix
        .iter()
        .all(|msg| matches!(msg.content, ProjectedContent::Parts(_)) && msg.role != Role::Assistant)
    {
        Some(committed.len())
    } else {
        None
    }
}

fn same_projected_message(left: &ProjectedMessage, right: &ProjectedMessage) -> bool {
    if left.role != right.role {
        return false;
    }
    match (&left.content, &right.content) {
        (ProjectedContent::Parts(a), ProjectedContent::Parts(b)) => a == b,
        (
            ProjectedContent::Assistant {
                text: ta,
                calls: ca,
                ..
            },
            ProjectedContent::Assistant {
                text: tb,
                calls: cb,
                ..
            },
        ) => ta == tb && ca == cb,
        (ProjectedContent::ToolResult(a), ProjectedContent::ToolResult(b)) => {
            a.call_id == b.call_id && a.content == b.content && a.is_error == b.is_error
        }
        _ => false,
    }
}

fn recorded_headers(model_id: &str, session_id: &str, phase: &str) -> Value {
    json!({
        "x-acp-transport": "stdio-jsonrpc",
        "x-acp-method": "session/prompt",
        "x-acp-phase": phase,
        "x-acp-session": session_id,
        "x-acp-model": model_id,
    })
}
