//! A loopback Streamable-HTTP MCP server that agents reach through the
//! `mcpServers` they are started with, with one dynamic endpoint per key.
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Router,
};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio::sync::Mutex;

type Handler = Arc<dyn Fn(Value) -> BoxFuture<'static, Option<Value>> + Send + Sync>;

/// The endpoint guard removes its key on drop, so a finished turn's tools
/// stop being reachable without tearing the server down.
pub struct McpEndpointGuard {
    server: AcpMcpServer,
    key: String,
    id: u64,
}

impl Drop for McpEndpointGuard {
    fn drop(&mut self) {
        let server = self.server.clone();
        let key = self.key.clone();
        let id = self.id;
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            let mut handlers = server.inner.handlers.lock().await;
            if handlers
                .get(&key)
                .is_some_and(|(current, _)| *current == id)
            {
                handlers.remove(&key);
            }
        });
    }
}

#[derive(Clone)]
pub struct AcpMcpServer {
    inner: Arc<Inner>,
}

struct Inner {
    addr: SocketAddr,
    /// The path segment every agent must present; unguessable, so no other
    /// local program reaches the endpoints.
    token: String,
    handlers: Mutex<HashMap<String, (u64, Handler)>>,
    next_id: AtomicU64,
    shutdown: tokio::sync::watch::Sender<bool>,
    version: String,
}

impl AcpMcpServer {
    /// Binds `127.0.0.1:0` and serves in the background until shutdown. The
    /// token is 48 hex chars of randomness: only agents we hand it to know it.
    pub(crate) async fn start(version: String) -> crate::Result<Self> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let token = random_token();
        let (shutdown, mut stopping) = tokio::sync::watch::channel(false);
        let server = Self {
            inner: Arc::new(Inner {
                addr,
                token,
                handlers: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(0),
                shutdown,
                version,
            }),
        };
        let app = Router::new()
            .route("/mcp/{token}/{key}", post(handle).delete(deleted))
            .with_state(server.clone());
        tokio::spawn(async move {
            let served = axum::serve(listener, app).with_graceful_shutdown(async move {
                let _ = stopping.wait_for(|stop| *stop).await;
            });
            if let Err(error) = served.await {
                tracing::warn!(%error, "local MCP server stopped");
            }
        });
        Ok(server)
    }

    /// Serves `handler` at this server's [`key`](Self::key_for): the returned
    /// config is what an agent gets in its `mcpServers`, and the guard keeps
    /// the endpoint alive.
    pub(crate) async fn serve(
        &self,
        key: String,
        name: &str,
        handler: impl Fn(Value) -> BoxFuture<'static, Option<Value>> + Send + Sync + 'static,
    ) -> (Value, McpEndpointGuard) {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.inner
            .handlers
            .lock()
            .await
            .insert(key.clone(), (id, Arc::new(handler)));
        (
            json!({
                "type": "http",
                "name": name,
                "url": format!("http://{}/mcp/{}/{}", self.inner.addr, self.inner.token, key),
                "headers": [{"name": "Authorization", "value": format!("Bearer {}", self.inner.token)}],
            }),
            McpEndpointGuard {
                server: self.clone(),
                key,
                id,
            },
        )
    }

    /// Stops the listener; in-flight requests finish.
    pub(crate) fn shutdown(&self) {
        let _ = self.inner.shutdown.send(true);
    }
}

async fn deleted() -> StatusCode {
    StatusCode::OK
}

async fn handle(
    State(server): State<AcpMcpServer>,
    Path((token, key)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if token != server.inner.token || !authorized(&headers, &server.inner.token) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let handler = server
        .inner
        .handlers
        .lock()
        .await
        .get(&key)
        .map(|(_, handler)| handler.clone());
    let Some(handler) = handler else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let reply = match body {
        Value::Array(messages) => {
            let mut replies = Vec::new();
            for message in messages {
                if let Some(reply) = one(&server, &handler, message).await {
                    replies.push(reply);
                }
            }
            if replies.is_empty() {
                None
            } else {
                Some(Value::Array(replies))
            }
        }
        message => one(&server, &handler, message).await,
    };
    match reply {
        // A notification has no reply: the agent only needs it accepted.
        None => StatusCode::ACCEPTED.into_response(),
        Some(reply) => axum::Json(reply).into_response(),
    }
}

/// One JSON-RPC message: the protocol's own methods answer here, everything
/// else goes to the endpoint's handler. `None` for notifications.
async fn one(server: &AcpMcpServer, handler: &Handler, message: Value) -> Option<Value> {
    let id = message.get("id").cloned();
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let reply = match method {
        "initialize" => json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "cursor-byok", "version": server.inner.version},
        }),
        // The agent probes what the server supports before initializing.
        "server/discover" => json!({}),
        "notifications/initialized" => return None,
        "tools/list" | "tools/call" => handler(message.clone()).await?,
        _ => {
            json!({"jsonrpc": "2.0", "id": id.clone().unwrap_or(Value::Null), "error": {"code": -32601, "message": format!("method not found: {method}")}})
        }
    };
    id.map(|id| {
        // Protocol answers are the bare result object; handler replies are
        // already full JSON-RPC messages of their own.
        let mut object = if reply.get("jsonrpc").is_some() {
            reply.as_object().cloned().unwrap_or_default()
        } else {
            let mut object = serde_json::Map::new();
            object.insert("result".into(), reply);
            object
        };
        object.insert("jsonrpc".into(), json!("2.0"));
        object.insert("id".into(), id);
        Value::Object(object)
    })
}

