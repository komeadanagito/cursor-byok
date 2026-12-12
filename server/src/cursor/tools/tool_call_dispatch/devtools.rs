//! Runs injected desktop tools and renders their results as native Cursor MCP calls.

use std::{
    path::PathBuf,
    process::Stdio,
    time::{Duration, Instant},
};

use base64::Engine;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

use crate::{
    cursor::tools::{
        browser_bridge, codec, devtools,
        runtime::{self, CursorToolRuntime, ExecContext, PendingInteraction, WorkspaceLocation},
        tool_call_result::{self as result, ToolCompletion, ToolResultSender},
    },
    model::{ToolCall, ToolResult},
    store::Store,
    Error, Result,
};

use super::{pb, ToolStart};

const QUESTION: &str = "byok-desktop-command";
const ALLOW: &str = "allow-conversation";

pub(super) fn is_local_mcp(call: &ToolCall) -> bool {
    super::normalized(&call.name) == "callmcptool"
        && call.arguments.get("server").and_then(Value::as_str) == Some(devtools::SERVER)
}

pub(in crate::cursor::tools) fn is_local_run(call: &ToolCall) -> bool {
    devtools::is_local_run_call(call)
}

pub(super) async fn start(
    runtime: &CursorToolRuntime,
    results: &ToolResultSender,
    store: Option<&Store>,
    call: &ToolCall,
    context: &ExecContext,
) -> Result<ToolStart> {
    let (name, arguments) = tool_arguments(call)?;
    if !devtools::has_tool(name) {
        return Err(Error::Protocol(format!(
            "Unknown {} tool: {name}",
            devtools::SERVER
        )));
    }
    if is_local_run(call) {
        return start_local_run(runtime, store, call, context, arguments, |call, command| {
            execute(results, call, command, runtime::now_ms());
        })
        .await;
    }
    let call = call.clone();
    let sender = results.clone();
    let (name, arguments) = (name.to_string(), arguments.clone());
    let started = runtime::now_ms();
    tokio::spawn(async move {
        let outcome = browser_bridge::BRIDGE.call(name, arguments).await;
        send_mcp(&sender, &call, started, outcome);
    });
    Ok(ToolStart::pending())
}

pub(super) async fn start_local_run(
    runtime: &CursorToolRuntime,
    store: Option<&Store>,
    call: &ToolCall,
    context: &ExecContext,
    arguments: &Value,
    dispatch: impl FnOnce(ToolCall, LocalCommand),
) -> Result<ToolStart> {
    let local = LocalCommand::new(arguments)?;
    let mut call = call.clone();
    // Resolve the cwd before showing it so approval and execution share the same input.
    call.arguments["arguments"]["cwd"] = json!(local.cwd);
    let scope = conversation_scope(context);
    let granted = match scope.as_deref() {
        Some(scope) => runtime.local_command_grants.lock().await.contains(scope),
        None => false,
    };
    let messages = if granted || ssh_host_auto_allowed(store, context).await {
        let started = codec::tool_started(&call, None)?;
        dispatch(call, local);
        vec![started]
    } else {
        let id = runtime.reserve_scoped_interaction(&call, "", scope).await?;
        let question = approval_question(&call, desktop_chinese(store).await)?;
        vec![
            codec::tool_started(&question, None)?,
            codec::tool_query(id, &question)?,
        ]
    };
    Ok(ToolStart {
        messages,
        completion: None,
    })
}

pub(super) async fn resume(
    runtime: &CursorToolRuntime,
    results: &ToolResultSender,
    store: Option<&Store>,
    pending: PendingInteraction,
    response: &pb::InteractionResponse,
) -> Result<ToolStart> {
    let mut messages = settle_question(&pending, response, desktop_chinese(store).await)?;
    if !selected(response, ALLOW) {
        return Ok(ToolStart {
            messages,
            completion: Some(local_run_rejected(
                &pending.call,
                "Desktop command was not approved.".into(),
            )),
        });
    }
    let local = match LocalCommand::new(tool_arguments(&pending.call)?.1) {
        Ok(local) => local,
        Err(error) => {
            return Ok(ToolStart {
                messages,
                completion: Some(local_run_error(
                    &pending.call,
                    pending.started_at_ms,
                    error.to_string(),
                )),
            });
        }
    };
    if let Some(scope) = pending.local_command_scope {
        let mut grants = runtime.local_command_grants.lock().await;
        if grants.len() >= 256 {
            grants.clear();
        }
        grants.insert(scope);
    }
    messages.push(codec::tool_started(&pending.call, None)?);
    execute(results, pending.call, local, pending.started_at_ms);
    Ok(ToolStart {
        messages,
        completion: None,
    })
}

