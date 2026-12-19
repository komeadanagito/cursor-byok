//! A small pool of `agy acp` processes, reused between prompts and rebuilt on binary changes.
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use futures_util::{future::BoxFuture, FutureExt};
use tokio::sync::{Mutex, Notify};

use crate::{store::Store, Error, Result};

use super::{binary, connection::AcpConnection};

const MAX_PROCESSES: usize = 2;

type Spawner =
    Arc<dyn Fn(Option<PathBuf>) -> BoxFuture<'static, Result<AcpConnection>> + Send + Sync>;

struct Pooled {
    connection: AcpConnection,
    /// The binary generation it was spawned under; a lease returning to a
    /// newer generation is killed instead of reused.
    generation: u64,
}

struct State {
    /// Every live process, leased or idle, by serial.
    all: HashMap<u64, Pooled>,
    /// Serials free to take, most recently used last.
    idle: Vec<u64>,
    /// Reserved spawn slots so concurrent leases cannot overshoot the cap.
    spawning: usize,
    generation: u64,
    /// Explicit path set while connecting (the catalog is not saved yet);
    /// after that the catalog's stored path applies.
    binary_override: Option<PathBuf>,
    closed: bool,
}

/// Keeps at most two `agy acp` processes warm so a burst of tool rounds does
/// not pay the handshake per call, and so shutdown can end them all.
#[derive(Clone)]
pub struct AcpPool {
    state: Arc<Mutex<State>>,
    /// Signalled whenever a lease returns or a slot frees; waiters recheck.
    freed: Arc<Notify>,
    spawner: Spawner,
    next: Arc<AtomicU64>,
    store: Store,
    /// The empty directory every `agy acp` runs in and `session/new` uses.
    cwd: std::path::PathBuf,
    /// Directory where lossless Markdown transcripts are saved when an ACP proxy
    /// replay exceeds `agy acp`'s single-prompt byte limit.
    handoff_dir: Option<std::path::PathBuf>,
    /// Stateful native ACP+MCP proxy sessions shared across `/byok/v1/*` turns.
    proxy_sessions: Arc<super::proxy::ProxySessions>,
}

impl AcpPool {
    pub fn managed(store: Store, app_version: &str) -> Result<Self> {
        let data_dir = crate::config::managed_data_dir()?;
        let sandbox = data_dir.join("acp-sandbox");
        std::fs::create_dir_all(&sandbox)?;
        let handoff_dir = data_dir.join("acp-proxy-gemini").join("handoffs");
        let version = app_version.to_owned();
        let spawn_dir = sandbox.clone();
        let mut pool = Self::with_spawner(
            store,
            Arc::new(move |custom| {
                let sandbox = spawn_dir.clone();
                let version = version.clone();
                async move {
                    let binary = binary::locate(custom.as_deref().and_then(|p| p.to_str()))?;
                    // Reuse the user's default `~/.gemini` login so signing in via
                    // `agy acp --login` works immediately without a separate auth dir.
                    AcpConnection::spawn(
                        &binary,
                        &sandbox,
                        None,
                        &version,
                        // Proxy sessions reach Cursor's tools only through the
                        // bridged MCP endpoint; everything the agent would run
                        // against the sandbox itself stays refused.
                        super::connection::PermissionPolicy::AllowToolPrefix(
                            super::proxy::TOOL_PREFIX.to_owned(),
                        ),
                    )
                }
                .boxed()
            }),
            sandbox,
        )?;
        pool.handoff_dir = Some(handoff_dir);
        Ok(pool)
    }

    /// Every spawn goes through `spawner` with the effective binary override;
    /// tests inject in-memory agents.
    pub(crate) fn with_spawner(
        store: Store,
        spawner: Spawner,
        cwd: std::path::PathBuf,
    ) -> Result<Self> {
        Ok(Self {
            state: Arc::new(Mutex::new(State {
                all: HashMap::new(),
                idle: Vec::new(),
                spawning: 0,
                generation: 0,
                binary_override: None,
                closed: false,
            })),
            freed: Arc::new(Notify::new()),
            spawner,
            next: Arc::new(AtomicU64::new(0)),
            store,
            cwd,
            handoff_dir: None,
            proxy_sessions: Arc::new(super::proxy::ProxySessions::new()),
        })
    }

    pub(crate) fn cwd(&self) -> &std::path::Path {
        &self.cwd
    }

    pub(crate) fn handoff_dir(&self) -> Option<&std::path::Path> {
        self.handoff_dir.as_deref()
    }

    pub(crate) fn proxy_sessions(&self) -> &Arc<super::proxy::ProxySessions> {
        &self.proxy_sessions
    }

    /// Spawns a dedicated proxy `agy acp` connection owned by a stateful
    /// [`ProxySessions`](super::proxy::ProxySessions) entry so its session id
    /// and suspended MCP calls remain intact across turns.
    pub(crate) async fn spawn_connection(&self) -> Result<AcpConnection> {
        if self.state.lock().await.closed {
            return Err(Error::Provider("Antigravity is shut down".into()));
        }
        let custom = self.binary().await;
        let connection = (self.spawner)(custom).await?;
        if self.state.lock().await.closed {
            connection.kill().await;
            return Err(Error::Provider("Antigravity is shut down".into()));
        }
        Ok(connection)
    }

