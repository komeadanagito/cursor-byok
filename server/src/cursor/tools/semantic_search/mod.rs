//! Runs SemanticSearch on the machine that holds the code, through Cursor's Exec channel.
//!
//! Index or search → (assets absent) → deliver and verify → run on the workspace host.

mod command;
mod package;
mod result;
mod warmup;

use std::collections::VecDeque;

use tokio::sync::OwnedMutexGuard;

use crate::{cursor::protocol::proto::agent::v1 as pb, model::ToolCall, Result};

use super::{
    codec::{self, ClientExecEvent},
    runtime::{now_ms, CursorToolRuntime, ExecContext, PendingExec},
    tool_call_result::ToolCompletion,
};
use command::{Installed, Missing};

pub use package::SemanticPackage;
pub(crate) use result::failed;
pub(crate) use warmup::IndexWarmups;
use warmup::Warmup;

const DEFAULT_TOP_K: u64 = 5;
const MAX_TOP_K: u64 = 20;

/// Held by the one call that is installing; calls beside it wait and look again.
type InstallTurn = OwnedMutexGuard<()>;

pub(crate) struct SearchStage {
    phase: Phase,
    warmup: Option<Warmup>,
}

impl SearchStage {
    pub(crate) fn is_warmup(&self) -> bool {
        self.warmup.is_some()
    }
}

enum Phase {
    Search(Option<InstallTurn>),
    Deliver(Install, VecDeque<(String, Vec<u8>)>),
    InstallAndRun(Install),
}

struct Install {
    _turn: InstallTurn,
    files: Vec<Installed>,
}

/// A terminal answer from Cursor to one step of a search.
pub struct SearchReply {
    entry: PendingExec,
    answer: Answer,
    /// Stands for the call while no Exec does, so interrupting the run ends it.
    slot: u32,
}

enum Answer {
    Exited { code: u32, aborted: bool },
    Written,
    Refused(String),
}

pub(crate) enum Step {
    Send(Box<pb::AgentServerMessage>),
    Complete(Box<ToolCompletion>),
    Interrupted,
}

pub(super) async fn warm(
    runtime: &CursorToolRuntime,
    package: &SemanticPackage,
    context: &ExecContext,
) -> Vec<pb::AgentServerMessage> {
    if context.semantic_search_disabled || supported(context).is_err() {
        return Vec::new();
    }
    let mut messages = Vec::new();
    for root in &context.workspace_paths {
        if !root.starts_with('/') {
            continue;
        }
        let Some(warmup) = runtime.index_warmups.begin(root) else {
            continue;
        };
        let call = ToolCall {
            index: 0,
            call_id: format!("semantic-index-{}", uuid::Uuid::new_v4()),
            model_call_id: String::new(),
            name: "SemanticSearch".into(),
            arguments_text: String::new(),
            arguments: serde_json::Value::Null,
            argument_error: None,
        };
        let stage = SearchStage {
            phase: Phase::Search(None),
            warmup: Some(warmup),
        };
        match start_exec(runtime, package, &call, context, stage, now_ms()).await {
            Ok(message) => messages.push(message),
            Err(error) => tracing::debug!(%root, %error, "cannot start semantic indexing"),
        }
    }
    messages
}

pub(crate) async fn start(
    runtime: &CursorToolRuntime,
    package: &SemanticPackage,
    call: &ToolCall,
    context: &ExecContext,
) -> Result<std::result::Result<pb::AgentServerMessage, ToolCompletion>> {
    let started_at_ms = now_ms();
    let outcome = supported(context)
        .and_then(|()| target_directory(call, context))
        .and_then(|root| {
            runtime
                .index_warmups
                .fallback(root)
                .map_or(Ok(()), |reason| Err(reason.into()))
        });
    match outcome {
        Ok(()) => {
            let stage = SearchStage {
                phase: Phase::Search(None),
                warmup: None,
            };
            match start_exec(runtime, package, call, context, stage, started_at_ms).await {
                Ok(message) => Ok(Ok(message)),
                Err(error) => Ok(Err(failed(call, started_at_ms, error)?)),
            }
        }
        Err(error) => Ok(Err(failed(call, started_at_ms, error)?)),
    }
}