fn conversation_scope(context: &ExecContext) -> Option<String> {
    let scope = if !context.root_conversation_id.is_empty() {
        context.root_conversation_id.as_str()
    } else {
        context.conversation_id.as_str()
    };
    (!scope.is_empty()).then(|| scope.to_owned())
}

async fn ssh_host_auto_allowed(store: Option<&Store>, context: &ExecContext) -> bool {
    let (Some(store), WorkspaceLocation::Ssh(host)) = (store, &context.workspace_location) else {
        return false;
    };
    store
        .local_run_settings()
        .await
        .is_ok_and(|settings| settings.allows_ssh_host(host))
}

fn execute(results: &ToolResultSender, call: ToolCall, local: LocalCommand, started: u64) {
    let sender = results.clone();
    tokio::spawn(async move {
        let outcome = local.run().await;
        let completion = match outcome {
            Ok(output) => complete_local_run(&call, started, output),
            Err(error) => Ok(local_run_error(&call, started, error)),
        };
        match completion {
            Ok(value) => sender.send(value),
            Err(error) => sender.send_error(error),
        }
    });
}

/// Whether the desktop interface is in Chinese, so the approval question the
/// user answers in Cursor is written in it. Without a store (tests, direct
/// dispatch) the question is English.
async fn desktop_chinese(store: Option<&Store>) -> bool {
    let Some(store) = store else {
        return false;
    };
    store
        .desktop_settings()
        .await
        .map(|settings| settings.language.to_lowercase().starts_with("zh"))
        .unwrap_or(false)
}

/// The approval is a separate card: Cursor finds a question's card by its call
/// id, and the local_run call's id already belongs to an MCP card, which cannot
/// display a question.
fn approval_question(call: &ToolCall, chinese: bool) -> Result<ToolCall> {
    let arguments = tool_arguments(call)?.1;
    let text = |name: &str| {
        arguments
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let mut question = call.clone();
    question.call_id = format!("{}-approval", call.call_id);
    question.name = "AskQuestion".into();
    question.arguments = if chinese {
        json!({"title":"允许在当前对话执行本机命令？", "questions":[{
            "id": QUESTION,
            "prompt": format!("允许后，本次对话内的后续本机命令将自动放行。\n电脑目录：{}\n命令：\n{}", text("cwd"), text("command")),
            "options":[{"id": ALLOW,"label":"允许本对话执行本机命令"},{"id":"deny","label":"拒绝"}]
        }]})
    } else {
        json!({"title":"Allow desktop commands in this chat?", "questions":[{
            "id": QUESTION,
            "prompt": format!("Once allowed, Agent can run desktop commands for the rest of this chat.\nDesktop directory: {}\nCommand:\n{}", text("cwd"), text("command")),
            "options":[{"id": ALLOW,"label":"Allow desktop commands in this chat"},{"id":"deny","label":"Reject"}]
        }]})
    };
    question.arguments_text = question.arguments.to_string();
    Ok(question)
}

/// Cursor interrupts the run to redeliver an answer whose question card is not
/// completed within 30 seconds, so the card settles before the command runs.
fn settle_question(
    pending: &PendingInteraction,
    response: &pb::InteractionResponse,
    chinese: bool,
) -> Result<Vec<pb::AgentServerMessage>> {
    use pb::interaction_response::Result::AskQuestionInteractionResponse;
    if !matches!(response.result.as_ref(), Some(AskQuestionInteractionResponse(reply)) if reply.result.is_some())
    {
        return Ok(Vec::new());
    }
    let question = approval_question(&pending.call, chinese)?;
    let completion = result::from_interaction(
        PendingInteraction {
            call: question.clone(),
            started_at_ms: pending.started_at_ms,
            project_folder: pending.project_folder.clone(),
            local_command_scope: None,
        },
        response,
    )?;
    Ok(vec![codec::tool_completed(&question, &completion)])
}

fn selected(response: &pb::InteractionResponse, option: &str) -> bool {
    use pb::{
        ask_question_result::Result::Success,
        interaction_response::Result::AskQuestionInteractionResponse,
    };
    matches!(response.result.as_ref(), Some(AskQuestionInteractionResponse(reply)) if
        matches!(reply.result.as_ref().and_then(|result| result.result.as_ref()),
            Some(Success(success)) if matches!(success.answers.as_slice(), [answer] if
                answer.question_id == QUESTION && answer.selected_option_ids == [option])))
}

fn tool_arguments(call: &ToolCall) -> Result<(&str, &Value)> {
    let name = call
        .arguments
        .get("toolName")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Protocol("cursor-devtools requires toolName".into()))?;
    let args = call
        .arguments
        .get("arguments")
        .filter(|value| value.is_object())
        .ok_or_else(|| Error::Protocol("cursor-devtools requires an arguments object".into()))?;
    Ok((name, args))
}

