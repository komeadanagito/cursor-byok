//! Adapts the `Provider` trait onto stateful native `agy acp` proxy sessions.
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

use crate::{
    model::{ModelInvocation, Usage},
    provider::{CallRecorder, Provider, ProviderStream},
    Result,
};

use super::{connection::AcpConnection, pool::AcpPool};

/// Bridges BYOK `/byok/v1/*` (OpenAI / Anthropic) and non-native Cursor turns
/// onto live `agy acp` sessions with native MCP tool calling and prefix reuse.
pub(crate) struct AcpProvider {
    pool: Arc<AcpPool>,
    mcp: Option<super::AcpMcpServer>,
    recorder: Option<CallRecorder>,
}

impl AcpProvider {
    pub(crate) fn new(pool: Arc<AcpPool>, mcp: Option<super::AcpMcpServer>) -> Self {
        Self {
            pool,
            mcp,
            recorder: None,
        }
    }

    pub(crate) fn with_recorder(mut self, recorder: Option<CallRecorder>) -> Self {
        self.recorder = recorder;
        self
    }
}

impl Provider for AcpProvider {
    fn stream(
        &self,
        invocation: ModelInvocation,
        cancellation: CancellationToken,
    ) -> ProviderStream {
        let pool = self.pool.clone();
        let mcp = self.mcp.clone();
        let recorder = self.recorder.clone();
        let (tx, rx) = mpsc::channel(128);
        tokio::spawn(super::proxy::run_invocation(
            pool,
            mcp,
            recorder,
            invocation,
            cancellation,
            tx,
        ));
        Box::pin(ReceiverStream::new(rx))
    }
}

/// `session/new` used for catalog discovery on the sandbox directory.
pub(crate) async fn session_new(
    connection: &AcpConnection,
    cwd: &str,
    system_append: &str,
) -> Result<Value> {
    let mut params = json!({
        "cwd": cwd,
        "mcpServers": [],
    });
    if !system_append.trim().is_empty() {
        params["_meta"] = json!({
            "antigravity": {
                "systemPrompt": {"append": system_append},
            },
        });
    }
    connection.request("session/new", params).await
}

/// `session/set_config_option`, returning the fresh `configOptions` array when
/// the agent reports one (its `options` lists are how thought levels are read).
pub(crate) async fn set_option(
    connection: &AcpConnection,
    session_id: &str,
    config: &str,
    value: &str,
) -> Result<Option<Value>> {
    let result = connection
        .request(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": config, "value": value}),
        )
        .await?;
    Ok(result.get("configOptions").cloned())
}

/// Whether `configOptions` lists `value` under the option `id`.
pub(crate) fn options_support(options: Option<&Value>, id: &str, value: &str) -> bool {
    options
        .and_then(|options| find_option(options, id))
        .and_then(|option| option.get("options"))
        .and_then(Value::as_array)
        .is_some_and(|entries| {
            entries
                .iter()
                .any(|entry| entry.get("value").and_then(Value::as_str) == Some(value))
        })
}

/// The `configOptions` entry with `id`: `{"id": "model", "options": [{"value","name"}]}`.
pub(crate) fn find_option<'a>(options: &'a Value, id: &str) -> Option<&'a Value> {
    options
        .as_array()?
        .iter()
        .find(|option| option.get("id").and_then(Value::as_str) == Some(id))
}

pub(crate) fn acp_usage(usage: &Value) -> Usage {
    let input_tokens = usage.get("inputTokens").and_then(Value::as_u64);
    let cache_read_tokens = usage.get("cachedReadTokens").and_then(Value::as_u64);
    let cache_write_tokens = usage.get("cachedWriteTokens").and_then(Value::as_u64);
    // ACP reports fresh input separately from cached tokens (like Anthropic),
    // so full prompt context includes all three parts.
    let context_input_tokens =
        if input_tokens.is_some() || cache_read_tokens.is_some() || cache_write_tokens.is_some() {
            Some(
                input_tokens
                    .unwrap_or(0)
                    .saturating_add(cache_read_tokens.unwrap_or(0))
                    .saturating_add(cache_write_tokens.unwrap_or(0)),
            )
        } else {
            None
        };
    Usage {
        input_tokens,
        context_input_tokens,
        output_tokens: usage.get("outputTokens").and_then(Value::as_u64),
        total_tokens: usage.get("totalTokens").and_then(Value::as_u64),
        cache_read_tokens,
        cache_write_tokens,
        reasoning_tokens: usage.get("thoughtTokens").and_then(Value::as_u64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acp_usage_counts_cached_tokens_in_context_input_tokens() {
        let usage = acp_usage(&serde_json::json!({
            "inputTokens": 89_831,
            "cachedReadTokens": 457_104,
            "cachedWriteTokens": 0,
            "outputTokens": 6_263,
            "totalTokens": 553_198,
            "thoughtTokens": 4_985,
        }));
        assert_eq!(usage.input_tokens, Some(89_831));
        assert_eq!(usage.cache_read_tokens, Some(457_104));
        assert_eq!(usage.context_input_tokens, Some(546_935));
    }
}