fn authorized(headers: &HeaderMap, token: &str) -> bool {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == format!("Bearer {token}"))
}

fn random_token() -> String {
    // Two UUIDv4s: 244 random bits, hex, no extra dependency.
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;

    async fn server() -> AcpMcpServer {
        AcpMcpServer::start("test".into()).await.unwrap()
    }

    fn url_of(config: &Value) -> String {
        config["url"].as_str().unwrap().to_owned()
    }

    async fn post(url: &str, token: &str, body: Value) -> (StatusCode, Option<Value>) {
        let client = reqwest::Client::new();
        let response = client
            .post(url)
            .header("authorization", format!("Bearer {token}"))
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.bytes().await.unwrap();
        let body = (!bytes.is_empty())
            .then(|| serde_json::from_slice(&bytes).ok())
            .flatten();
        (status, body)
    }

    fn token_of(config: &Value) -> String {
        config["headers"][0]["value"]
            .as_str()
            .unwrap()
            .trim_start_matches("Bearer ")
            .to_owned()
    }

    #[tokio::test]
    async fn endpoint_answers_the_protocol_methods_and_bridges_tools() {
        let server = server().await;
        let (config, _guard) = server
            .serve("k1".into(), "grok_build", |message| {
                async move {
                    Some(match message["method"].as_str() {
                        Some("tools/list") => json!({"tools": [{"name": "Task"}]}),
                        Some("tools/call") => json!({"content": [{"type": "text", "text": "ran"}]}),
                        _ => json!({}),
                    })
                }
                .boxed()
            })
            .await;
        let url = url_of(&config);
        let token = token_of(&config);

        let (status, reply) = post(
            &url,
            &token,
            json!({"jsonrpc": "2.0", "id": 1, "method": "server/discover"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            reply.unwrap(),
            json!({"jsonrpc": "2.0", "id": 1, "result": {}})
        );

        let (_, reply) = post(
            &url,
            &token,
            json!({"jsonrpc": "2.0", "id": 2, "method": "initialize"}),
        )
        .await;
        let reply = reply.unwrap();
        assert_eq!(reply["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(reply["result"]["capabilities"]["tools"], json!({}));

        // A notification is accepted without a reply.
        let (status, reply) = post(
            &url,
            &token,
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert!(reply.is_none());

        let (_, reply) = post(
            &url,
            &token,
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
        )
        .await;
        assert_eq!(reply.unwrap()["result"]["tools"][0]["name"], "Task");

        // A batch answers each request that has an id, in order.
        let (_, reply) = post(
            &url,
            &token,
            json!([
                {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "Task"}},
                {"jsonrpc": "2.0", "method": "notifications/initialized"},
            ]),
        )
        .await;
        let reply = reply.unwrap();
        assert_eq!(reply.as_array().unwrap().len(), 1);
        assert_eq!(reply[0]["result"]["content"][0]["text"], "ran");

        // Unknown methods are method-not-found, not a panic.
        let (_, reply) = post(
            &url,
            &token,
            json!({"jsonrpc": "2.0", "id": 5, "method": "resources/list"}),
        )
        .await;
        assert_eq!(reply.unwrap()["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn a_wrong_token_or_closed_endpoint_is_not_found() {
        let server = server().await;
        let (config, guard) = server
            .serve("k1".into(), "grok_build", |_| {
                async { Some(Value::Null) }.boxed()
            })
            .await;
        let url = url_of(&config);
        let token = token_of(&config);

        let (status, _) = post(
            &url,
            "wrong",
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Another key on the same server is not this endpoint.
        let other = url.replace("/k1", "/k2");
        let (status, _) = post(
            &other,
            &token,
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        drop(guard);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let (status, _) = post(
            &url,
            &token,
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        server.shutdown();
    }
}
