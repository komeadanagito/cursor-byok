//! Spawns local agent CLIs and exchanges newline-delimited JSON or JSON-RPC 2.0 over stdio.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot},
};

use crate::{Error, Result};

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub(super) enum JsonRpcIncoming {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Closed,
}

/// Resolves a CLI binary name (or explicit path) on PATH, handling Windows `.cmd`/`.ps1` shims.
pub(super) fn resolve_executable(name_or_path: &str) -> Option<PathBuf> {
    let candidate = Path::new(name_or_path);
    if candidate.components().count() > 1 || candidate.is_absolute() {
        return candidate.is_file().then(|| candidate.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let exts: &[&str] = &[".exe", ".cmd", ".bat", ".ps1", ""];
    #[cfg(not(windows))]
    let exts: &[&str] = &[""];

    for dir in std::env::split_paths(&path_var) {
        for ext in exts {
            let file = if ext.is_empty() {
                dir.join(name_or_path)
            } else {
                dir.join(format!("{name_or_path}{ext}"))
            };
            if file.is_file() {
                return Some(file);
            }
        }
    }
    None
}

/// Builds a `tokio::process::Command` that executes `executable` without a visible console on Windows.
pub(super) fn build_command(executable: &Path, args: &[&str], cwd: Option<&str>) -> Command {
    #[cfg(windows)]
    let mut cmd = {
        let ext = executable
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if ext == "cmd" || ext == "bat" {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(executable);
            c.args(args);
            c
        } else if ext == "ps1" {
            let mut c = Command::new("powershell.exe");
            c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]);
            c.arg(executable);
            c.args(args);
            c
        } else {
            let mut c = Command::new(executable);
            c.args(args);
            c
        }
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new(executable);
        c.args(args);
        c
    };

    if let Some(dir) = cwd.filter(|d| !d.is_empty() && Path::new(d).is_dir()) {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Bidirectional JSON-RPC 2.0 client over a child process's stdin/stdout.
#[derive(Clone)]
pub(super) struct JsonRpcProcess {
    outgoing: mpsc::UnboundedSender<Value>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>,
    next_id: Arc<AtomicU64>,
}

impl JsonRpcProcess {
    pub fn spawn(
        mut cmd: Command,
        label: &'static str,
    ) -> Result<(Self, mpsc::UnboundedReceiver<JsonRpcIncoming>, Child)> {
        let mut child = cmd
            .spawn()
            .map_err(|error| Error::Provider(format!("failed to spawn {label}: {error}")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Provider(format!("{label}: missing stdin")))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Provider(format!("{label}: missing stdout")))?;
        let stderr = child.stderr.take();

        let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<Value>();
        let (incoming_tx, incoming_rx) = mpsc::unbounded_channel::<JsonRpcIncoming>();
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>> =
            Arc::new(Mutex::new(HashMap::new()));

        tokio::spawn(async move {
            let mut stdin = stdin;
            while let Some(msg) = outgoing_rx.recv().await {
                let Ok(mut line) = serde_json::to_string(&msg) else {
                    continue;
                };
                line.push('\n');
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                let _ = stdin.flush().await;
            }
        });

        if let Some(stderr) = stderr {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        tracing::debug!(agent = label, stderr = %line, "agent stderr");
                    }
                }
            });
        }

        let pending_reader = Arc::clone(&pending);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                    tracing::debug!(agent = label, line = %trimmed, "non-json stdout line");
                    continue;
                };
                let id = value.get("id").cloned();
                let method = value
                    .get("method")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);

                match (id, method) {
                    (Some(id), Some(method)) => {
                        let params = value.get("params").cloned().unwrap_or(Value::Null);
                        let _ = incoming_tx.send(JsonRpcIncoming::Request { id, method, params });
                    }
                    (Some(id), None) => {
                        let Some(num_id) = id.as_u64() else {
                            continue;
                        };
                        if let Some(tx) = pending_reader.lock().remove(&num_id) {
                            if let Some(err) = value.get("error") {
                                let msg = err
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("unknown JSON-RPC error");
                                let _ = tx.send(Err(Error::Provider(format!("{label}: {msg}"))));
                            } else {
                                let res = value.get("result").cloned().unwrap_or(Value::Null);
                                let _ = tx.send(Ok(res));
                            }
                        }
                    }
                    (None, Some(method)) => {
                        let params = value.get("params").cloned().unwrap_or(Value::Null);
                        let _ = incoming_tx.send(JsonRpcIncoming::Notification { method, params });
                    }
                    (None, None) => {}
                }
            }
            for (_, tx) in pending_reader.lock().drain() {
                let _ = tx.send(Err(Error::Provider(format!("{label}: process closed"))));
            }
            let _ = incoming_tx.send(JsonRpcIncoming::Closed);
        });

        Ok((
            Self {
                outgoing: outgoing_tx,
                pending,
                next_id: Arc::new(AtomicU64::new(1)),
            },
            incoming_rx,
            child,
        ))
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value> {
        self.request_with_timeout(method, params, DEFAULT_REQUEST_TIMEOUT)
            .await
    }

    pub async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id, tx);
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if self.outgoing.send(payload).is_err() {
            self.pending.lock().remove(&id);
            return Err(Error::Provider(format!("{method}: process closed")));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(Error::Provider(format!("{method}: response dropped"))),
            Err(_) => {
                self.pending.lock().remove(&id);
                Err(Error::Provider(format!("{method}: timed out")))
            }
        }
    }

    pub fn notify(&self, method: &str, params: Value) -> Result<()> {
        let payload = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.outgoing
            .send(payload)
            .map_err(|_| Error::Provider(format!("{method}: process closed")))
    }

    pub fn respond(&self, id: Value, result: Value) -> Result<()> {
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        });
        self.outgoing
            .send(payload)
            .map_err(|_| Error::Provider("json-rpc respond: process closed".into()))
    }

    pub fn respond_error(&self, id: Value, code: i64, message: &str) -> Result<()> {
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message },
        });
        self.outgoing
            .send(payload)
            .map_err(|_| Error::Provider("json-rpc error: process closed".into()))
    }
}
