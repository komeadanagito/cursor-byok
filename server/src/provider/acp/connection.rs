//! JSON-RPC 2.0 over a child process's stdio: one message per line, requests matched by id.
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use futures_util::{future::BoxFuture, FutureExt};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::{broadcast, oneshot, watch, Mutex},
};

use crate::{Error, Result};

const METHOD_NOT_FOUND: i64 = -32601;
const STDERR_TAIL_LINES: usize = 20;
const NOTIFICATION_CAPACITY: usize = 2048;

struct Pending {
    method: String,
    answer: oneshot::Sender<Result<Value>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Open,
    /// Why the agent is gone: exit status plus its stderr tail.
    Closed(String),
}

struct Shared {
    stdin: Mutex<Box<dyn AsyncWrite + Unpin + Send>>,
    pending: Mutex<HashMap<String, Pending>>,
    notifications: broadcast::Sender<Value>,
    state: watch::Sender<State>,
    stderr_tail: Mutex<VecDeque<String>>,
    next_id: AtomicU64,
    client_version: String,
    permissions: PermissionPolicy,
}

/// How `session/request_permission` reverse requests are answered. The proxy
/// path runs in an empty sandbox and refuses everything; a managed agent runs
/// in the user's real workspace and approves like the official CLI, or the
/// agent stalls forever on its first write.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum PermissionPolicy {
    #[default]
    DenyAll,
    /// Approve only tools whose name starts with the prefix: a proxy session
    /// exposes Cursor's tools through MCP and must approve exactly those,
    /// while anything the agent would run locally stays refused.
    AllowToolPrefix(String),
}

/// One `agy acp` end: requests it answers, notifications it pushes, and its own
/// requests refused so nothing it offers runs locally. Clonable; every clone
/// shares the connection and it stays alive while one is held.
#[derive(Clone)]
pub(crate) struct AcpConnection {
    shared: Arc<Shared>,
    initialized: Arc<Mutex<Option<Value>>>,
    child: Arc<Mutex<Option<tokio::process::Child>>>,
}

