//! Serves paired phones and browsers: the page they load, pairing, and their live session.
use std::{
    collections::BTreeSet,
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use axum::{
    extract::{State, WebSocketUpgrade},
    http::{header, HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{
    cursor::protocol::proto::agent::v1::{self as pb, agent_host_session_event::Event},
    Error, Result,
};

use super::{
    access::Access,
    agents::{AgentHub, AgentKind, SharedSession},
    checkpoint::{self, RevertTarget, TurnCheckpoint},
    git, handoff,
    models::{set_context, set_effort, Model, Models},
    sessions::{Overview, Sessions, Verdict},
    ssh::Kept,
    transcript::{file_name, Row, Transcript},
    wire::Wire,
    worktree,
};

/// Often enough for text to flow, seldom enough for a slow connection.
const PUBLISH_INTERVAL: Duration = Duration::from_millis(40);
const REATTACH_INTERVAL: Duration = Duration::from_secs(2);
// Cloudflare drops connections that stay silent for 100 seconds.
const PING_INTERVAL: Duration = Duration::from_secs(30);
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MESSAGE_BYTES: usize = 256 * 1024;

const HTML: &str = "text/html; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
const SVG: &str = "image/svg+xml; charset=utf-8";
const CLIENT: [(&str, &str, &str); 24] = [
    ("/", HTML, include_str!("client/index.html")),
    ("/style.css", CSS, include_str!("client/style.css")),
    ("/icon.svg", SVG, include_str!("client/icon.svg")),
    ("/workspace.js", JS, include_str!("client/workspace.js")),
    ("/app.js", JS, include_str!("client/app.js")),
    ("/link.js", JS, include_str!("client/link.js")),
    ("/native.js", JS, include_str!("client/native.js")),
    ("/model.js", JS, include_str!("client/model.js")),
    ("/dom.js", JS, include_str!("client/dom.js")),
    ("/copy.js", JS, include_str!("client/copy.js")),
    ("/sidebar.js", JS, include_str!("client/sidebar.js")),
    ("/chat.js", JS, include_str!("client/chat.js")),
    ("/diff.js", JS, include_str!("client/diff.js")),
    ("/dock.js", JS, include_str!("client/dock.js")),
    (
        "/conversations.js",
        JS,
        include_str!("client/conversations.js"),
    ),
    ("/waiting.js", JS, include_str!("client/waiting.js")),
    ("/brands.js", JS, include_str!("client/brands.js")),
    ("/line.js", JS, include_str!("client/line.js")),
    ("/tune.js", JS, include_str!("client/tune.js")),
    ("/computers.js", JS, include_str!("client/computers.js")),
    ("/feel.js", JS, include_str!("client/feel.js")),
    ("/settings.js", JS, include_str!("client/settings.js")),
    ("/segments.js", JS, include_str!("client/segments.js")),
    ("/views.js", JS, include_str!("client/views.js")),
];

/// Internal header injected only by `tunnel.rs` for requests arriving over the
/// authenticated reverse tunnel (never trusted from external callers).
pub(super) const TUNNEL_AUTH_HEADER: &str = "x-byok-tunnel-auth";

#[derive(Clone)]
pub(super) struct Phones {
    access: Arc<Access>,
    sessions: Sessions,
    agents: AgentHub,
    models: Models,
    overview: watch::Sender<Overview>,
    projects: watch::Sender<BTreeSet<String>>,
    tunnel_secret: String,
}

impl Phones {
    pub fn new(access: Arc<Access>, sessions: Sessions, agents: AgentHub, models: Models) -> Self {
        Self {
            access,
            sessions,
            agents,
            models,
            overview: watch::channel(Overview::default()).0,
            projects: watch::channel(BTreeSet::new()).0,
            tunnel_secret: uuid::Uuid::new_v4().simple().to_string(),
        }
    }

    pub fn tunnel_secret(&self) -> &str {
        &self.tunnel_secret
    }

    /// One watch serves every phone.
    pub async fn follow(&self) {
        self.sessions.follow(&self.overview).await;
    }
}

/// Kept apart from the management router: a tunnel reaches everything here.
pub(super) fn router(phones: Phones) -> Router {
    assets(false)
        .route("/api/pair", post(pair))
        .route("/api/file", get(file))
        .route("/ws", get(connect))
        .with_state(phones)
}

pub(super) fn assets<S: Clone + Send + Sync + 'static>(desktop: bool) -> Router<S> {
    let mut router = Router::new();
    for (path, content_type, body) in CLIENT {
        let path = if desktop && path == "/" {
            "/index.html"
        } else {
            path
        };
        router = router.route(
            path,
            get(move || async move { asset(content_type, body, desktop) }),
        );
    }
    router
}

fn asset(content_type: &'static str, body: &'static str, desktop: bool) -> impl IntoResponse {
    let (ancestors, referrer, connect) = if desktop {
        ("'self'", "same-origin", "'self' ws://127.0.0.1:*")
    } else {
        ("'none'", "no-referrer", "'self'")
    };
    (
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::REFERRER_POLICY, referrer.to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            (
                header::CONTENT_SECURITY_POLICY,
                format!("default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src {connect}; \
                 base-uri 'none'; form-action 'none'; frame-ancestors {ancestors}"),
            ),
        ],
        body,
    )
}

#[derive(Deserialize)]
struct PairRequest {
    code: String,
    name: String,
    /// The install id the phone or browser keeps, by which a re-pairing is
    /// one device rather than another entry.
    device: Option<String>,
}

async fn pair(
    State(phones): State<Phones>,
    headers: HeaderMap,
    Json(request): Json<PairRequest>,
) -> Response {
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let result = if request.code.trim().is_empty() {
        let trusted = headers
            .get(TUNNEL_AUTH_HEADER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == phones.tunnel_secret);
        if !trusted {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        phones
            .access
            .trust_device(&request.name, request.device.as_deref())
            .await
            .map(Some)
    } else {
        phones
            .access
            .pair(&request.code, &request.name, request.device.as_deref())
            .await
    };
    match result {
        Ok(Some(token)) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(json!({"token": token})),
        )
            .into_response(),
        Ok(None) => StatusCode::UNAUTHORIZED.into_response(),
        Err(error) => {
            tracing::warn!(%error, "cannot keep the paired phone");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// A file of an open workspace, for the preview in the conversation. What is
/// not inside one answers 404, so the listing of the machine's files stays
/// the phone's own business.
const MAX_FILE_BYTES: u64 = 256 * 1024;

#[derive(Deserialize)]
pub(super) struct FileQuery {
    token: Option<String>,
    path: String,
}

async fn file(
    State(phones): State<Phones>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<FileQuery>,
) -> Response {
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(token) = &query.token else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if phones.access.session(token).await.is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    preview(phones, query).await
}

pub(super) async fn preview(phones: Phones, query: FileQuery) -> Response {
    let Ok(path) = std::fs::canonicalize(&query.path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut workspaces = phones.overview.borrow().workspaces();
    workspaces.extend(phones.agents.workspaces());
    let inside = workspaces.iter().any(|workspace| {
        std::fs::canonicalize(workspace)
            .map(|root| path.starts_with(root))
            .unwrap_or(false)
    });
    if !inside || !path.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let bytes = match tokio::fs::read(&path).await {
        Ok(bytes) => bytes,
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    let content_type = file_content_type(&path, &bytes);
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes[..bytes.len().min(MAX_FILE_BYTES as usize)].to_vec(),
    )
        .into_response()
}

fn file_content_type(path: &std::path::Path, bytes: &[u8]) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_lowercase)
        .as_deref()
    {
        Some("png") => return "image/png",
        Some("jpg" | "jpeg") => return "image/jpeg",
        Some("gif") => return "image/gif",
        Some("webp") => return "image/webp",
        Some("svg") => return "image/svg+xml",
        Some("pdf") => return "application/pdf",
        _ => {}
    }
    if std::str::from_utf8(bytes).is_ok() {
        "text/plain; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

pub(super) fn desktop_connection(
    upgrade: WebSocketUpgrade,
    phones: Phones,
    stop: CancellationToken,
) -> Response {
    upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| async move {
            let mut wire = Wire::Browser(Box::new(socket));
            tokio::select! {
                () = stop.cancelled() => {}
                result = Session::new(&mut wire, &phones).run() => {
                    if let Err(error) = result {
                        tracing::debug!(%error, "desktop Agent session ended");
                    }
                }
            }
        })
}

async fn connect(
    State(phones): State<Phones>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| serve(Wire::Browser(Box::new(socket)), phones, None))
}

/// Guards the endpoints a browser can reach against other sites' pages:
/// simple GETs carry no Origin even when they are same-origin, so a missing
/// one is not a rejection — Sec-Fetch-Site says what the browser knows, and
/// anything but its own site loses. A non-browser client sends neither, and
/// poses no cross-site risk of its own.
fn same_origin(headers: &HeaderMap) -> bool {
    let text = |name: header::HeaderName| headers.get(name).and_then(|value| value.to_str().ok());
    if let Some(origin) = text(header::ORIGIN) {
        let authority = origin
            .parse::<Uri>()
            .ok()
            .and_then(|origin| origin.authority().map(ToString::to_string));
        return authority.as_deref() == text(header::HOST);
    }
    !matches!(
        text(header::HeaderName::from_static("sec-fetch-site")),
        Some("cross-site" | "same-site")
    )
}

/// `place` is the link by which an app finds this computer next time.
pub(super) async fn serve(mut wire: Wire, phones: Phones, place: Option<String>) {
    let Ok(Some(session)) =
        tokio::time::timeout(AUTH_TIMEOUT, authenticate(&mut wire, &phones)).await
    else {
        let _ = wire.send(json!({"type": "unpaired"})).await;
        return;
    };
    let computer = json!({"type": "computer", "name": computer_name(), "link": place});
    if wire.send(computer).await.is_err() {
        return;
    }
    tokio::select! {
        () = session.cancelled() => {
            // Turned off, it may be on again: only a removed phone has to pair anew.
            if !phones.access.is_closed() {
                let _ = wire.send(json!({"type": "unpaired"})).await;
            }
        }
        result = Session::new(&mut wire, &phones).run() => {
            if let Err(error) = result {
                tracing::debug!(%error, "phone session ended");
            }
        }
    }
}

/// Tells this computer from a person's others.
fn computer_name() -> String {
    let name = gethostname::gethostname().to_string_lossy().into_owned();
    name.strip_suffix(".local").unwrap_or(&name).to_owned()
}

/// How a phone says who it is: as a message, so it never appears in a URL.
#[derive(Deserialize)]
#[serde(untagged)]
enum Hello {
    Paired { token: String },
    New(PairRequest),
}

async fn authenticate(wire: &mut Wire, phones: &Phones) -> Option<CancellationToken> {
    let token = match serde_json::from_str(&wire.receive().await?).ok()? {
        Hello::Paired { token } => token,
        Hello::New(request) => {
            let paired = phones
                .access
                .pair(&request.code, &request.name, request.device.as_deref())
                .await;
            let token = paired
                .inspect_err(|error| tracing::warn!(%error, "cannot keep the paired phone"))
                .ok()??;
            let paired = json!({"type": "paired", "token": token});
            wire.send(paired).await.ok()?;
            token
        }
    };
    phones.access.session(&token).await
}

#[derive(Deserialize)]
#[serde(untagged)]
enum DraftTarget {
    Workspace(String),
    Agent {
        workspace: String,
        #[serde(default)]
        agent: Option<String>,
        #[serde(default)]
        worktree: bool,
        #[serde(default)]
        branch: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Request {
    Overview,
    Attach(String),
    Draft(DraftTarget),
    Command(Command),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    AddProject {
        path: String,
    },
    StartScratch,
    Send {
        text: String,
    },
    Stop,
    Answer {
        id: String,
        verdict: Verdict,
    },
    Menu {
        kind: Menu,
    },
    Pick {
        kind: Menu,
        id: String,
    },
    GitStatus,
    GitDiff {
        #[serde(default)]
        path: Option<String>,
    },
    GitCommit {
        message: String,
        #[serde(default)]
        push: bool,
    },
    WorktreeRemove {
        #[serde(default)]
        force: bool,
    },
    CheckpointList,
    CheckpointDiff {
        id: String,
    },
    CheckpointRevert {
        id: String,
        #[serde(default = "default_revert_before")]
        target: RevertTarget,
    },
    Handoff {
        target_agent: String,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        execute: bool,
    },
}

fn default_revert_before() -> RevertTarget {
    RevertTarget::Before
}

fn agent_display_name(agent: AgentKind) -> &'static str {
    match agent {
        AgentKind::ClaudeCode => "Claude Code",
        AgentKind::Codex => "Codex",
        AgentKind::Antigravity => "Antigravity",
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Menu {
    Mode,
    Model,
    Context,
    Effort,
}

/// Cursor's modes this server has prompts for.
const MODES: [(&str, pb::AgentMode); 5] = [
    ("agent", pb::AgentMode::Agent),
    ("plan", pb::AgentMode::Plan),
    ("ask", pb::AgentMode::Ask),
    ("debug", pb::AgentMode::Debug),
    ("multitask", pb::AgentMode::Multitask),
];

/// Why a command was not carried out, as a code the phone has words for.
enum Refusal {
    InvalidProject,
    Offline,
    /// Answered elsewhere, or no longer asked.
    Gone,
    NoModel,
    /// Of an SSH host, which Cursor keeps from remote control.
    ReadOnly,
    Failed(Error),
}

impl From<Error> for Refusal {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

impl Refusal {
    fn code(&self) -> &'static str {
        match self {
            Self::InvalidProject => "invalid_project",
            Self::Offline => "offline",
            Self::Gone => "gone",
            Self::NoModel => "no_model",
            Self::ReadOnly => "read_only",
            Self::Failed(_) => "failed",
        }
    }
}

type Events = Pin<Box<dyn Stream<Item = Result<pb::AgentHostSessionEvent>> + Send>>;

/// The conversation on the phone's screen.
struct Chat {
    place: Place,
    agent: Option<AgentKind>,
    agent_session: Option<SharedSession>,
    agent_notify: Option<watch::Receiver<u64>>,
    agent_mode: Option<String>,
    agent_model: Option<String>,
    agent_effort: Option<String>,
    draft_worktree: bool,
    draft_branch: Option<String>,
    pending_checkpoint: Option<(String, TurnCheckpoint)>,
    checkpoint_rev: Arc<AtomicU64>,
    transcript: Transcript,
    events: Option<Events>,
    /// Nothing has been heard yet: a saved state now is the conversation so far.
    fresh: bool,
    mode: Option<pb::AgentMode>,
    model: Option<String>,
    context: Option<String>,
    effort: Option<String>,
    /// The model as the phone shows it, and what is set of it.
    shown: Option<(Model, Value)>,
    /// What was last read of an SSH conversation.
    kept: Option<Kept>,
    sent: Option<(Vec<Row>, Value)>,
}

enum Place {
    Session(String),
    /// A conversation not begun, in this workspace.
    Draft(String),
}

impl Chat {
    fn new(place: Place) -> Self {
        Self {
            place,
            agent: None,
            agent_session: None,
            agent_notify: None,
            agent_mode: None,
            agent_model: None,
            agent_effort: None,
            draft_worktree: false,
            draft_branch: None,
            pending_checkpoint: None,
            checkpoint_rev: Arc::new(AtomicU64::new(0)),
            transcript: Transcript::default(),
            events: None,
            fresh: true,
            mode: None,
            model: None,
            context: None,
            effort: None,
            shown: None,
            kept: None,
            sent: None,
        }
    }

    fn for_agent(place: Place, agent: AgentKind) -> Self {
        let mut chat = Self::new(place);
        chat.agent = Some(agent);
        chat
    }

    fn session(&self) -> Option<&str> {
        match &self.place {
            Place::Session(id) => Some(id),
            Place::Draft(_) => None,
        }
    }

    /// Takes in what was added to an SSH conversation.
    async fn read(&mut self, sessions: &Sessions) {
        let Some(session) = self.session() else {
            return;
        };
        match sessions.kept(session, self.kept.as_ref()).await {
            Ok(Some(mut kept)) => {
                self.events = None;
                self.fresh = false;
                self.transcript = std::mem::take(&mut kept.transcript);
                self.shown = kept.model.clone().map(|model| (model, Value::Null));
                self.kept = Some(kept);
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "cannot read the SSH conversation"),
        }
    }

    fn mode(&self) -> pb::AgentMode {
        self.mode
            .or(self.transcript.mode())
            .unwrap_or(pb::AgentMode::Agent)
    }
}

struct Session<'a> {
    wire: &'a mut Wire,
    phones: &'a Phones,
    overview: watch::Receiver<Overview>,
    agent_overview: watch::Receiver<u64>,
    projects: watch::Receiver<BTreeSet<String>>,
    chat: Option<Chat>,
}

impl<'a> Session<'a> {
    fn new(wire: &'a mut Wire, phones: &'a Phones) -> Self {
        Self {
            wire,
            phones,
            overview: phones.overview.subscribe(),
            agent_overview: phones.agents.subscribe_overview(),
            projects: phones.projects.subscribe(),
            chat: None,
        }
    }

    async fn run(mut self) -> Result<()> {
        let mut publish = tokio::time::interval(PUBLISH_INTERVAL);
        publish.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut reattach = tokio::time::interval(REATTACH_INTERVAL);
        let mut ping = tokio::time::interval(PING_INTERVAL);
        self.list().await?;
        loop {
            tokio::select! {
                message = self.wire.receive() => match message {
                    Some(text) => self.handle(&text).await?,
                    None => return Ok(()),
                },
                Ok(()) = self.overview.changed() => self.list().await?,
                Ok(()) = self.projects.changed() => self.list().await?,
                Ok(()) = self.agent_overview.changed() => self.list().await?,
                event = heard(&mut self.chat) => self.hear(event).await,
                _ = publish.tick() => self.publish().await?,
                _ = reattach.tick() => self.reattach().await,
                _ = ping.tick() => self.wire.ping().await?,
            }
        }
    }

    async fn handle(&mut self, text: &str) -> Result<()> {
        match serde_json::from_str(text)? {
            Request::Overview => self.list().await,
            Request::Attach(id) => {
                if let Some((agent, _)) = AgentKind::parse_session_id(&id) {
                    let mut chat = Chat::for_agent(Place::Session(id.clone()), agent);
                    if let Ok(shared) = self.phones.agents.attach(&id).await {
                        let notify = shared.lock().notify.subscribe();
                        chat.agent_session = Some(shared);
                        chat.agent_notify = Some(notify);
                    }
                    self.chat = Some(chat);
                    self.publish().await
                } else {
                    self.chat = Some(Chat::new(Place::Session(id)));
                    self.reattach().await;
                    self.relabel().await
                }
            }
            Request::Draft(target) => {
                let (workspace, agent, draft_worktree, draft_branch) = match target {
                    DraftTarget::Workspace(workspace) => (workspace, None, false, None),
                    DraftTarget::Agent {
                        workspace,
                        agent,
                        worktree,
                        branch,
                    } => {
                        let parsed = agent.as_deref().and_then(AgentKind::parse);
                        (workspace, parsed, worktree, branch)
                    }
                };
                let mut chat = match agent {
                    Some(kind) => Chat::for_agent(Place::Draft(workspace), kind),
                    None => Chat::new(Place::Draft(workspace)),
                };
                chat.draft_worktree = draft_worktree;
                chat.draft_branch = draft_branch;
                self.chat = Some(chat);
                self.relabel().await?;
                self.publish().await
            }
            Request::Command(command) => {
                let mut reply = match self.carry_out(command).await {
                    Ok(reply) => reply,
                    Err(refusal) => {
                        let mut payload = json!({"type": "refused", "code": refusal.code()});
                        if let Refusal::Failed(error) = &refusal {
                            tracing::warn!(%error, "phone command failed");
                            payload["message"] = json!(error.to_string());
                        }
                        payload
                    }
                };
                // A draft that became a session, even if its first message then failed.
                reply["session"] = json!(self.chat.as_ref().and_then(Chat::session));
                self.wire.send(reply).await?;
                self.relabel().await?;
                self.publish().await
            }
        }
    }

    fn active_workspace(&self) -> Option<String> {
        let chat = self.chat.as_ref()?;
        if let Some(shared) = &chat.agent_session {
            let ws = shared.lock().workspace.clone();
            if !ws.is_empty() {
                return Some(ws);
            }
        }
        match &chat.place {
            Place::Draft(workspace) => Some(workspace.clone()),
            Place::Session(id) => self.overview.borrow().workspace_of(id),
        }
    }

    fn register_project(&self, path: String) -> Value {
        // An empty project has no agent session yet. Keep it across socket reconnects
        // for the lifetime of remote control, without granting file preview access.
        self.phones
            .projects
            .send_if_modified(|projects| projects.insert(path.clone()));
        json!({"type":"done","workspace":path})
    }

    async fn carry_out(&mut self, command: Command) -> Result<Value, Refusal> {
        match command {
            Command::AddProject { path } => {
                let folder = std::path::Path::new(&path);
                if !folder.is_absolute()
                    || !tokio::fs::metadata(folder).await.is_ok_and(|m| m.is_dir())
                {
                    return Err(Refusal::InvalidProject);
                }
                Ok(self.register_project(path))
            }
            Command::StartScratch => {
                let root = dirs::data_local_dir().ok_or(Refusal::InvalidProject)?;
                let path = root
                    .join("cursor-byok")
                    .join("scratch")
                    .join(uuid::Uuid::new_v4().to_string());
                tokio::fs::create_dir_all(&path)
                    .await
                    .map_err(|_| Refusal::InvalidProject)?;
                Ok(self.register_project(path.to_string_lossy().into_owned()))
            }
            Command::GitStatus => {
                if self.is_read_only() {
                    return Err(Refusal::ReadOnly);
                }
                let workspace = self.active_workspace().ok_or(Refusal::Gone)?;
                let status = git::status(std::path::Path::new(&workspace)).await;
                Ok(json!({ "type": "git_status", "status": status }))
            }
            Command::GitDiff { path } => {
                if self.is_read_only() {
                    return Err(Refusal::ReadOnly);
                }
                let workspace = self.active_workspace().ok_or(Refusal::Gone)?;
                let diff = git::diff(std::path::Path::new(&workspace), path.as_deref()).await?;
                Ok(json!({
                    "type": "git_diff",
                    "path": diff.path,
                    "diff": diff.diff,
                    "truncated": diff.truncated,
                }))
            }
            Command::GitCommit { message, push } => {
                if self.is_read_only() {
                    return Err(Refusal::ReadOnly);
                }
                let workspace = self.active_workspace().ok_or(Refusal::Gone)?;
                let result = git::commit(std::path::Path::new(&workspace), &message, push).await?;
                Ok(json!({
                    "type": "git_commit",
                    "hash": result.hash,
                    "summary": result.summary,
                    "pushed": result.pushed,
                }))
            }
            Command::WorktreeRemove { force } => {
                if self.is_read_only() {
                    return Err(Refusal::ReadOnly);
                }
                let workspace = self.active_workspace().ok_or(Refusal::Gone)?;
                worktree::remove(std::path::Path::new(&workspace), force).await?;
                Ok(json!({ "type": "worktree_removed", "workspace": workspace }))
            }
            Command::CheckpointList => {
                if self.is_read_only() {
                    return Ok(json!({ "type": "checkpoints", "items": [] }));
                }
                let Some(session_id) = self
                    .chat
                    .as_ref()
                    .and_then(Chat::session)
                    .map(ToOwned::to_owned)
                else {
                    return Ok(json!({ "type": "checkpoints", "items": [] }));
                };
                let Some(workspace) = self.active_workspace() else {
                    return Ok(json!({ "type": "checkpoints", "items": [] }));
                };
                let items = checkpoint::list(std::path::Path::new(&workspace), &session_id).await;
                Ok(json!({ "type": "checkpoints", "items": items }))
            }
            Command::CheckpointDiff { id } => {
                if self.is_read_only() {
                    return Err(Refusal::ReadOnly);
                }
                let session_id = self
                    .chat
                    .as_ref()
                    .and_then(Chat::session)
                    .ok_or(Refusal::Gone)?
                    .to_owned();
                let workspace = self.active_workspace().ok_or(Refusal::Gone)?;
                let diff =
                    checkpoint::diff_turn(std::path::Path::new(&workspace), &session_id, &id)
                        .await?;
                Ok(json!({
                    "type": "checkpoint_diff",
                    "id": diff.id,
                    "diff": diff.diff,
                    "truncated": diff.truncated,
                }))
            }
            Command::CheckpointRevert { id, target } => {
                if self.is_read_only() {
                    return Err(Refusal::ReadOnly);
                }
                let session_id = self
                    .chat
                    .as_ref()
                    .and_then(Chat::session)
                    .ok_or(Refusal::Gone)?
                    .to_owned();
                let workspace = self.active_workspace().ok_or(Refusal::Gone)?;
                let cp =
                    checkpoint::restore(std::path::Path::new(&workspace), &session_id, &id, target)
                        .await?;
                if let Some(chat) = &self.chat {
                    if let Some(shared) = &chat.agent_session {
                        let guard = shared.lock();
                        guard.checkpoint_rev.fetch_add(1, Ordering::Relaxed);
                        guard.bump();
                    } else {
                        chat.checkpoint_rev.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Ok(json!({
                    "type": "checkpoint_reverted",
                    "id": cp.id,
                    "prompt": cp.prompt,
                    "target": target,
                }))
            }
            Command::Handoff {
                target_agent,
                note,
                execute,
            } => {
                self.carry_out_handoff(&target_agent, note.as_deref(), execute)
                    .await
            }
            command => self.carry_out_session(command).await,
        }
    }

    async fn carry_out_session(&mut self, command: Command) -> Result<Value, Refusal> {
        if let Some(agent) = self.chat.as_ref().and_then(|c| c.agent) {
            return self.carry_out_agent(agent, command).await;
        }
        if let Command::Menu { kind } = command {
            let items = match kind {
                Menu::Mode => json!(MODES.map(|(id, _)| json!({"id": id}))),
                Menu::Model => json!(self.phones.models.list().await?),
                // These come with the conversation, for its model.
                Menu::Context | Menu::Effort => return Err(Refusal::Gone),
            };
            return Ok(json!({"type": "menu", "items": items}));
        }
        if self.is_read_only() {
            return Err(Refusal::ReadOnly);
        }
        let chat = self.chat.as_mut().ok_or(Refusal::Offline)?;
        let sessions = &self.phones.sessions;
        match command {
            Command::Send { text } => self.say(text).await?,
            Command::Stop => {
                let turn = chat.transcript.running().ok_or(Refusal::Gone)?;
                let session = chat.session().ok_or(Refusal::Gone)?;
                sessions.stop(session, turn).await?;
            }
            Command::Answer { id, verdict } => {
                let session = chat.session().ok_or(Refusal::Gone)?;
                let asked = chat.transcript.pending(&id).ok_or(Refusal::Gone)?;
                let always = matches!(verdict, Verdict::Always)
                    .then(|| approval_kind(asked))
                    .flatten();
                if !sessions.respond(session, asked, verdict).await? {
                    return Err(Refusal::Gone);
                }
                if let Some(kind) = always {
                    sessions.always_allow(session, kind);
                }
            }
            Command::Pick {
                kind: Menu::Mode,
                id,
            } => {
                let mode = MODES.iter().find(|(known, _)| *known == id);
                chat.mode = Some(mode.ok_or(Refusal::Gone)?.1);
            }
            Command::Pick {
                kind: Menu::Model,
                id,
            } => {
                if chat.model.as_ref() != Some(&id) {
                    // Another model may not have what was set.
                    (chat.context, chat.effort) = (None, None);
                }
                chat.model = Some(id);
            }
            Command::Pick {
                kind: kind @ (Menu::Context | Menu::Effort),
                id,
            } => {
                let (model, _) = chat.shown.as_ref().ok_or(Refusal::NoModel)?;
                let (setting, set) = match kind {
                    Menu::Context => (&model.context, &mut chat.context),
                    _ => (&model.effort, &mut chat.effort),
                };
                if !setting.has(&id) {
                    return Err(Refusal::Gone);
                }
                *set = Some(id);
            }
            Command::Menu { .. }
            | Command::GitStatus
            | Command::GitDiff { .. }
            | Command::GitCommit { .. }
            | Command::WorktreeRemove { .. }
            | Command::CheckpointList
            | Command::CheckpointDiff { .. }
            | Command::CheckpointRevert { .. }
            | Command::StartScratch
            | Command::AddProject { .. }
            | Command::Handoff { .. } => unreachable!("handled above"),
        }
        Ok(json!({"type": "done"}))
    }

    async fn carry_out_agent(
        &mut self,
        agent: AgentKind,
        command: Command,
    ) -> Result<Value, Refusal> {
        let chat = self.chat.as_mut().ok_or(Refusal::Offline)?;
        match command {
            Command::Menu { kind } => {
                let kind_str = match kind {
                    Menu::Mode => "mode",
                    Menu::Model => "model",
                    Menu::Effort => "effort",
                    Menu::Context => return Err(Refusal::Gone),
                };
                let items = self
                    .phones
                    .agents
                    .menu_items(agent, chat.session(), kind_str);
                return Ok(json!({ "type": "menu", "items": items }));
            }
            Command::Send { text } => {
                let model = chat.agent_model.clone();
                let mode = chat.agent_mode.clone();
                let effort = chat.agent_effort.clone();
                match &chat.place {
                    Place::Draft(workspace) => {
                        let target_workspace = if chat.draft_worktree {
                            let info = worktree::create(
                                std::path::Path::new(workspace),
                                chat.draft_branch.as_deref(),
                            )
                            .await?;
                            info.path
                        } else {
                            workspace.clone()
                        };
                        let tree_baseline = checkpoint::capture_tree_baseline(
                            std::path::Path::new(&target_workspace),
                        )
                        .await
                        .ok()
                        .flatten();
                        let shared = self
                            .phones
                            .agents
                            .create_and_send(
                                agent,
                                &target_workspace,
                                &text,
                                model.as_deref(),
                                mode.as_deref(),
                                effort.as_deref(),
                            )
                            .await?;
                        let id = shared.lock().id.clone();
                        if let Some((root, tree)) = tree_baseline {
                            if let Ok(baseline) =
                                checkpoint::commit_baseline(&root, &tree, &id, &text).await
                            {
                                shared.lock().set_pending_checkpoint(baseline);
                            }
                        }
                        let notify = shared.lock().notify.subscribe();
                        chat.place = Place::Session(id);
                        chat.agent_session = Some(shared);
                        chat.agent_notify = Some(notify);
                        chat.draft_worktree = false;
                        chat.draft_branch = None;
                        chat.sent = None;
                    }
                    Place::Session(id) => {
                        if let Some(shared) = &chat.agent_session {
                            let ws = shared.lock().workspace.clone();
                            if !ws.is_empty() {
                                if let Ok(Some(baseline)) =
                                    checkpoint::capture_before(std::path::Path::new(&ws), id, &text)
                                        .await
                                {
                                    shared.lock().set_pending_checkpoint(baseline);
                                }
                            }
                        }
                        self.phones
                            .agents
                            .send(
                                id,
                                &text,
                                model.as_deref(),
                                mode.as_deref(),
                                effort.as_deref(),
                            )
                            .await?;
                    }
                }
            }
            Command::Stop => {
                let session = chat.session().ok_or(Refusal::Gone)?;
                self.phones.agents.stop(session).await?;
            }
            Command::Answer { id, verdict } => {
                let session = chat.session().ok_or(Refusal::Gone)?;
                if !self.phones.agents.respond(session, &id, verdict) {
                    return Err(Refusal::Gone);
                }
            }
            Command::Pick {
                kind: Menu::Mode,
                id,
            } => {
                chat.agent_mode = Some(id.clone());
                if let Some(shared) = &chat.agent_session {
                    shared.lock().mode = Some(id);
                }
            }
            Command::Pick {
                kind: Menu::Model,
                id,
            } => {
                chat.agent_model = Some(id.clone());
                if let Some(shared) = &chat.agent_session {
                    shared.lock().model = Some(id);
                }
            }
            Command::Pick {
                kind: Menu::Effort,
                id,
            } => {
                chat.agent_effort = Some(id.clone());
                if let Some(shared) = &chat.agent_session {
                    shared.lock().effort = Some(id);
                }
            }
            Command::Pick {
                kind: Menu::Context,
                ..
            } => return Err(Refusal::Gone),
            Command::GitStatus
            | Command::GitDiff { .. }
            | Command::GitCommit { .. }
            | Command::WorktreeRemove { .. }
            | Command::CheckpointList
            | Command::CheckpointDiff { .. }
            | Command::CheckpointRevert { .. }
            | Command::StartScratch
            | Command::AddProject { .. }
            | Command::Handoff { .. } => unreachable!("handled above"),
        }
        Ok(json!({ "type": "done" }))
    }

    async fn carry_out_handoff(
        &mut self,
        target_agent: &str,
        note: Option<&str>,
        execute: bool,
    ) -> Result<Value, Refusal> {
        if self.is_read_only() {
            return Err(Refusal::ReadOnly);
        }
        let workspace = self.active_workspace().ok_or(Refusal::Gone)?;
        let (source_label, rows) = match self.chat.as_ref() {
            Some(chat) => {
                if let Some(shared) = &chat.agent_session {
                    let guard = shared.lock();
                    (
                        agent_display_name(guard.agent),
                        guard.transcript.rows().to_vec(),
                    )
                } else if let Some(agent) = chat.agent {
                    (agent_display_name(agent), Vec::new())
                } else {
                    ("Cursor", chat.transcript.rows().to_vec())
                }
            }
            None => return Err(Refusal::Gone),
        };

        let prompt =
            handoff::build_prompt(source_label, std::path::Path::new(&workspace), &rows, note)
                .await;

        if target_agent == "cursor" {
            if !self.overview.borrow().has_workspace(&workspace) {
                return Err(Refusal::Failed(Error::Config(
                    "Cursor does not have this workspace open".into(),
                )));
            }
            self.chat = Some(Chat::new(Place::Draft(workspace.clone())));
            if execute {
                self.say(prompt).await?;
                let session = self
                    .chat
                    .as_ref()
                    .and_then(Chat::session)
                    .map(ToOwned::to_owned);
                return Ok(json!({
                    "type": "handoff_done",
                    "agent": "cursor",
                    "workspace": workspace,
                    "session": session,
                }));
            }
            return Ok(json!({
                "type": "handoff_prepared",
                "agent": "cursor",
                "workspace": workspace,
                "prompt": prompt,
            }));
        }

        let target_kind = AgentKind::parse(target_agent).ok_or_else(|| {
            Refusal::Failed(Error::Config(format!(
                "unknown target agent: {target_agent}"
            )))
        })?;

        if !execute {
            self.chat = Some(Chat::for_agent(
                Place::Draft(workspace.clone()),
                target_kind,
            ));
            return Ok(json!({
                "type": "handoff_prepared",
                "agent": target_kind.as_str(),
                "workspace": workspace,
                "prompt": prompt,
            }));
        }

        let tree_baseline = checkpoint::capture_tree_baseline(std::path::Path::new(&workspace))
            .await
            .ok()
            .flatten();
        let shared = self
            .phones
            .agents
            .create_and_send(target_kind, &workspace, &prompt, None, None, None)
            .await?;
        let id = shared.lock().id.clone();
        if let Some((root, tree)) = tree_baseline {
            if let Ok(baseline) = checkpoint::commit_baseline(&root, &tree, &id, &prompt).await {
                shared.lock().set_pending_checkpoint(baseline);
            }
        }
        let notify = shared.lock().notify.subscribe();
        let mut next_chat = Chat::for_agent(Place::Session(id.clone()), target_kind);
        next_chat.agent_session = Some(shared);
        next_chat.agent_notify = Some(notify);
        self.chat = Some(next_chat);

        Ok(json!({
            "type": "handoff_done",
            "agent": target_kind.as_str(),
            "workspace": workspace,
            "session": id,
        }))
    }

    async fn say(&mut self, text: String) -> Result<(), Refusal> {
        let model = self.model().await?.ok_or(Refusal::NoModel)?;
        let chat = self.chat.as_mut().ok_or(Refusal::Offline)?;
        let draft_workspace = match &chat.place {
            Place::Draft(workspace) => Some(workspace.clone()),
            Place::Session(_) => None,
        };
        if let Place::Draft(workspace) = &chat.place {
            if !self.overview.borrow().has_workspace(workspace) {
                return Err(Refusal::Gone);
            }
            let session = self.phones.sessions.create(workspace).await?;
            chat.place = Place::Session(session);
            chat.sent = None;
        }
        if chat.events.is_none() {
            let session = chat.session().expect("a draft became a session above");
            chat.events = Some(Box::pin(self.phones.sessions.attach(session)?));
        }
        let mode = chat.mode();
        let session = chat
            .session()
            .expect("a draft became a session above")
            .to_owned();
        if let Some(workspace) =
            draft_workspace.or_else(|| self.overview.borrow().workspace_of(&session))
        {
            if let Ok(Some(baseline)) =
                checkpoint::capture_before(std::path::Path::new(&workspace), &session, &text).await
            {
                if let Some(chat) = &mut self.chat {
                    chat.pending_checkpoint = Some((workspace, baseline));
                    chat.checkpoint_rev.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        self.phones
            .sessions
            .send(&session, text, mode, model)
            .await?;
        Ok(())
    }

    /// The model as the next message asks for it.
    async fn model(&mut self) -> Result<Option<pb::RequestedModel>> {
        let mut model = self.chosen().await?;
        if let (Some(model), Some(chat)) = (&mut model, &self.chat) {
            if let Some(context) = &chat.context {
                set_context(model, context);
            }
            if let Some(effort) = &chat.effort {
                set_effort(model, effort);
            }
        }
        Ok(model)
    }

    /// The phone's choice, else the conversation's, else the first configured.
    async fn chosen(&mut self) -> Result<Option<pb::RequestedModel>> {
        let Some(chat) = &self.chat else {
            return Ok(None);
        };
        let of_session = chat
            .session()
            .and_then(|session| self.overview.borrow().model(session));
        let id = match (&chat.model, of_session) {
            (Some(id), Some(model)) if model.model_id == *id => return Ok(Some(model)),
            (Some(id), _) => Some(id.clone()),
            (None, Some(model)) => return Ok(Some(model)),
            (None, None) => {
                let models = self.phones.models.list().await?;
                models.into_iter().next().map(|model| model.id)
            }
        };
        Ok(id.map(|model_id| pb::RequestedModel {
            model_id,
            ..Default::default()
        }))
    }

    async fn relabel(&mut self) -> Result<()> {
        let shown = if self.is_read_only() {
            let kept = self.chat.as_ref().and_then(|chat| chat.kept.as_ref());
            let model = kept.and_then(|kept| kept.model.clone());
            model.map(|model| (model, Value::Null))
        } else if let Some(model) = self.model().await? {
            let known = self.phones.models.find(&model.model_id).await?;
            let known = known.unwrap_or_else(|| {
                let id = model.model_id.clone();
                Model::named(id.clone(), id.clone(), id)
            });
            let tuning = known.tuning(&model);
            Some((known, tuning))
        } else {
            None
        };
        if let Some(chat) = &mut self.chat {
            chat.shown = shown;
        }
        Ok(())
    }

    fn is_read_only(&self) -> bool {
        let session = self.chat.as_ref().and_then(Chat::session);
        session.is_some_and(|session| self.overview.borrow().is_ssh(session))
    }

    async fn reattach(&mut self) {
        if self.chat.as_ref().is_some_and(|c| c.agent.is_some()) {
            return;
        }
        let read_only = self.is_read_only();
        let Some(chat) = &mut self.chat else { return };
        if read_only {
            return chat.read(&self.phones.sessions).await;
        }
        if chat.events.is_some() {
            return;
        }
        let Some(session) = chat.session() else {
            return;
        };
        // Not connected: the next tick tries again.
        if let Ok(events) = self.phones.sessions.attach(session) {
            chat.events = Some(Box::pin(events));
            chat.transcript = Transcript::default();
            chat.fresh = true;
        }
    }

    async fn hear(&mut self, event: Heard) {
        let event = match event {
            Heard::AgentChanged => return,
            Heard::Cursor(event) => *event,
        };
        let Some(chat) = &mut self.chat else { return };
        let event = match event {
            Some(Ok(event)) => event.event,
            Some(Err(error)) => {
                tracing::debug!(%error, "Cursor conversation lost");
                chat.events = None;
                return;
            }
            None => {
                chat.events = None;
                return;
            }
        };
        let Some(event) = event else { return };
        if let (true, Event::ConversationState(state), Some(session)) =
            (chat.fresh, &event, chat.session())
        {
            match self.phones.sessions.history(session, state).await {
                Ok(turns) => chat.transcript.restore(turns),
                Err(error) => tracing::warn!(%error, "cannot read the conversation so far"),
            }
        }
        chat.fresh = false;
        // Once Cursor reports a mode, that is the one the phone asked for.
        chat.transcript.apply(event.clone());
        if matches!(&event, Event::TurnSettled(_)) {
            if let Some(session_id) = chat.session().map(ToOwned::to_owned) {
                if let Some((workspace, baseline)) = chat.pending_checkpoint.take() {
                    let rev = Arc::clone(&chat.checkpoint_rev);
                    tokio::spawn(async move {
                        if checkpoint::capture_after(
                            std::path::Path::new(&workspace),
                            &session_id,
                            baseline,
                        )
                        .await
                        .is_ok()
                        {
                            rev.fetch_add(1, Ordering::Relaxed);
                        }
                    });
                }
            }
        }
        // An approval the phone said "always" to is answered before it can
        // reach the screen; the refusal is only logged, the turn stays asked.
        if let (Event::TurnAwaitingInput(asked), Some(session)) = (&event, chat.session()) {
            if let Some(kind) = approval_kind(asked) {
                if self.phones.sessions.is_always_allowed(session, kind) {
                    let sessions = self.phones.sessions.clone();
                    let asked = asked.clone();
                    let session = session.to_owned();
                    tokio::spawn(async move {
                        if let Err(error) =
                            sessions.respond(&session, &asked, Verdict::Approve).await
                        {
                            tracing::debug!(%error, "cannot always-answer an approval");
                        }
                    });
                }
            }
        }
    }

    async fn list(&mut self) -> Result<()> {
        let mut message = self.overview.borrow_and_update().view();
        let cursor_reachable = message
            .get("reachable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let summaries = self.phones.agents.summaries();
        let availability = self.phones.agents.availability();
        let any_agent = self.phones.agents.any_available() || !summaries.is_empty();

        let mut workspaces = message
            .get("workspaces")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        // Tag existing Cursor chats with `agent: "cursor"`.
        for ws in &mut workspaces {
            if let Some(chats) = ws.get_mut("chats").and_then(Value::as_array_mut) {
                for chat in chats {
                    if let Some(obj) = chat.as_object_mut() {
                        obj.entry("agent").or_insert_with(|| json!("cursor"));
                    }
                }
            }
        }

        // Merge local agent sessions (Claude Code, Codex, Antigravity) into workspaces.
        for summary in &summaries {
            let ws_id = if summary.workspace.is_empty() {
                "default".to_owned()
            } else {
                summary.workspace.clone()
            };
            let chat_val = json!({
                "id": summary.id,
                "label": summary.title,
                "state": summary.state,
                "updatedAt": summary.updated_ms,
                "agent": summary.agent.as_str(),
            });
            if let Some(existing) = workspaces
                .iter_mut()
                .find(|w| w.get("id").and_then(Value::as_str) == Some(ws_id.as_str()))
            {
                if let Some(chats) = existing.get_mut("chats").and_then(Value::as_array_mut) {
                    chats.push(chat_val);
                    chats.sort_by_key(|c| {
                        std::cmp::Reverse(c.get("updatedAt").and_then(Value::as_i64).unwrap_or(0))
                    });
                }
            } else {
                workspaces.push(json!({
                    "id": ws_id,
                    "title": file_name(&ws_id),
                    "host": Value::Null,
                    "chats": [chat_val],
                }));
            }
        }

        for path in self.projects.borrow_and_update().iter() {
            if !workspaces.iter().any(|ws| ws["id"] == *path) {
                workspaces.push(json!({
                    "id": path, "title": file_name(path), "host": Value::Null,
                    "chats": [], "added": true,
                }));
            }
        }

        message["type"] = "overview".into();
        message["reachable"] = json!(cursor_reachable || any_agent);
        message["cursor"] = json!(cursor_reachable);
        message["agents"] = json!(availability);
        message["workspaces"] = Value::Array(workspaces);
        self.relabel().await?;
        self.wire.send(message).await
    }

    /// Sends only the rows that changed, and nothing when nothing did.
    async fn publish(&mut self) -> Result<()> {
        if self.chat.as_ref().is_some_and(|c| c.agent.is_some()) {
            return self.publish_agent().await;
        }
        let read_only = self.is_read_only();
        let Some(chat) = &mut self.chat else {
            return Ok(());
        };
        let mode = chat.mode();
        let mut status = chat.transcript.status();
        status["type"] = "chat".into();
        status["session"] = json!(chat.session());
        status["draft"] = match &chat.place {
            Place::Draft(workspace) => json!(workspace),
            Place::Session(_) => Value::Null,
        };
        status["open"] = json!(!chat.fresh || chat.session().is_none());
        status["mode"] = json!(MODES.iter().find(|(_, it)| *it == mode).map(|(id, _)| id));
        status["model"] = json!(chat.shown.as_ref().map(|(model, _)| &model.label));
        status["modelName"] = json!(chat.shown.as_ref().map(|(model, _)| &model.name));
        status["tuning"] = json!(chat.shown.as_ref().map(|(_, tuning)| tuning));
        status["readOnly"] = json!(read_only);
        status["checkpointRev"] = json!(chat.checkpoint_rev.load(Ordering::Relaxed));
        status["retry"] = json!(chat
            .session()
            .and_then(|session| self.phones.sessions.retry(session)));
        let rows = chat.transcript.rows();
        let from = match &chat.sent {
            Some((sent, last)) => {
                let same = rows.iter().zip(sent).take_while(|(a, b)| a == b).count();
                if same == rows.len() && same == sent.len() && *last == status {
                    return Ok(());
                }
                same
            }
            None => 0,
        };
        let mut message = status.clone();
        message["from"] = json!(from);
        message["rows"] = json!(rows[from..]);
        let rows = rows.to_vec();
        chat.sent = Some((rows, status));
        self.wire.send(message).await
    }

    async fn publish_agent(&mut self) -> Result<()> {
        let Some(chat) = &mut self.chat else {
            return Ok(());
        };
        let agent = chat.agent.expect("publish_agent called for agent chat");
        let (rows, mut status, open, mode, model, model_name, effort, checkpoint_rev) =
            if let Some(shared) = &chat.agent_session {
                let snap = shared.lock().snapshot();
                (
                    snap.rows,
                    snap.status,
                    snap.open,
                    chat.agent_mode.clone().or(snap.mode),
                    chat.agent_model.clone().or(snap.model),
                    snap.model_name,
                    chat.agent_effort.clone().or(snap.effort),
                    snap.checkpoint_rev,
                )
            } else {
                (
                    Vec::new(),
                    chat.transcript.status(),
                    true,
                    chat.agent_mode.clone().or_else(|| {
                        Some(match agent {
                            AgentKind::ClaudeCode => "default".into(),
                            AgentKind::Codex => "on-request".into(),
                            AgentKind::Antigravity => "ask".into(),
                        })
                    }),
                    chat.agent_model.clone(),
                    chat.agent_model.clone(),
                    chat.agent_effort.clone(),
                    0,
                )
            };

        status["type"] = "chat".into();
        status["session"] = json!(chat.session());
        status["draft"] = match &chat.place {
            Place::Draft(workspace) => json!(workspace),
            Place::Session(_) => Value::Null,
        };
        status["open"] = json!(open);
        status["agent"] = json!(agent.as_str());
        status["mode"] = json!(mode);
        status["model"] = json!(model);
        status["modelName"] = json!(model_name.or(model.clone()));
        status["tuning"] = match (agent, &effort) {
            (AgentKind::Codex, effort_val) => json!({
                "effort": {
                    "items": ["low", "medium", "high", "xhigh"],
                    "value": effort_val.as_deref().unwrap_or("medium"),
                }
            }),
            _ => Value::Null,
        };
        status["readOnly"] = json!(false);
        status["checkpointRev"] = json!(checkpoint_rev);
        status["retry"] = Value::Null;

        let from = match &chat.sent {
            Some((sent, last)) => {
                let same = rows.iter().zip(sent).take_while(|(a, b)| a == b).count();
                if same == rows.len() && same == sent.len() && *last == status {
                    return Ok(());
                }
                same
            }
            None => 0,
        };
        let mut message = status.clone();
        message["from"] = json!(from);
        message["rows"] = json!(rows[from..]);
        chat.sent = Some((rows, status));
        self.wire.send(message).await
    }
}

enum Heard {
    Cursor(Box<Option<Result<pb::AgentHostSessionEvent>>>),
    AgentChanged,
}

/// The next event of the conversation on screen; waits forever when there is none.
async fn heard(chat: &mut Option<Chat>) -> Heard {
    if let Some(notify) = chat.as_mut().and_then(|c| c.agent_notify.as_mut()) {
        let _ = notify.changed().await;
        return Heard::AgentChanged;
    }
    match chat.as_mut().and_then(|chat| chat.events.as_mut()) {
        Some(events) => Heard::Cursor(Box::new(events.next().await)),
        None => std::future::pending().await,
    }
}

/// The kind an approval asks for, in the same words the phone's page uses.
fn approval_kind(asked: &pb::AgentHostTurnAwaitingInput) -> Option<&'static str> {
    use pb::agent_host_approval_operation::Details;
    use pb::agent_host_turn_awaiting_input::Question;
    use pb::interaction_query::Query;
    match &asked.question {
        Some(Question::ExecApproval(request)) => match request
            .operation
            .as_ref()
            .and_then(|operation| operation.details.as_ref())
        {
            Some(Details::Shell(_)) => Some("command"),
            Some(Details::Write(_)) => Some("write"),
            Some(Details::Read(_)) => Some("read"),
            Some(Details::Delete(_)) => Some("delete"),
            Some(Details::Mcp(_)) => Some("mcp"),
            None => None,
        },
        Some(Question::InteractionQuery(query)) => match &query.query {
            Some(Query::WebSearchRequestQuery(_)) => Some("web_search"),
            Some(Query::WebFetchRequestQuery(_)) => Some("web_fetch"),
            Some(Query::SwitchModeRequestQuery(_)) => Some("switch_mode"),
            Some(Query::CreatePlanRequestQuery(_)) => Some("plan"),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
#[path = "web_tests.rs"]
mod tests;