async fn start_exec(
    runtime: &CursorToolRuntime,
    package: &SemanticPackage,
    call: &ToolCall,
    context: &ExecContext,
    stage: SearchStage,
    started_at_ms: u64,
) -> std::result::Result<pb::AgentServerMessage, String> {
    let message = exec_message(&stage, package, call, context)?;
    let id = runtime
        .reserve_search(call, context, stage, started_at_ms)
        .await
        .map_err(|error| error.to_string())?;
    Ok(codec::exec_message(id, call, message))
}

/// Takes one Exec answer of a search. Nothing here blocks the conversation:
/// preparing the next step, which may download, happens in [`advance`].
pub(crate) async fn receive(
    id: u32,
    message: &pb::exec_client_message::Message,
    runtime: &CursorToolRuntime,
) -> Result<ClientExecEvent> {
    use pb::{exec_client_message::Message, shell_stream::Event, write_result::Result as Write};

    let answer = match message {
        Message::ShellStream(stream) => match stream.event.as_ref() {
            // The command is hidden, so its output never becomes a card update.
            Some(Event::Stdout(value)) => {
                runtime.append_stdout(id, &value.data).await;
                return Ok(ClientExecEvent::Pending);
            }
            Some(Event::Stderr(value)) => {
                runtime.append_stderr(id, &value.data).await;
                return Ok(ClientExecEvent::Pending);
            }
            Some(Event::Start(_)) | Some(Event::HookContext(_)) | None => {
                return Ok(ClientExecEvent::Pending)
            }
            Some(Event::Exit(exit)) => Answer::Exited {
                code: exit.code,
                aborted: exit.aborted,
            },
            Some(Event::Rejected(value)) => {
                Answer::Refused(format!("the command was rejected: {}", value.reason))
            }
            Some(Event::PermissionDenied(value)) => {
                Answer::Refused(format!("permission denied: {}", value.error))
            }
            Some(Event::SandboxUnsupported(value)) => {
                Answer::Refused(format!("the sandbox refused it: {}", value.reason))
            }
            Some(Event::Backgrounded(_)) => {
                Answer::Refused("the command was moved to the background".into())
            }
        },
        Message::WriteResult(result) => match result.result.as_ref() {
            Some(Write::Success(_)) => Answer::Written,
            Some(Write::Rejected(value)) => {
                Answer::Refused(format!("the write was rejected: {}", value.reason))
            }
            Some(Write::PermissionDenied(value)) => {
                Answer::Refused(format!("permission denied: {}", value.error))
            }
            Some(Write::NoSpace(_)) => Answer::Refused("no space left on the device".into()),
            Some(Write::Error(value)) => Answer::Refused(value.error.clone()),
            None => Answer::Refused("the write returned no result".into()),
        },
        _ => Answer::Refused("Cursor returned an unexpected result".into()),
    };
    let Some(call) = runtime.exec_call(id).await else {
        return Ok(ClientExecEvent::Pending);
    };
    let slot = runtime.reserve_interaction(&call, "").await?;
    let Some(entry) = runtime.take_exec(id).await else {
        runtime.discard_interaction(slot).await;
        return Ok(ClientExecEvent::Pending);
    };
    Ok(ClientExecEvent::Search(Box::new(SearchReply {
        entry,
        answer,
        slot,
    })))
}

