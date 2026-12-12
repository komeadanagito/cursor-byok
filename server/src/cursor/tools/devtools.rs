//! Publishes the stable tool directory for BYOK's desktop DevTools MCP.

use serde::Deserialize;
use serde_json::Value;
use std::sync::LazyLock;

use crate::cursor::protocol::proto::agent::v1 as pb;

pub(crate) const SERVER: &str = "cursor-devtools";

#[derive(Deserialize)]
struct Tool {
    name: String,
    description: String,
    schema: Value,
}

static TOOLS: LazyLock<Vec<pb::McpToolDescriptor>> = LazyLock::new(|| {
    let tools: Vec<Tool> =
        serde_json::from_str(include_str!("../../../prompt/cursor/devtools.json"))
            .expect("built-in DevTools catalog must be valid JSON");
    tools
        .into_iter()
        .map(|tool| pb::McpToolDescriptor {
            tool_name: tool.name,
            description: Some(tool.description),
            input_schema_json: Some(tool.schema.to_string()),
            ..Default::default()
        })
        .collect()
});

/// Card titles are presentation only; never substitute them for MCP dispatch names.
pub(crate) fn card_title(server: &str, tool: &str) -> Option<&'static str> {
    if server != SERVER {
        return None;
    }
    Some(match tool {
        "local_run" => "在本机运行命令",
        "browser_nav" => "打开网页",
        "browser_act" => "操作网页",
        "browser_read" => "读取网页",
        "browser_network" => "检查网络请求",
        "browser_performance" => "分析网页性能",
        "browser_memory" => "检查内存",
        "browser_debug" => "调试网页",
        "browser_sources" => "查看网页源码",
        "browser_element" => "检查网页元素",
        "browser_emulate" => "模拟设备",
        "browser_coverage" => "检查代码覆盖率",
        "browser_intercept" => "管理请求拦截",
        "browser_storage" => "查看网页存储",
        "browser_history" => "查看浏览记录",
        "browser_steps" => "运行浏览器步骤",
        _ => return None,
    })
}

/// Presentation metadata for a `cursor-devtools` tool card. Never used for dispatch.
pub(crate) struct CardPresentation {
    pub(crate) tool_name: String,
    pub(crate) display_name: String,
    pub(crate) description: String,
    pub(crate) args: serde_json::Map<String, Value>,
}

fn str_arg<'a>(map: &'a serde_json::Map<String, Value>, key: &str) -> &'a str {
    map.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Maps `cursor-devtools` calls onto Grok Build's native browser-action cards