impl AcpConnection {
    /// Launches `<binary> acp` in `cwd`. `gemini_dir` pins the agent's home
    /// (`--gemini-dir`): its OAuth login, conversations and brain live there
    /// instead of the user's `~/.gemini`, and must exist beforehand.
    pub(crate) fn spawn(
        binary: &Path,
        cwd: &Path,
        gemini_dir: Option<&Path>,
        app_version: &str,
        permissions: PermissionPolicy,
    ) -> Result<Self> {
        let mut command = tokio::process::Command::new(binary);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command.arg("acp").current_dir(cwd);
        if let Some(gemini_dir) = gemini_dir {
            std::fs::create_dir_all(gemini_dir)?;
            command.arg("--gemini-dir").arg(gemini_dir);
        }
        command
            // The CLI self-updates by default; "true" is the documented value,
            // not "1" like the token-storage flag below.
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        // Headless Linux cannot reach the desktop keyring; without a display
        // agy must keep its OAuth token in a file or every prompt asks again.
        if cfg!(target_os = "linux")
            && std::env::var_os("DISPLAY").is_none()
            && std::env::var_os("WAYLAND_DISPLAY").is_none()
            && std::env::var_os("AGY_CLI_FORCE_FILE_TOKEN_STORAGE").is_none()
        {
            command.env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1");
        }
        let mut child = command.spawn().map_err(|error| {
            Error::Provider(format!("cannot start {}: {error}", binary.display()))
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Provider("agy stdin is not piped".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Provider("agy stdout is not piped".into()))?;
        let stderr = child.stderr.take();
        let connection = Self::new(
            Box::new(stdin),
            BufReader::new(stdout),
            Some(child),
            app_version.to_owned(),
            permissions,
        );
        if let Some(stderr) = stderr {
            tokio::spawn(capture_stderr(stderr, connection.shared.clone()));
        }
        Ok(connection)
    }

    fn new(
        stdin: Box<dyn AsyncWrite + Unpin + Send>,
        stdout: impl tokio::io::AsyncRead + Unpin + Send + 'static,
        child: Option<tokio::process::Child>,
        client_version: String,
        permissions: PermissionPolicy,
    ) -> Self {
        let (notifications, _) = broadcast::channel(NOTIFICATION_CAPACITY);
        let (state, _) = watch::channel(State::Open);
        let shared = Arc::new(Shared {
            stdin: Mutex::new(stdin),
            pending: Mutex::new(HashMap::new()),
            notifications,
            state,
            stderr_tail: Mutex::new(VecDeque::new()),
            next_id: AtomicU64::new(0),
            client_version,
            permissions,
        });
        tokio::spawn(read_loop(stdout, shared.clone()));
        Self {
            shared,
            initialized: Arc::new(Mutex::new(None)),
            child: Arc::new(Mutex::new(child)),
        }
    }

    /// The ACP handshake, sent once per process; the agent refuses most
    /// requests before it. The result (agent capabilities) is cached because
    /// re-initializing a live session restarts its backend state.
    pub(crate) async fn ensure_initialized(&self) -> Result<Value> {
        let mut done = self.initialized.lock().await;
        if let Some(result) = done.clone() {
            return Ok(result);
        }
        let result = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": {"readTextFile": false, "writeTextFile": false},
                        "terminal": false,
                    },
                    "clientInfo": {
                        "name": "cursor-byok",
                        "version": self.shared.client_version,
                    },
                }),
            )
            .await?;
        *done = Some(result.clone());
        Ok(result)
    }

    /// Sends a request and resolves with its `result` (any JSON) or a provider
    /// error carrying the agent's `error`. Fails immediately when the agent is
    /// already gone.
    pub(crate) fn request(&self, method: &str, params: Value) -> BoxFuture<'static, Result<Value>> {
        let shared = self.shared.clone();
        let method = method.to_owned();
        async move {
            if let State::Closed(reason) = &*shared.state.borrow() {
                return Err(Error::Provider(format!("agy is stopped: {reason}")));
            }
            let id = shared.next_id.fetch_add(1, Ordering::Relaxed) + 1;
            let key = id.to_string();
            let (answer, response) = oneshot::channel();
            shared.pending.lock().await.insert(
                key.clone(),
                Pending {
                    method: method.clone(),
                    answer,
                },
            );
            let write = write_line(
                &shared,
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            )
            .await;
            if let Err(error) = write {
                shared.pending.lock().await.remove(&key);
                return Err(error);
            }
            match response.await {
                Ok(result) => result,
                Err(_) => Err(closed_error(&shared)),
            }
        }
        .boxed()
    }

    /// Notifications carry no id and never block on an answer.
    pub(crate) async fn notify(&self, method: &str, params: Value) -> Result<()> {
        write_line(
            &self.shared,
            json!({"jsonrpc":"2.0","method":method,"params":params}),
        )
        .await
    }

    /// Everything the agent prints that is not a request or a reply, as raw
    /// JSON-RPC values. Subscribe before prompting; lagging receivers miss
    /// oldest messages.
    pub(crate) fn notifications(&self) -> broadcast::Receiver<Value> {
        self.shared.notifications.subscribe()
    }

    pub(crate) fn is_alive(&self) -> bool {
        matches!(*self.shared.state.borrow(), State::Open)
    }

    /// Resolves once the agent is gone, immediately if it already is.
    pub(crate) async fn closed(&self) -> String {
        let mut watch = self.shared.state.subscribe();
        loop {
            if let State::Closed(reason) = &*watch.borrow() {
                return reason.clone();
            }
            if watch.changed().await.is_err() {
                return "connection state channel closed".into();
            }
        }
    }

    /// Ends the process when there is one; the read loop reports it Closed
    /// either way, so pending callers fail with the exit reason.
    pub(crate) async fn kill(&self) {
        if let Some(mut child) = self.child.lock().await.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

async fn read_loop(stdout: impl tokio::io::AsyncRead + Unpin, shared: Arc<Shared>) {
    let mut lines = BufReader::new(stdout).lines();
    loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => {
                tracing::debug!(%error, "agy stdout read failed");
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let message = match serde_json::from_str::<Value>(&line) {
            Ok(message) => message,
            Err(_) => {
                // agy prints progress and diagnostics as plain lines; only
                // framed JSON is protocol.
                tracing::debug!(line = %line, "agy printed a non-JSON line");
                continue;
            }
        };
        dispatch(message, &shared).await;
    }
    close(&shared, "agy closed stdout").await;
}

async fn dispatch(message: Value, shared: &Arc<Shared>) {
    let method = message.get("method").and_then(Value::as_str);
    let id = message.get("id").filter(|id| !id.is_null());
    if let Some(method) = method {
        if let Some(id) = id {
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            answer_request(id.clone(), method, params, shared).await;
        } else {
            let _ = shared.notifications.send(message);
        }
        return;
    }
    let Some(id) = id else { return };
    let pending = shared.pending.lock().await.remove(&id_key(id));
    let Some(pending) = pending else { return };
    let result = if let Some(error) = message.get("error") {
        let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32603);
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("agent error");
        Err(Error::Provider(format!(
            "agy {} failed ({code}): {message}",
            pending.method
        )))
    } else {
        Ok(message.get("result").cloned().unwrap_or(Value::Null))
    };
    let _ = pending.answer.send(result);
}