/// Decides what follows an answer.
pub(crate) async fn advance(
    reply: SearchReply,
    runtime: &CursorToolRuntime,
    package: &SemanticPackage,
) -> Result<Step> {
    let SearchReply {
        entry,
        answer,
        slot,
    } = reply;
    let PendingExec {
        call,
        context,
        started_at_ms,
        stdout,
        stderr,
        stage,
    } = entry;
    let Some(mut stage) = stage.into_search() else {
        runtime.discard_interaction(slot).await;
        return Ok(Step::Interrupted);
    };
    let outcome = match next(stage.phase, answer, &stdout, &stderr, runtime, package).await {
        Ok(Next::Phase(phase)) => {
            // Reserve the next Exec before consuming the slot, so an interrupt always finds one.
            stage.phase = phase;
            match exec_message(&stage, package, &call, &context) {
                Ok(message) => {
                    let id = runtime
                        .reserve_search(&call, &context, stage, started_at_ms)
                        .await?;
                    if runtime.take_interaction(slot).await.is_none() {
                        runtime.discard_exec(id).await;
                        return Ok(Step::Interrupted);
                    }
                    return Ok(Step::Send(Box::new(codec::exec_message(
                        id, &call, message,
                    ))));
                }
                Err(error) => Err(error),
            }
        }
        Ok(Next::Exited) => Ok(()),
        Err(error) => Err(error),
    };
    if runtime.take_interaction(slot).await.is_none() {
        return Ok(Step::Interrupted);
    }
    if let Some(warmup) = stage.warmup {
        match outcome {
            Ok(()) => warmup.ready(),
            Err(error) => {
                tracing::debug!(root = %warmup.root().display(), %error, "semantic indexing did not finish")
            }
        }
        return Ok(Step::Interrupted);
    }
    let completion = match outcome.and_then(|()| result::parse(&stdout)) {
        Ok(found) => result::found(&call, started_at_ms, found)?,
        Err(error) => failed(
            &call,
            started_at_ms,
            format!("{error}. Use native Grep or Glob to keep searching."),
        )?,
    };
    Ok(Step::Complete(Box::new(completion)))
}

enum Next {
    Exited,
    Phase(Phase),
}

async fn next(
    phase: Phase,
    answer: Answer,
    stdout: &str,
    stderr: &str,
    runtime: &CursorToolRuntime,
    package: &SemanticPackage,
) -> std::result::Result<Next, String> {
    let code = match (&phase, answer) {
        (_, Answer::Refused(reason)) => return Err(format!("SemanticSearch failed: {reason}")),
        (_, Answer::Exited { aborted: true, .. }) => {
            return Err("SemanticSearch was stopped before it finished".into())
        }
        (Phase::Deliver(..), Answer::Written) => None,
        (Phase::Search(_) | Phase::InstallAndRun(_), Answer::Exited { code, .. }) => Some(code),
        _ => return Err("SemanticSearch received an answer to a different step".into()),
    };
    match (phase, code) {
        (Phase::Deliver(install, mut parts), _) => {
            parts.pop_front();
            Ok(Next::Phase(match parts.is_empty() {
                true => Phase::InstallAndRun(install),
                false => Phase::Deliver(install, parts),
            }))
        }
        (_, Some(0)) => Ok(Next::Exited),
        (Phase::Search(turn), Some(command::MISSING)) => {
            let missing = command::parse_missing(stdout)?;
            let turn = match turn {
                Some(turn) => turn,
                None => match runtime.try_install_turn() {
                    Some(turn) => turn,
                    // Another call is installing; what is missing now may not be then.
                    None => {
                        let turn = runtime.install_turn().await;
                        return Ok(Next::Phase(Phase::Search(Some(turn))));
                    }
                },
            };
            deliver(turn, missing, package).await.map(Next::Phase)
        }
        (_, code) => {
            let detail = [stderr.trim(), stdout.trim()]
                .into_iter()
                .find(|text| !text.is_empty())
                .unwrap_or("no output");
            Err(format!(
                "SemanticSearch exited with code {}: {detail}",
                code.unwrap_or_default()
            ))
        }
    }
}