    /// A live connection from the pool: an idle one is reused, a new one is
    /// spawned under the cap, and a full pool waits for a lease to return.
    pub(crate) async fn lease(&self) -> Result<AcpLease> {
        loop {
            let notified = self.freed.notified();
            tokio::pin!(notified);
            let spawn = {
                let mut state = self.state.lock().await;
                if state.closed {
                    return Err(Error::Provider("Antigravity is shut down".into()));
                }
                let mut granted = None;
                while let Some(serial) = state.idle.pop() {
                    match state.all.get(&serial) {
                        Some(pooled) if pooled.connection.is_alive() => {
                            granted = Some(AcpLease {
                                pool: self.clone(),
                                serial,
                                connection: pooled.connection.clone(),
                            });
                            break;
                        }
                        _ => {
                            state.all.remove(&serial);
                        }
                    }
                }
                if let Some(lease) = granted {
                    return Ok(lease);
                }
                if state.all.len() + state.spawning < MAX_PROCESSES {
                    state.spawning += 1;
                    Some((self.next.fetch_add(1, Ordering::Relaxed), state.generation))
                } else {
                    // Register before releasing `state` so a release racing
                    // right after unlock cannot miss this waiter.
                    notified.as_mut().enable();
                    None
                }
            };
            let Some((serial, generation)) = spawn else {
                notified.await;
                continue;
            };
            let custom = self.binary().await;
            let spawned = (self.spawner)(custom).await;
            let mut state = self.state.lock().await;
            state.spawning -= 1;
            match spawned {
                Ok(connection) if !state.closed => {
                    state.all.insert(
                        serial,
                        Pooled {
                            connection: connection.clone(),
                            generation,
                        },
                    );
                    return Ok(AcpLease {
                        pool: self.clone(),
                        serial,
                        connection,
                    });
                }
                Ok(connection) => {
                    drop(state);
                    connection.kill().await;
                    return Err(Error::Provider("Antigravity is shut down".into()));
                }
                Err(error) => {
                    drop(state);
                    self.freed.notify_waiters();
                    return Err(error);
                }
            }
        }
    }

    /// The binary new connections use: the connect-time override first, else
    /// the saved catalog's, else `None` for PATH/install-dir autodetection.
    async fn binary(&self) -> Option<PathBuf> {
        {
            let state = self.state.lock().await;
            if let Some(path) = state.binary_override.clone() {
                return Some(path);
            }
        }
        self.store
            .acp_catalog()
            .await
            .ok()
            .flatten()
            .and_then(|catalog| catalog.binary_path)
            .map(PathBuf::from)
    }

    /// Retires idle processes and marks leased ones stale; the next lease
    /// spawns on the new binary. `None` restores catalog/PATH autodetection.
    pub(crate) async fn set_binary_path(&self, path: Option<PathBuf>) {
        let retired = {
            let mut state = self.state.lock().await;
            state.binary_override = path;
            state.generation += 1;
            take_idle(&mut state)
        };
        kill_retired(retired).await;
        self.proxy_sessions.clear().await;
        self.freed.notify_waiters();
    }

    /// Ends every process — in-flight prompts fail — and refuses new leases.
    pub(crate) async fn shutdown(&self) {
        let retired = {
            let mut state = self.state.lock().await;
            state.closed = true;
            state.idle.clear();
            std::mem::take(&mut state.all)
                .into_values()
                .collect::<Vec<_>>()
        };
        kill_retired(retired).await;
        self.proxy_sessions.shutdown().await;
        self.freed.notify_waiters();
    }

    async fn release(&self, serial: u64, connection: AcpConnection) {
        let reusable = {
            let mut state = self.state.lock().await;
            match state.all.get(&serial) {
                // Another path took it out already (discard, shutdown).
                None => return,
                Some(pooled)
                    if !state.closed
                        && pooled.generation == state.generation
                        && connection.is_alive() =>
                {
                    state.idle.push(serial);
                    true
                }
                Some(_) => {
                    state.all.remove(&serial);
                    false
                }
            }
        };
        if reusable {
            self.freed.notify_waiters();
        } else {
            connection.kill().await;
            self.freed.notify_waiters();
        }
    }
}

fn take_idle(state: &mut State) -> Vec<Pooled> {
    let serials = std::mem::take(&mut state.idle);
    serials
        .into_iter()
        .filter_map(|serial| state.all.remove(&serial))
        .collect()
}

async fn kill_retired(retired: Vec<Pooled>) {
    for pooled in retired {
        pooled.connection.kill().await;
    }
}

/// A pooled connection for one turn of work. Returning it to the pool happens
/// on drop.
pub(crate) struct AcpLease {
    pool: AcpPool,
    serial: u64,
    connection: AcpConnection,
}

impl std::ops::Deref for AcpLease {
    type Target = AcpConnection;
    fn deref(&self) -> &AcpConnection {
        &self.connection
    }
}

impl Drop for AcpLease {
    fn drop(&mut self) {
        let pool = self.pool.clone();
        let serial = self.serial;
        let connection = self.connection.clone();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            pool.release(serial, connection).await;
        });
    }
}
