//! Spawns local agent CLIs and exchanges newline-delimited JSON or JSON-RPC 2.0 over stdio.
use std::{
    collections::HashMap,
    path::Path,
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

pub(super) use crate::local_app::cli_tools::resolve_executable;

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

    // Node-based launchers use /usr/bin/env, including when started from Finder.
    #[cfg(target_os = "macos")]
    if let Some(node) = resolve_executable("node") {
        let path = std::env::var_os("PATH").unwrap_or_default();
        if let Ok(path) = std::env::join_paths(
            std::env::split_paths(&path).chain(node.parent().map(Path::to_owned)),
        ) {
            cmd.env("PATH", path);
        }
    }
    if let Some(dir) = cwd.filter(|d| !d.is_empty() && Path::new(d).is_dir()) {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Isolate each agent CLI in its own process group so shutdown can terminate
    // wrapper-spawned helper processes without signaling the host server itself.
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(unix)]
fn kill_process_group(pgid: i32) {
    if pgid <= 1 {
        return;
    }
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGKILL: i32 = 9;
    // SAFETY: `pgid > 1` is the process group led by a child not yet reaped by this process.
    let _ = unsafe { kill(-pgid, SIGKILL) };
}

/// Owns a spawned agent CLI process and terminates its entire process group on shutdown or drop.
pub(super) struct ManagedChild {
    child: Child,
    #[cfg(unix)]
    pgid: Option<i32>,
}

impl ManagedChild {
    pub fn new(child: Child) -> Self {
        #[cfg(unix)]
        let pgid = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|&id| id > 1);
        Self {
            child,
            #[cfg(unix)]
            pgid,
        }
    }

    pub async fn terminate(&mut self) {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid.take() {
            kill_process_group(pgid);
        }
        let _ = self.child.kill().await;
    }

    pub async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        let status = self.child.wait().await;
        #[cfg(unix)]
        if status.is_ok() {
            self.pgid = None;
        }
        status
    }

    #[cfg(test)]
    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        let status = self.child.try_wait()?;
        #[cfg(unix)]
        if status.is_some() {
            self.pgid = None;
        }
        Ok(status)
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid.take() {
            kill_process_group(pgid);
        }
        let _ = self.child.start_kill();
    }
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
    ) -> Result<(Self, mpsc::UnboundedReceiver<JsonRpcIncoming>, ManagedChild)> {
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
        let child = ManagedChild::new(child);

        let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<Value>();
        let (incoming_tx, incoming_rx) = mpsc::unbounded_channel::<JsonRpcIncoming>();
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>> =
            Arc::new(Mutex::new(HashMap::new()));

        let writer = tokio::spawn(async move {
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
                        tracing::debug!(agent = label, bytes = line.len(), "agent stderr");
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
                    tracing::debug!(agent = label, bytes = trimmed.len(), "non-json stdout line");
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
            // Close the request queue before draining it so a racing retry cannot
            // enqueue a request after the last possible response.
            writer.abort();
            let _ = writer.await;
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
        self.begin_request(method, params, DEFAULT_REQUEST_TIMEOUT)?
            .await
    }

    // A following cancellation must enter the transport after its prompt, even
    // when the task awaiting the response has not been scheduled yet.
    pub fn begin_request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<impl std::future::Future<Output = Result<Value>> + Send + 'static> {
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
        let method = method.to_owned();
        let pending = Arc::clone(&self.pending);
        Ok(async move {
            match tokio::time::timeout(timeout, rx).await {
                Ok(Ok(res)) => res,
                Ok(Err(_)) => Err(Error::Provider(format!("{method}: response dropped"))),
                Err(_) => {
                    pending.lock().remove(&id);
                    Err(Error::Provider(format!("{method}: timed out")))
                }
            }
        })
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn requests_after_cli_exit_fail_without_waiting_for_the_rpc_timeout() {
        let command = build_command(Path::new("/bin/sh"), &["-c", "exit 0"], None);
        let (rpc, mut events, mut child) = JsonRpcProcess::spawn(command, "fixture").unwrap();
        assert!(matches!(events.recv().await, Some(JsonRpcIncoming::Closed)));
        child.wait().await.unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            rpc.request("session/load", json!({})),
        )
        .await
        .expect("CLI already closed");
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn terminating_a_managed_agent_process_kills_its_grandchild_writers() {
        let home = tempfile::tempdir().unwrap();
        let pid_file = home.path().join("grandchild.pid");
        let script = format!(
            r#"/bin/sh -c 'echo $$ > "{}" ; sleep 30' >/dev/null 2>&1 &
while IFS= read -r _; do :; done"#,
            pid_file.display()
        );
        let command = build_command(Path::new("/bin/sh"), &["-c", &script], None);
        let (_rpc, _events, mut child) = JsonRpcProcess::spawn(command, "fixture").unwrap();
        let grandchild = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(raw) = std::fs::read_to_string(&pid_file) {
                    if let Ok(pid) = raw.trim().parse::<i32>() {
                        break pid;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("grandchild pid file");
        assert!(grandchild > 1);

        child.terminate().await;

        let alive = tokio::time::timeout(Duration::from_secs(2), async {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            loop {
                // SAFETY: signal 0 only checks whether the process still exists.
                if unsafe { kill(grandchild, 0) } != 0 {
                    break false;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or(true);
        assert!(!alive, "grandchild PID {grandchild} survived terminate()");
    }
}