async fn deliver(
    turn: InstallTurn,
    missing: Missing,
    package: &SemanticPackage,
) -> std::result::Result<Phase, String> {
    let deliveries = package
        .deliveries(missing.platform, &missing.files)
        .await
        .map_err(|error| format!("SemanticSearch could not be installed: {error}"))?;
    let mut files = Vec::new();
    let mut parts = VecDeque::new();
    for delivery in deliveries {
        files.push(delivery.installed);
        parts.extend(delivery.parts);
    }
    Ok(Phase::Deliver(Install { _turn: turn, files }, parts))
}

fn exec_message(
    stage: &SearchStage,
    package: &SemanticPackage,
    call: &ToolCall,
    context: &ExecContext,
) -> std::result::Result<pb::exec_server_message::Message, String> {
    let hidden = |command| codec::hidden_shell(call, context, command);
    if let Phase::Deliver(_, parts) = &stage.phase {
        let (name, bytes) = parts
            .front()
            .ok_or("SemanticSearch has no part left to deliver")?;
        let path = format!("{}/{name}", parts_folder(context)?);
        return Ok(codec::file_write(call, path, bytes.clone()));
    }
    let (operation, request) = match &stage.warmup {
        Some(warmup) => ("index", command::index_request(warmup.root())),
        None => ("search", request(call, context)?),
    };
    match &stage.phase {
        Phase::Search(_) => command::run(&package.installation(), &request, operation).map(hidden),
        Phase::InstallAndRun(install) => command::install_and_run(
            &package.installation(),
            &request,
            operation,
            &parts_folder(context)?,
            &install.files,
        )
        .map(hidden),
        Phase::Deliver(_, _) => unreachable!(),
    }
}

/// Cursor lets an agent write under its project folder's `assets` without asking.
fn parts_folder(context: &ExecContext) -> std::result::Result<String, String> {
    match context.project_folder.trim_end_matches('/') {
        "" => Err("SemanticSearch cannot be installed: Cursor named no project folder".into()),
        folder => Ok(format!("{folder}/assets/byok-semantic")),
    }
}

fn supported(context: &ExecContext) -> std::result::Result<(), String> {
    if context.os_version.to_ascii_lowercase().starts_with("win") {
        return Err(
            "SemanticSearch does not run on Windows workspaces. Use Grep and Glob here.".into(),
        );
    }
    Ok(())
}

fn text<'a>(call: &'a ToolCall, name: &str) -> Option<&'a str> {
    call.arguments
        .get(name)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn target_directory<'a>(
    call: &'a ToolCall,
    context: &'a ExecContext,
) -> std::result::Result<&'a str, String> {
    match (
        text(call, "target_directory"),
        context.workspace_paths.as_slice(),
    ) {
        (Some(directory), _) if directory.starts_with('/') => Ok(directory),
        (Some(directory), _) => Err(format!(
            "SemanticSearch target_directory must be an absolute path, got `{directory}`"
        )),
        (None, [root]) => Ok(root),
        (None, []) => Err("SemanticSearch needs target_directory: no workspace is open".into()),
        (None, roots) => Err(format!(
            "SemanticSearch needs target_directory: this workspace has several roots: {}",
            roots.join(", ")
        )),
    }
}

fn request(call: &ToolCall, context: &ExecContext) -> std::result::Result<String, String> {
    let query = text(call, "query").ok_or("SemanticSearch is missing query")?;
    let root = target_directory(call, context)?;
    let top_k = match call.arguments.get("top_k") {
        None | Some(serde_json::Value::Null) => DEFAULT_TOP_K,
        Some(value) => value
            .as_u64()
            .filter(|value| (1..=MAX_TOP_K).contains(value))
            .ok_or_else(|| format!("SemanticSearch top_k must be 1 to {MAX_TOP_K}, got {value}"))?,
    };
    Ok(command::request(query, root, top_k))
}