/// (which render localized action verbs, details, and inline screenshots) or
/// standard MCP cards (with server icon + Chinese title, avoiding the bare
/// `browser_*` fallback that drops details).
pub(crate) fn card_presentation(
    server: &str,
    tool: &str,
    arguments: Option<&serde_json::Map<String, Value>>,
) -> Option<CardPresentation> {
    let title = card_title(server, tool)?;
    let mut args = arguments.cloned().unwrap_or_default();
    let tool_name: &str = match tool {
        "browser_nav" => match str_arg(&args, "action") {
            "list" => "browser_tabs",
            "open" => {
                if !str_arg(&args, "url").is_empty() {
                    "browser_navigate"
                } else {
                    "browser_new_tab"
                }
            }
            "navigate" => "browser_navigate",
            "select" => "browser_switch_tab",
            "reload" => "browser_reload",
            "back" => "browser_navigate_back",
            "forward" => "browser_navigate_forward",
            "close" => "browser_close_tab",
            _ if !str_arg(&args, "url").is_empty() => "browser_navigate",
            _ => "browser_tabs",
        },
        "browser_read" => match str_arg(&args, "action") {
            "screenshot" => "browser_take_screenshot",
            "evaluate" => "browser_evaluate",
            _ => "browser_snapshot",
        },
        "browser_act" => {
            let first_step = args
                .get("steps")
                .and_then(Value::as_array)
                .and_then(|steps| steps.first())
                .and_then(Value::as_object)
                .cloned();
            match first_step
                .as_ref()
                .and_then(|step| step.get("action"))
                .and_then(Value::as_str)
            {
                Some("click") => {
                    if let Some(selector) = first_step
                        .as_ref()
                        .and_then(|step| step.get("selector"))
                        .cloned()
                    {
                        args.entry("element").or_insert(selector);
                    }
                    "browser_click"
                }
                Some("input") => {
                    if let Some(step) = first_step.as_ref() {
                        if let Some(text) = step.get("text").cloned() {
                            args.entry("text").or_insert(text);
                        }
                        if let Some(selector) = step.get("selector").cloned() {
                            args.entry("element").or_insert(selector);
                        }
                    }
                    "browser_type"
                }
                Some("key") => {
                    if let Some(key) = first_step
                        .as_ref()
                        .and_then(|step| step.get("key"))
                        .cloned()
                    {
                        args.entry("key").or_insert(key);
                    }
                    "browser_press_key"
                }
                Some("scroll") => "browser_scroll",
                Some("wait") => {
                    if let Some(text) = first_step
                        .as_ref()
                        .and_then(|step| step.get("text"))
                        .cloned()
                    {
                        args.entry("text").or_insert(text);
                    }
                    "browser_wait"
                }
                Some("dialog") => {
                    if let Some(accept) = first_step
                        .as_ref()
                        .and_then(|step| step.get("accept"))
                        .cloned()
                    {
                        args.entry("accept").or_insert(accept);
                    }
                    "browser_handle_dialog"
                }
                _ => title,
            }
        }
        "browser_network" => "browser_network_requests",
        "browser_history" => match str_arg(&args, "kind") {
            "console" => "browser_console_messages",
            "network" => "browser_network_requests",
            _ => title,
        },
        "browser_performance" => match str_arg(&args, "action") {
            "start" => "browser_profile_start",
            "stop" => "browser_profile_stop",
            _ => title,
        },
        "browser_emulate" => {
            if args.contains_key("width") && args.contains_key("height") {
                "browser_resize"
            } else {
                title
            }
        }
        _ => title,
    };
    Some(CardPresentation {
        tool_name: tool_name.into(),
        display_name: title.into(),
        description: title.into(),
        args,
    })
}

pub(crate) fn is_local_run_call(call: &crate::model::ToolCall) -> bool {
    super::normalized(&call.name) == "callmcptool"
        && call.arguments.get("server").and_then(Value::as_str) == Some(SERVER)
        && call.arguments.get("toolName").and_then(Value::as_str) == Some("local_run")
}

/// Renders a `local_run` call as a native `ShellToolCall` so Grok Build shows
/// the terminal icon, command header, local directory badge, and native
/// terminal output instead of raw MCP JSON.
pub(crate) fn local_run_shell_call(
    call: &crate::model::ToolCall,
    result: Option<pb::ShellResult>,
) -> pb::ShellToolCall {
    let args = call.arguments.get("arguments").and_then(Value::as_object);
    let command = args
        .and_then(|map| map.get("command"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let working_directory = args
        .and_then(|map| map.get("cwd"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let description = Some(local_run_label(&working_directory));
    pb::ShellToolCall {
        description: description.clone(),
        args: Some(pb::ShellArgs {
            command,
            working_directory,
            description,
            tool_call_id: call.call_id.clone(),
            ..Default::default()
        }),
        result,
    }
}

fn local_run_label(cwd: &str) -> String {
    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        return "本机终端".into();
    }
    let display = dirs::home_dir()
        .and_then(|home| {
            let home_str = home.to_string_lossy();
            trimmed.strip_prefix(home_str.as_ref()).map(|rest| {
                if rest.is_empty() {
                    "~".to_owned()
                } else {
                    format!("~{rest}")
                }
            })
        })
        .unwrap_or_else(|| trimmed.to_owned());
    format!("本机 · {display}")
}

pub(crate) fn has_tool(name: &str) -> bool {
    TOOLS.iter().any(|tool| tool.tool_name == name)
}

pub(crate) fn inject(context: &mut pb::RequestContext) {
    let options = context
        .mcp_meta_tool_options
        .get_or_insert_with(Default::default);
    options
        .mcp_descriptors
        .retain(|server| server.server_identifier != SERVER);
    options.mcp_descriptors.push(descriptor());
}

pub(crate) fn descriptor() -> pb::McpDescriptor {
    pb::McpDescriptor {
        server_name: "Cursor DevTools (desktop)".into(),
        server_identifier: SERVER.into(),
        server_use_instructions: Some(include_str!("../../../prompt/cursor/devtools.md").into()),
        tools: TOOLS.clone(),
        ..Default::default()
    }
}