/// Nothing the agent offers runs locally: permission prompts follow the
/// connection's policy, every other reverse request is method-not-found.
async fn answer_request(id: Value, method: &str, params: Value, shared: &Arc<Shared>) {
    let reply = if method == "session/request_permission" {
        json!({"jsonrpc":"2.0","id":id,"result":permission_outcome(&params, &shared.permissions)})
    } else {
        json!({"jsonrpc":"2.0","id":id,"error":{"code":METHOD_NOT_FOUND,"message":"not supported"}})
    };
    if let Err(error) = write_line(shared, reply).await {
        tracing::debug!(%error, "cannot answer agy request");
    }
}

/// The permission outcome for a `session/request_permission` request. Auto
/// approve picks the weakest allow the agent offered — `allow_once` before
/// `allow_always`, then any first option — like the official client does, so
/// tools never stall; an offer without options cancels instead.
fn permission_outcome(params: &Value, policy: &PermissionPolicy) -> Value {
    let approved = match policy {
        PermissionPolicy::AllowToolPrefix(prefix) => matches_allowed_tool(params, prefix),
        PermissionPolicy::DenyAll => false,
    };
    if !approved {
        tracing::warn!(%params, ?policy, "ACP permission request denied by policy");
        return json!({"outcome": {"outcome": "cancelled"}});
    }
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let option_id = |kind: &str| {
        options
            .iter()
            .find(|option| option.get("kind").and_then(Value::as_str) == Some(kind))
            .and_then(|option| option.get("optionId"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let selected = option_id("allow_once")
        .or_else(|| option_id("allow_always"))
        .or_else(|| {
            options
                .first()
                .and_then(|option| option.get("optionId"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    match selected {
        Some(option_id) => json!({"outcome": {"outcome": "selected", "optionId": option_id}}),
        None => json!({"outcome": {"outcome": "cancelled"}}),
    }
}

fn matches_allowed_tool(params: &Value, prefix: &str) -> bool {
    let tool_call = params.get("toolCall");
    let explicit_name = tool_call
        .and_then(|call| call.get("name"))
        .or_else(|| params.get("toolName"))
        .and_then(Value::as_str);
    if explicit_name.is_some_and(|name| name.starts_with(prefix)) {
        return true;
    }

    // `agy acp` bridges HTTP MCP servers via a generic `call_mcp_tool` wrapper
    // whose `session/request_permission` payload identifies the target MCP
    // server in `rawInput` / `_meta` / `title` rather than setting
    // `toolCall.name` to `mcp_<server>_<tool>`.
    let Some(server) = prefix
        .strip_prefix("mcp_")
        .and_then(|rest| rest.strip_suffix('_'))
        .filter(|server| !server.is_empty())
    else {
        return false;
    };

    fn unquote(raw: &str) -> &str {
        raw.trim().trim_matches('"')
    }
    fn server_field(obj: Option<&Value>) -> Option<&str> {
        let map = obj?.as_object()?;
        [
            "ServerName",
            "serverName",
            "mcpServerName",
            "server",
            "server_name",
        ]
        .into_iter()
        .find_map(|key| map.get(key).and_then(Value::as_str))
        .map(unquote)
    }

    if server_field(tool_call.and_then(|call| call.get("rawInput"))) == Some(server)
        || server_field(tool_call.and_then(|call| call.get("args"))) == Some(server)
        || server_field(tool_call.and_then(|call| call.get("_meta"))) == Some(server)
        || server_field(params.get("rawInput")) == Some(server)
        || server_field(params.get("_meta")) == Some(server)
    {
        return true;
    }

    let name_allows_mcp_title = explicit_name
        .is_none_or(|name| name.is_empty() || name == "call_mcp_tool" || name == "mcp_tool");
    let kind_allows_mcp_title = tool_call
        .and_then(|call| call.get("kind"))
        .and_then(Value::as_str)
        .is_none_or(|kind| !matches!(kind, "execute" | "edit" | "delete" | "read" | "search"));
    if name_allows_mcp_title && kind_allows_mcp_title {
        if let Some(title) = tool_call
            .and_then(|call| call.get("title"))
            .and_then(Value::as_str)
            .map(str::trim)
        {
            let slash_prefix = format!("{server}/");
            let grant_prefix = format!("mcp({server}/");
            if title.starts_with(prefix)
                || title.starts_with(&slash_prefix)
                || title.contains(&grant_prefix)
                || title.starts_with(&format!("Call MCP tool {server}/"))
                || title.starts_with(&format!("MCP {server}/"))
            {
                return true;
            }
        }
    }

    false
}

fn id_key(id: &Value) -> String {
    match id {
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

async fn write_line(shared: &Arc<Shared>, message: Value) -> Result<()> {
    if let State::Closed(reason) = &*shared.state.borrow() {
        return Err(Error::Provider(format!("agy is stopped: {reason}")));
    }
    let mut line = serde_json::to_vec(&message)?;
    line.push(b'\n');
    let mut stdin = shared.stdin.lock().await;
    stdin
        .write_all(&line)
        .await
        .map_err(|error| Error::Provider(format!("cannot write to agy: {error}")))?;
    stdin
        .flush()
        .await
        .map_err(|error| Error::Provider(format!("cannot write to agy: {error}")))
}

async fn close(shared: &Arc<Shared>, reason: &str) {
    let stderr = {
        let tail = shared.stderr_tail.lock().await;
        tail.iter().cloned().collect::<Vec<_>>().join("\n")
    };
    let reason = if stderr.is_empty() {
        reason.to_owned()
    } else {
        format!("{reason}: {stderr}")
    };
    shared.state.send_replace(State::Closed(reason.clone()));
    let mut pending = shared.pending.lock().await;
    for (_, pending) in pending.drain() {
        let _ = pending.answer.send(Err(Error::Provider(format!(
            "agy {} aborted: {reason}",
            pending.method
        ))));
    }
}

fn closed_error(shared: &Arc<Shared>) -> Error {
    match &*shared.state.borrow() {
        State::Closed(reason) => Error::Provider(format!("agy is stopped: {reason}")),
        State::Open => Error::Provider("agy response channel dropped".into()),
    }
}

/// stderr keeps why the agent failed (sign-in hints, crashes); its tail joins
/// the close reason so connection callers see it.
async fn capture_stderr(stderr: impl tokio::io::AsyncRead + Unpin, shared: Arc<Shared>) {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        tracing::debug!(line = %line, "agy stderr");
        let mut tail = shared.stderr_tail.lock().await;
        tail.push_back(line);
        while tail.len() > STDERR_TAIL_LINES {
            tail.pop_front();
        }
    }
}