fn send_mcp(
    sender: &ToolResultSender,
    call: &ToolCall,
    started: u64,
    outcome: std::result::Result<Value, String>,
) {
    let completion = match outcome {
        Ok(value) => complete_mcp(call, started, value),
        Err(error) => result::mcp_failure(call, error),
    };
    match completion {
        Ok(value) => sender.send(value),
        Err(error) => sender.send_error(error),
    }
}

fn complete_local_run(
    call: &ToolCall,
    started: u64,
    output: LocalCommandOutput,
) -> Result<ToolCompletion> {
    let content = serde_json::to_string(&json!({
        "exit_code": output.exit_code,
        "stdout": output.stdout,
        "stderr": output.stderr,
    }))?;
    let interleaved = interleaved_output(&output.stdout, &output.stderr);
    let elapsed_ms = output.elapsed_ms.min(i32::MAX as u64) as i32;
    let shell_result = if output.exit_code == Some(0) {
        pb::shell_result::Result::Success(pb::ShellSuccess {
            command: output.command,
            working_directory: output.cwd,
            exit_code: 0,
            stdout: output.stdout,
            stderr: output.stderr,
            execution_time: elapsed_ms,
            interleaved_output: interleaved,
            local_execution_time_ms: Some(elapsed_ms),
            ..Default::default()
        })
    } else {
        pb::shell_result::Result::Failure(pb::ShellFailure {
            command: output.command,
            working_directory: output.cwd,
            exit_code: output.exit_code.unwrap_or(-1),
            stdout: output.stdout,
            stderr: output.stderr,
            execution_time: elapsed_ms,
            interleaved_output: interleaved,
            local_execution_time_ms: Some(elapsed_ms),
            ..Default::default()
        })
    };
    let tool = pb::tool_call::Tool::ShellToolCall(devtools::local_run_shell_call(
        call,
        Some(pb::ShellResult {
            result: Some(shell_result),
            ..Default::default()
        }),
    ));
    Ok(ToolCompletion::new(
        call,
        started,
        ToolResult {
            call_id: call.call_id.clone(),
            content,
            is_error: false,
            parts: Vec::new(),
            image: None,
        },
        tool,
    ))
}

fn local_run_rejected(call: &ToolCall, reason: String) -> ToolCompletion {
    let shell = devtools::local_run_shell_call(call, None);
    let (command, working_directory) = shell
        .args
        .as_ref()
        .map(|args| (args.command.clone(), args.working_directory.clone()))
        .unwrap_or_default();
    let tool = pb::tool_call::Tool::ShellToolCall(devtools::local_run_shell_call(
        call,
        Some(pb::ShellResult {
            result: Some(pb::shell_result::Result::Rejected(pb::ShellRejected {
                command,
                working_directory,
                reason: reason.clone(),
                is_readonly: false,
            })),
            ..Default::default()
        }),
    ));
    ToolCompletion::new(
        call,
        runtime::now_ms(),
        ToolResult {
            call_id: call.call_id.clone(),
            content: reason,
            is_error: true,
            parts: Vec::new(),
            image: None,
        },
        tool,
    )
}

fn local_run_error(call: &ToolCall, started: u64, error: String) -> ToolCompletion {
    let shell = devtools::local_run_shell_call(call, None);
    let (command, working_directory) = shell
        .args
        .as_ref()
        .map(|args| (args.command.clone(), args.working_directory.clone()))
        .unwrap_or_default();
    let tool = pb::tool_call::Tool::ShellToolCall(devtools::local_run_shell_call(
        call,
        Some(pb::ShellResult {
            result: Some(pb::shell_result::Result::Failure(pb::ShellFailure {
                command,
                working_directory,
                exit_code: -1,
                stderr: error.clone(),
                interleaved_output: Some(error.clone()),
                ..Default::default()
            })),
            ..Default::default()
        }),
    ));
    ToolCompletion::new(
        call,
        started,
        ToolResult {
            call_id: call.call_id.clone(),
            content: error,
            is_error: true,
            parts: Vec::new(),
            image: None,
        },
        tool,
    )
}

fn interleaved_output(stdout: &str, stderr: &str) -> Option<String> {
    match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => None,
        (false, true) => Some(stdout.to_owned()),
        (true, false) => Some(stderr.to_owned()),
        (false, false) => Some(if stdout.ends_with('\n') {
            format!("{stdout}{stderr}")
        } else {
            format!("{stdout}\n{stderr}")
        }),
    }
}

fn complete_mcp(call: &ToolCall, started: u64, value: Value) -> Result<ToolCompletion> {
    use pb::mcp_tool_result_content_item::Content;
    let (tool, args) = tool_arguments(call)?;
    let screenshot =
        tool == "browser_read" && args.get("action").and_then(Value::as_str) == Some("screenshot");
    let rendered = if screenshot {
        let image = value.get("png").and_then(Value::as_str).ok_or_else(|| {
            Error::Protocol("Chrome screenshot reply requires a png string".into())
        })?;
        let data = base64::engine::general_purpose::STANDARD
            .decode(image)
            .map_err(|error| Error::Protocol(format!("Chrome screenshot base64: {error}")))?;
        Content::Image(pb::McpImageContent {
            mime_type: "image/png".into(),
            data,
        })
    } else {
        Content::Text(pb::McpTextContent {
            text: serde_json::to_string(&value)?,
            output_location: None,
        })
    };
    let wire = pb::exec_client_message::Message::McpResult(pb::McpResult {
        result: Some(pb::mcp_result::Result::Success(pb::McpSuccess {
            content: vec![pb::McpToolResultContentItem {
                content: Some(rendered),
            }],
            ..Default::default()
        })),
    });
    result::from_exec(
        runtime::PendingExec {
            call: call.clone(),
            context: ExecContext::default(),
            started_at_ms: started,
            stdout: String::new(),
            stderr: String::new(),
            stage: runtime::ExecStage::Direct,
        },
        &wire,
    )
}

pub(super) struct LocalCommand {
    command: String,
    cwd: PathBuf,
    timeout: Duration,
}

struct LocalCommandOutput {
    command: String,
    cwd: String,
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
    elapsed_ms: u64,
}

impl LocalCommand {
    fn new(args: &Value) -> Result<Self> {
        let command = args
            .get("command")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| Error::Protocol("local_run requires a nonempty command".into()))?;
        let cwd = match args.get("cwd").and_then(Value::as_str) {
            Some(cwd) => PathBuf::from(cwd),
            None => dirs::home_dir().ok_or_else(|| {
                Error::Config("Cannot resolve the desktop user's home directory".into())
            })?,
        };
        if !cwd.is_absolute() || !cwd.is_dir() {
            return Err(Error::Protocol(format!(
                "local_run requires a desktop directory: {}",
                cwd.display()
            )));
        }
        let cwd = cwd.canonicalize()?;
        let timeout = args
            .get("timeout")
            .and_then(Value::as_u64)
            .unwrap_or(120)
            .clamp(1, 1800);
        Ok(Self {
            command: command.into(),
            cwd,
            timeout: Duration::from_secs(timeout),
        })
    }

    async fn run(self) -> std::result::Result<LocalCommandOutput, String> {
        let started = Instant::now();
        #[cfg(unix)]
        let mut command = {
            let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into());
            let mut command = Command::new(shell);
            command.args(["-lc", &self.command]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("powershell.exe");
            command.args(["-NoProfile", "-NonInteractive", "-Command", &self.command]);
            command
        };
        let mut child = command
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("Start desktop command: {error}"))?;
        let (stdout, stderr) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let (status, stdout, stderr) = tokio::time::timeout(self.timeout, async {
            tokio::try_join!(child.wait(), tail(stdout), tail(stderr))
        })
        .await
        .map_err(|_| "Desktop command timed out")?
        .map_err(|error| format!("Read desktop command result: {error}"))?;
        Ok(LocalCommandOutput {
            command: self.command,
            cwd: self.cwd.to_string_lossy().into_owned(),
            exit_code: status.code(),
            stdout,
            stderr,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }
}

async fn tail(mut reader: impl AsyncRead + Unpin) -> std::io::Result<String> {
    const LIMIT: usize = 15_000;
    let mut result = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let count = reader.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        result.extend_from_slice(&buffer[..count]);
        if result.len() > LIMIT {
            result.drain(..result.len() - LIMIT);
        }
    }
    Ok(String::from_utf8_lossy(&result).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluating_an_object_with_a_png_field_preserves_its_json() {
        let arguments = json!({"server":devtools::SERVER, "toolName":"browser_read", "arguments":{"action":"evaluate"}});
        let call = ToolCall {
            index: 0,
            call_id: "read".into(),
            model_call_id: "read".into(),
            name: "CallMcpTool".into(),
            arguments_text: arguments.to_string(),
            arguments,
            argument_error: None,
        };
        let value = json!({"png":"not image data", "count":2});
        let completed = complete_mcp(&call, 1, value.clone()).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&completed.result().content).unwrap(),
            value
        );
    }
}
