//! Compiles rules, skills, MCP metadata, and environment context.
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
};

use prost::Message;
use serde_json::Value;

use crate::{
    cursor::{
        protocol::proto::agent::v1 as pb,
        services::{blob_sync::BlobSynchronizer, context_sync::RequestContextSynchronizer},
        tools::runtime::{McpRoute, McpRoutes},
    },
    model::{normalize_tool_name, ToolDefinition},
    store::BlobId,
    Error, Result,
};

/// Reads the Run's request context the way Cursor sent it.
///
/// With only references, Cursor stages the rules, skills, subagents and MCP
/// parts in its client Blob store under the digest of its own encoding, and
/// the parts are read there by Blob ID (once: the store keeps them under that
/// ID). Asking Cursor to rebuild the whole context instead is a second round
/// trip that Cursor sometimes leaves unanswered, so a turn waited with no
/// reply. Only a background completion carries no context and is rebuilt.
pub async fn hydrate(
    request: &pb::AgentRunRequest,
    blobs: &BlobSynchronizer,
    context_sync: &RequestContextSynchronizer,
) -> Result<pb::RequestContext> {
    let mut context = request_context(request).cloned().unwrap_or_default();
    let Some(parts) = request
        .action
        .as_ref()
        .and_then(|action| action.request_context_parts.as_ref())
    else {
        if is_background_completion(request) {
            return context_sync
                .load(request.conversation_id.as_deref().unwrap_or_default())
                .await;
        }
        return Ok(context);
    };
    // Dual mode sends the whole context inline beside the references and
    // stages nothing; reference-only mode inlines just the dynamic context.
    if parts.dynamic_context.is_none() && request_context(request).is_some() {
        return Ok(context);
    }

    if let Some(part) = decode_part::<pb::RequestContextRulesPart>(
        "rules",
        &parts.rules_blob_id,
        parts.rules_byte_length,
        blobs,
    )
    .await?
    {
        context.rules = part.rules;
        context.non_file_rules = part.non_file_rules;
        context.cloud_rule = part.cloud_rule;
    }
    if let Some(part) = decode_part::<pb::RequestContextSkillsPart>(
        "skills",
        &parts.skills_blob_id,
        parts.skills_byte_length,
        blobs,
    )
    .await?
    {
        context.agent_skills = part.agent_skills;
        context.skill_options = part.skill_options;
    }
    if let Some(part) = decode_part::<pb::RequestContextSubagentsPart>(
        "subagents",
        &parts.subagents_blob_id,
        parts.subagents_byte_length,
        blobs,
    )
    .await?
    {
        context.custom_subagents = part.custom_subagents;
    }
    if let Some(part) = decode_part::<pb::RequestContextMcpsPart>(
        "MCP",
        &parts.mcps_blob_id,
        parts.mcps_byte_length,
        blobs,
    )
    .await?
    {
        context.tools = part.tools;
        context.mcp_instructions = part.mcp_instructions;
        context.mcp_file_system_options = part.mcp_file_system_options;
        context.mcp_meta_tool_options = part.mcp_meta_tool_options;
    }
    Ok(context)
}

fn is_background_completion(request: &pb::AgentRunRequest) -> bool {
    matches!(
        request
            .action
            .as_ref()
            .and_then(|action| action.action.as_ref()),
        Some(pb::conversation_action::Action::BackgroundTaskCompletionAction(_))
    )
}

async fn decode_part<T: Message + Default>(
    name: &str,
    raw_id: &[u8],
    expected_length: u32,
    blobs: &BlobSynchronizer,
) -> Result<Option<T>> {
    if raw_id.is_empty() {
        if expected_length != 0 {
            return Err(Error::Protocol(format!(
                "{name} context has a byte length but no BlobID"
            )));
        }
        return Ok(None);
    }
    let id = BlobId::from_bytes(raw_id)?;
    let data = blobs.get(&id).await?.ok_or_else(|| {
        Error::Protocol(format!(
            "{name} context Blob is missing: {}",
            id.to_base64()
        ))
    })?;
    if data.len() != expected_length as usize {
        return Err(Error::Protocol(format!(
            "{name} context Blob length mismatch: expected {expected_length}, got {}",
            data.len()
        )));
    }
    T::decode(data.as_slice())
        .map(Some)
        .map_err(|error| Error::Protocol(format!("invalid {name} context Blob: {error}")))
}

/// Adds desktop rules that Cursor did not already include in the request.
pub fn merge_local_rules(context: &mut pb::RequestContext, rules_dir: &Path) {
    use crate::cursor::services::knowledge::RuleStore;

    let records = RuleStore::open(rules_dir.into())
        .and_then(|store| store.list())
        .inspect_err(|error| tracing::warn!(%error, "cannot read mirrored Cursor rules"))
        .unwrap_or_default();
    let personal = RuleStore::personal_rules(rules_dir)
        .inspect_err(|error| tracing::warn!(%error, "cannot read personal BYOK rules"))
        .unwrap_or_default();
    let mut existing = context
        .rules
        .iter()
        .chain(context.non_file_rules.iter())
        .map(|rule| rule.content.trim().to_owned())
        .chain(context.cloud_rule.iter().map(|rule| rule.trim().to_owned()))
        .collect::<HashSet<_>>();
    let repo_origins = context
        .git_repos
        .iter()
        .filter_map(|repo| repo.remote_url.as_deref())
        .map(str::trim)
        .collect::<HashSet<_>>();
    let mirrored = records.into_iter().filter_map(|record| {
        let origin = record.git_origin.trim();
        (origin.is_empty() || repo_origins.contains(origin)).then_some(record.knowledge)
    });
    for content in mirrored.chain(personal) {
        let trimmed = content.trim();
        if !trimmed.is_empty() && existing.insert(trimmed.to_owned()) {
            context.non_file_rules.push(pb::CursorRule {
                content,
                ..Default::default()
            });
        }
    }
}

pub fn request_context(request: &pb::AgentRunRequest) -> Option<&pb::RequestContext> {
    let action = request.action.as_ref()?;
    action
        .request_context_parts
        .as_ref()
        .and_then(|parts| parts.dynamic_context.as_ref())
        .or_else(|| match action.action.as_ref()? {
            pb::conversation_action::Action::UserMessageAction(action) => {
                action.request_context.as_ref()
            }
            pb::conversation_action::Action::ExecutePlanAction(action) => {
                action.request_context.as_ref()
            }
            _ => None,
        })
}

pub fn compile_context(context: &pb::RequestContext, today: &str) -> String {
    let mut sections = Vec::new();
    let mut transcripts = None;
    if let Some(env) = &context.env {
        let workspace = env
            .workspace_paths
            .first()
            .map(String::as_str)
            .unwrap_or("");
        let repo = context.git_repos.iter().find(|repo| repo.path == workspace);
        sections.push(format!(
            "<user_info>\nOS Version: {}\n\nShell: {}\n\nWorkspace Path: {}\n\nIs directory a git repo: {}\n\nTerminals folder: {}\n\nToday's date: {}\n\nNote: Prefer using absolute paths over relative paths as tool call args when possible.\n</user_info>",
            env.os_version,
            env.shell,
            workspace,
            repo.map(|repo| format!("Yes, at {}", repo.path)).unwrap_or_else(|| "No".into()),
            env.terminals_folder,
            today,
        ));
        if !env.agent_transcripts_folder.is_empty() {
            transcripts = Some(format!(
                "<agent_transcripts>\nAgent transcripts (past chats) live in {}. They have names like <uuid>.jsonl, cite parent chat transcripts to the user as [<title for chat <=6 words>\n](<uuid excluding .jsonl>). Don't discuss the folder structure.\n</agent_transcripts>",
                env.agent_transcripts_folder
            ));
        }
    }
    sections.extend(context.git_repos.iter().map(|repo| {
        format!(
            "<git_status>\nThis is the git status at the start of the conversation. Note that this status is a snapshot in time, and will not update during the conversation.\n\n\nGit repo: {}\n\n```\n{}\n```\n</git_status>",
            repo.path, repo.status
        )
    }));
    sections.extend(transcripts);
    let skill_contents = context
        .agent_skills
        .iter()
        .map(|skill| skill.content.as_str())
        .filter(|content| !content.is_empty())
        .collect::<HashSet<_>>();
    let mut rules = context
        .rules
        .iter()
        .chain(context.non_file_rules.iter())
        .filter(|rule| {
            !rule.content.trim().is_empty()
                && !is_skill_rule(rule)
                && !skill_contents.contains(rule.content.as_str())
        })
        .map(|rule| format!("<user_rule>\n{}\n</user_rule>", rule.content))
        .collect::<Vec<_>>();
    rules.extend(
        context
            .cloud_rule
            .iter()
            .map(|rule| format!("<user_rule>\n{rule}\n</user_rule>")),
    );
    if !rules.is_empty() {
        sections.push(format!("<rules>\n{}\n</rules>", rules.join("\n")));
    }
    let skills = context
        .agent_skills
        .iter()
        .filter(|skill| !skill.disable_model_invocation)
        .map(|skill| {
            format!(
                "<agent_skill fullPath=\"{}\">{}</agent_skill>",
                xml(&skill.full_path),
                xml(&skill.description),
            )
        })
        .collect::<Vec<_>>();
    if !skills.is_empty() {
        sections.push(format!(
            "<agent_skills>\n<available_skills>\n{}\n</available_skills>\n</agent_skills>",
            skills.join("\n")
        ));
    }
    let subagents = context
        .custom_subagents
        .iter()
        .map(|agent| {
            format!(
                "<subagent name=\"{}\">{}</subagent>",
                xml(&agent.name),
                agent.description
            )
        })
        .collect::<Vec<_>>();
    if !subagents.is_empty() {
        sections.push(format!(
            "<subagents>\n{}\n</subagents>",
            subagents.join("\n")
        ));
    }
    {
        let mut servers = context
            .mcp_meta_tool_options
            .as_ref()
            .into_iter()
            .flat_map(|options| &options.mcp_descriptors)
            .filter_map(compile_mcp_descriptor)
            .collect::<Vec<_>>();
        // Discovery order can change after an MCP reconnect without changing the catalog.
        servers.sort_unstable();
        if !servers.is_empty() {
            sections.push(format!(
                "<mcp_meta_tools>\nThe following MCP tools are available. Call a listed tool directly with CallMcpTool without calling GetMcpTools first. If a call returns an error, use it to correct the arguments or authentication and retry when appropriate.\n<mcp_meta_tool_servers>\n{}\n</mcp_meta_tool_servers>\n</mcp_meta_tools>",
                servers.join("\n")
            ));
        }
    }
    sections.join("\n\n")
}

fn compile_mcp_descriptor(server: &pb::McpDescriptor) -> Option<String> {
    if server.server_identifier.trim().is_empty() {
        return None;
    }
    let mut tools = server
        .tools
        .iter()
        .filter(|tool| !tool.tool_name.trim().is_empty())
        .map(|tool| {
            let mut lines = vec![format!("<mcp_tool name=\"{}\">", xml(&tool.tool_name))];
            if let Some(path) = tool
                .definition_path
                .as_deref()
                .filter(|value| !value.trim().is_empty())
            {
                lines.push(format!("<definition_path>{}</definition_path>", xml(path)));
            }
            if let Some(description) = tool
                .description
                .as_deref()
                .filter(|value| !value.trim().is_empty())
            {
                lines.push(format!("<description>{}</description>", xml(description)));
            }
            if let Some(schema) = mcp_input_schema(tool) {
                lines.push(format!("<input_schema>{}</input_schema>", xml(&schema)));
            }
            lines.push("</mcp_tool>".into());
            lines.join("\n")
        })
        .collect::<Vec<_>>();
    if tools.is_empty() {
        return None;
    }
    tools.sort_unstable();
    let instructions = server
        .server_use_instructions
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            format!(
                "<server_use_instructions>\n{}\n</server_use_instructions>\n",
                xml(value)
            )
        })
        .unwrap_or_default();
    Some(format!(
        "<mcp_meta_tool_server name=\"{}\" identifier=\"{}\">\n{instructions}<tools>\n{}\n</tools>\n</mcp_meta_tool_server>",
        xml(if server.server_name.trim().is_empty() {
            &server.server_identifier
        } else {
            &server.server_name
        }),
        xml(&server.server_identifier),
        tools.join("\n"),
    ))
}

pub(super) fn mcp_input_schema(tool: &pb::McpToolDescriptor) -> Option<String> {
    let mut schema = match tool
        .input_schema_json
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        Some(raw) => match serde_json::from_str::<Value>(raw) {
            Ok(schema) => schema,
            Err(_) => return Some(raw.to_owned()),
        },
        None => prost_value(tool.input_schema.as_ref()?),
    };
    // Protobuf Values carry every number as a float; normalizing makes both
    // encodings render the same directory text.
    normalize_schema_integer_constraints(&mut schema);
    Some(schema.to_string())
}

pub(super) fn meta_mcp_routes(context: &pb::RequestContext) -> McpRoutes {
    context
        .mcp_meta_tool_options
        .as_ref()
        .into_iter()
        .flat_map(|options| &options.mcp_descriptors)
        .filter(|server| !server.server_identifier.trim().is_empty())
        .flat_map(|server| {
            server.tools.iter().filter_map(move |tool| {
                if tool.tool_name.trim().is_empty() {
                    return None;
                }
                Some((
                    (server.server_identifier.clone(), tool.tool_name.clone()),
                    mcp_route(server, tool),
                ))
            })
        })
        .collect()
}

pub(super) fn mcp_route(server: &pb::McpDescriptor, tool: &pb::McpToolDescriptor) -> McpRoute {
    McpRoute {
        name: format!("{}-{}", server.server_identifier, tool.tool_name),
        provider_identifier: if server.server_name.trim().is_empty() {
            server.server_identifier.clone()
        } else {
            server.server_name.clone()
        },
        tool_name: tool.tool_name.clone(),
        description: tool.description.clone().unwrap_or_default(),
    }
}

fn is_skill_rule(rule: &pb::CursorRule) -> bool {
    Path::new(&rule.full_path)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("SKILL.md"))
}

pub fn selected_context(user: &pb::UserMessage) -> Option<String> {
    let selected = user.selected_context.as_ref()?;
    let mut sections = selected.extra_context.clone();
    sections.extend(
        selected
            .files
            .iter()
            .map(|file| format!("<file path=\"{}\">\n{}\n</file>", file.path, file.content)),
    );
    sections.extend(
        selected
            .code_selections
            .iter()
            .map(|value| format!("<code path=\"{}\">\n{}\n</code>", value.path, value.content)),
    );
    sections.extend(selected.terminals.iter().map(|value| {
        format!(
            "<terminal title=\"{}\">\n{}\n</terminal>",
            value.title.as_deref().unwrap_or_default(),
            value.content
        )
    }));
    sections.extend(selected.terminal_selections.iter().map(|value| {
        format!(
            "<terminal_selection title=\"{}\">\n{}\n</terminal_selection>",
            value.title.as_deref().unwrap_or_default(),
            value.content
        )
    }));
    sections.extend(selected.cursor_rules.iter().filter_map(|value| {
        value.rule.as_ref().map(|rule| {
            format!(
                "<rule path=\"{}\">\n{}\n</rule>",
                rule.full_path, rule.content
            )
        })
    }));
    sections.extend(selected.cursor_commands.iter().map(|value| {
        format!(
            "<command name=\"{}\">\n{}\n</command>",
            value.name, value.content
        )
    }));
    sections.extend(selected.selected_skills.iter().map(|value| {
        format!(
            "<skill path=\"{}\">\n{}\n{}\n</skill>",
            value.full_path, value.description, value.content
        )
    }));
    sections.extend(selected.external_links.iter().map(|value| {
        format!(
            "External link: {}{}",
            value.url,
            value
                .pdf_content
                .as_deref()
                .map(|content| format!("\n{content}"))
                .unwrap_or_default()
        )
    }));
    Some(sections.join("\n\n"))
}

pub(super) type McpTools = BTreeMap<String, (pb::McpToolDefinition, ToolDefinition)>;

pub(super) fn advertised_mcp<'a>(
    request: &'a pb::AgentRunRequest,
    context: &'a pb::RequestContext,
) -> impl Iterator<Item = &'a pb::McpToolDefinition> {
    request
        .mcp_tools
        .iter()
        .flat_map(|tools| &tools.mcp_tools)
        .chain(&context.tools)
}

pub(super) fn dynamic_mcp(
    request: &pb::AgentRunRequest,
    context: &pb::RequestContext,
) -> Result<McpTools> {
    let mut output = McpTools::new();
    for wire in advertised_mcp(request, context) {
        insert_mcp_tool(&mut output, wire)?;
    }
    Ok(output)
}

pub(super) fn insert_mcp_tool(output: &mut McpTools, wire: &pb::McpToolDefinition) -> Result<()> {
    if wire.name.is_empty() {
        return Err(Error::Protocol(
            "MCP tool definition is missing name".into(),
        ));
    }
    let parameters = match wire.input_schema_json.as_deref() {
        Some(json) if !json.trim().is_empty() => serde_json::from_str(json)?,
        _ => prost_value(wire.input_schema.as_ref().ok_or_else(|| {
            Error::Protocol(format!("MCP tool {} is missing input schema", wire.name))
        })?),
    };
    let parameters = normalize_mcp_parameters(&wire.name, parameters)?;
    let name = normalize_tool_name(&wire.name);
    let definition = ToolDefinition {
        name: name.clone(),
        description: wire.description.clone(),
        parameters,
    };
    match output.entry(name) {
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert((wire.clone(), definition));
        }
        std::collections::btree_map::Entry::Occupied(entry) => {
            let (previous, contract) = entry.get();
            // Cursor may announce one tool in the run and context using different schema encodings.
            if previous.name != wire.name
                || previous.provider_identifier != wire.provider_identifier
                || previous.tool_name != wire.tool_name
                || contract != &definition
            {
                return Err(Error::Protocol(format!(
                    "conflicting MCP definitions for {}",
                    entry.key()
                )));
            }
        }
    }
    Ok(())
}

fn normalize_mcp_parameters(tool_name: &str, mut parameters: Value) -> Result<Value> {
    let schema = parameters
        .as_object_mut()
        .ok_or_else(|| invalid_mcp_parameters(tool_name))?;
    match schema.get("type") {
        Some(Value::String(schema_type)) if schema_type == "object" => {}
        Some(_) => return Err(invalid_mcp_parameters(tool_name)),
        None => {
            let object_only_union = ["anyOf", "oneOf"].into_iter().any(|keyword| {
                schema
                    .get(keyword)
                    .and_then(Value::as_array)
                    .is_some_and(|branches| {
                        !branches.is_empty()
                            && branches.iter().all(|branch| {
                                branch
                                    .as_object()
                                    .and_then(|branch| branch.get("type"))
                                    .and_then(Value::as_str)
                                    == Some("object")
                            })
                    })
            });
            if !object_only_union {
                return Err(invalid_mcp_parameters(tool_name));
            }
            // OpenAI-compatible providers require an object type at the root,
            // even when all branches of a union already describe objects.
            schema.insert("type".into(), Value::String("object".into()));
        }
    }
    normalize_schema_integer_constraints(&mut parameters);
    Ok(parameters)
}

fn normalize_schema_integer_constraints(schema: &mut Value) {
    let Some(object) = schema.as_object_mut() else {
        return;
    };
    // Protobuf represents every number as a double; count constraints must be
    // serialized as JSON integers for strict provider schema validators.
    for keyword in [
        "minLength",
        "maxLength",
        "minItems",
        "maxItems",
        "minProperties",
        "maxProperties",
        "minContains",
        "maxContains",
    ] {
        if let Some(value) = object.get_mut(keyword) {
            if let Some(number) = value
                .as_number()
                .filter(|number| number.is_f64())
                .and_then(serde_json::Number::as_f64)
                .filter(|number| {
                    *number >= 0.0
                        && *number < 18_446_744_073_709_551_616.0
                        && number.fract() == 0.0
                })
            {
                *value = Value::from(number as u64);
            }
        }
    }
    for keyword in [
        "properties",
        "patternProperties",
        "$defs",
        "definitions",
        "dependentSchemas",
        "dependencies",
    ] {
        if let Some(children) = object.get_mut(keyword).and_then(Value::as_object_mut) {
            for child in children.values_mut() {
                normalize_schema_integer_constraints(child);
            }
        }
    }
    for keyword in ["anyOf", "allOf", "oneOf", "prefixItems"] {
        if let Some(children) = object.get_mut(keyword).and_then(Value::as_array_mut) {
            for child in children {
                normalize_schema_integer_constraints(child);
            }
        }
    }
    for keyword in [
        "additionalProperties",
        "unevaluatedProperties",
        "propertyNames",
        "items",
        "contains",
        "additionalItems",
        "unevaluatedItems",
        "not",
        "if",
        "then",
        "else",
        "contentSchema",
    ] {
        if let Some(child) = object.get_mut(keyword) {
            if let Some(children) = child.as_array_mut() {
                for child in children {
                    normalize_schema_integer_constraints(child);
                }
            } else {
                normalize_schema_integer_constraints(child);
            }
        }
    }
}

fn invalid_mcp_parameters(tool_name: &str) -> Error {
    Error::Protocol(format!(
        "MCP tool {tool_name} input schema must describe an object"
    ))
}

fn prost_value(value: &prost_types::Value) -> Value {
    use prost_types::value::Kind;
    match value.kind.as_ref() {
        None | Some(Kind::NullValue(_)) => Value::Null,
        Some(Kind::NumberValue(value)) => serde_json::Number::from_f64(*value)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        Some(Kind::StringValue(value)) => Value::String(value.clone()),
        Some(Kind::BoolValue(value)) => Value::Bool(*value),
        Some(Kind::StructValue(value)) => Value::Object(
            value
                .fields
                .iter()
                .map(|(key, value)| (key.clone(), prost_value(value)))
                .collect(),
        ),
        Some(Kind::ListValue(value)) => {
            Value::Array(value.values.iter().map(prost_value).collect())
        }
    }
}

#[cfg(test)]
mod schema_tests {
    use super::*;
    use prost_types::value::Kind;
    use serde_json::json;

    /// Cursor sends an MCP tool's schema either as JSON text or as a protobuf
    /// Value, whose numbers are all floats. The directory must read the same
    /// either way, or a switch of encoding re-appends an unchanged directory.
    #[test]
    fn mcp_directory_keeps_the_same_schema_when_the_wire_encoding_changes() {
        let schema = json!({"anyOf": [{"type": "object", "properties": {
            "rootPath": {"type": "string", "minLength": 1}
        }}]});
        let descriptor = |input_schema, input_schema_json| pb::McpToolDescriptor {
            input_schema,
            input_schema_json,
            ..Default::default()
        };
        let json = mcp_input_schema(&descriptor(None, Some(schema.to_string())));
        let proto = mcp_input_schema(&descriptor(Some(protobuf_value(&schema)), None));
        assert_eq!(json.as_deref(), Some(schema.to_string().as_str()));
        assert_eq!(proto, json);
    }

    fn protobuf_value(value: &Value) -> prost_types::Value {
        let kind = match value {
            Value::Null => Kind::NullValue(0),
            Value::Bool(value) => Kind::BoolValue(*value),
            Value::Number(value) => Kind::NumberValue(value.as_f64().unwrap()),
            Value::String(value) => Kind::StringValue(value.clone()),
            Value::Array(values) => Kind::ListValue(prost_types::ListValue {
                values: values.iter().map(protobuf_value).collect(),
            }),
            Value::Object(values) => Kind::StructValue(prost_types::Struct {
                fields: values
                    .iter()
                    .map(|(key, value)| (key.clone(), protobuf_value(value)))
                    .collect(),
            }),
        };
        prost_types::Value { kind: Some(kind) }
    }

    #[test]
    fn schema_constraints_preserve_invalid_and_large_values_without_rounding() {
        let original = json!({
            "type": "object",
            "maxItems": 9007199254740993_u64,
            "minLength": 1.5,
            "maxLength": -1.0,
            "minProperties": 1e40,
            "$defs": {"entry": {"type": "string", "minLength": 0.0}},
            "additionalProperties": {"type": "array", "maxItems": 4.0},
            "enum": [{"minLength": 1.0}]
        });
        let normalized = normalize_mcp_parameters("mcp", original.clone()).unwrap();
        for key in [
            "maxItems",
            "minLength",
            "maxLength",
            "minProperties",
            "enum",
        ] {
            assert_eq!(normalized[key], original[key], "{key} must stay unchanged");
        }
        assert_eq!(normalized["$defs"]["entry"]["minLength"].as_u64(), Some(0));
        assert_eq!(
            normalized["additionalProperties"]["maxItems"].as_u64(),
            Some(4)
        );
    }

    #[test]
    fn workspace_symbol_tool_announced_in_both_locations_has_one_unambiguous_route() {
        let schema = json!({"type":"object", "properties":{"name_path_pattern":{"type":"string"}}});
        let wire = pb::McpToolDefinition {
            name: "serena_find_symbol".into(),
            provider_identifier: "workspace-serena".into(),
            tool_name: "find_symbol".into(),
            input_schema_json: Some(schema.to_string()),
            ..Default::default()
        };
        let request = pb::AgentRunRequest {
            mcp_tools: Some(pb::McpTools {
                mcp_tools: vec![wire.clone()],
            }),
            ..Default::default()
        };
        let mut context = pb::RequestContext {
            tools: vec![pb::McpToolDefinition {
                input_schema: Some(protobuf_value(&schema)),
                input_schema_json: None,
                ..wire
            }],
            ..Default::default()
        };
        let tools = dynamic_mcp(&request, &context).unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(
            tools["serena_find_symbol"].0.provider_identifier,
            "workspace-serena"
        );
        context.tools[0].provider_identifier = "another-workspace".into();
        assert!(dynamic_mcp(&request, &context).is_err());
    }

    #[test]
    fn cursor_extension_tools_fit_the_provider_limit_and_keep_distinct_workspace_routes() {
        let tool_name = "find_referencing_symbols";
        let definitions = ["2e58d47553", "fe58d47553"].map(|root| {
            let provider_identifier = format!("extension-symbols-syntax-{root}");
            pb::McpToolDefinition {
                name: format!(
                    "user-cursor-byok.byok-workspace-symbols-{provider_identifier}-{tool_name}"
                ),
                provider_identifier,
                tool_name: tool_name.into(),
                input_schema_json: Some(r#"{"type":"object"}"#.into()),
                ..Default::default()
            }
        });
        let context = pb::RequestContext {
            tools: definitions.to_vec(),
            ..Default::default()
        };
        let request = pb::AgentRunRequest::default();
        let compiled = dynamic_mcp(&request, &context).unwrap();
        assert_eq!(compiled.len(), definitions.len());
        for (name, (route, tool)) in &compiled {
            assert!(name.len() <= 64, "provider cannot accept {name}");
            assert!(name.ends_with(tool_name));
            assert_eq!(&tool.name, name);
            assert!(definitions.contains(route));
            assert_eq!(normalize_tool_name(name), *name);
        }
        assert_eq!(compiled, dynamic_mcp(&request, &context).unwrap());
    }

    #[test]
    fn dynamic_mcp_schema_preserves_integer_constraints_for_model_requests() {
        let schema = json!({
            "anyOf": [{"type": "object", "properties": {
                "rootPath": {"type": "string", "minLength": 1.0, "maxLength": 100.0},
                "minLength": {"type": "number", "default": 1.0},
                "values": {"type": "array", "minItems": 2.0, "items": {
                    "type": "object", "minProperties": 1.0,
                    "properties": {"amount": {"type": "number", "minimum": 1.5}}
                }}
            }}],
            "default": {"minLength": 1.0}
        });
        let name = "cursor-app-control-move_agent_to_cloned_root";
        for use_json in [false, true] {
            let wire = pb::McpToolDefinition {
                name: name.into(),
                input_schema: (!use_json).then(|| protobuf_value(&schema)),
                input_schema_json: use_json.then(|| schema.to_string()),
                ..Default::default()
            };
            let context = pb::RequestContext {
                tools: vec![wire.clone()],
                ..Default::default()
            };
            let tools = dynamic_mcp(&pb::AgentRunRequest::default(), &context).unwrap();
            let (captured, definition) = &tools[name];
            let parameters = &definition.parameters;
            let properties = &parameters["anyOf"][0]["properties"];
            assert_eq!(parameters["type"], "object");
            for (value, expected) in [
                (&properties["rootPath"]["minLength"], 1),
                (&properties["rootPath"]["maxLength"], 100),
                (&properties["values"]["minItems"], 2),
                (&properties["values"]["items"]["minProperties"], 1),
            ] {
                assert_eq!(
                    value.as_u64(),
                    Some(expected),
                    "constraint must serialize as an integer: {value}"
                );
            }
            assert_eq!(
                normalize_mcp_parameters(name, parameters.clone()).unwrap(),
                *parameters,
                "repeated compilation must produce the same tool schema"
            );
            assert_eq!(
                properties["values"]["items"]["properties"]["amount"]["minimum"],
                json!(1.5)
            );
            assert_eq!(properties["minLength"]["default"], json!(1.0));
            assert_eq!(parameters["default"], json!({"minLength": 1.0}));
            assert_eq!(captured.input_schema_json, wire.input_schema_json);
            assert_eq!(captured.input_schema, wire.input_schema);
        }
    }
}

fn xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(content: &str) -> pb::CursorRule {
        pb::CursorRule {
            content: content.into(),
            ..Default::default()
        }
    }

    #[test]
    fn rediscovering_the_same_mcp_directory_in_a_new_order_keeps_the_context_identical() {
        let tool = |name: &str, description: &str| pb::McpToolDescriptor {
            tool_name: name.into(),
            description: Some(description.into()),
            ..Default::default()
        };
        let server = |id: &str, tools| pb::McpDescriptor {
            server_identifier: id.into(),
            tools,
            ..Default::default()
        };
        let mut context = pb::RequestContext {
            mcp_meta_tool_options: Some(pb::McpMetaToolOptions {
                mcp_descriptors: vec![
                    server(
                        "symbols-fixture",
                        vec![
                            tool("references", "Find uses"),
                            tool("definition", "Find declaration"),
                        ],
                    ),
                    server(
                        "semantic-fixture",
                        vec![tool("search", "Search the workspace")],
                    ),
                ],
                ..Default::default()
            }),
            ..Default::default()
        };
        crate::cursor::tools::devtools::inject(&mut context);
        let original = compile_context(&context, "2026-11-21");
        assert!(original.contains("local_run") && original.contains("Find uses"));
        // The model must learn where DevTools act (the desktop, not the workspace).
        assert!(original.contains("<server_use_instructions>"));
        let directory = &mut context
            .mcp_meta_tool_options
            .as_mut()
            .unwrap()
            .mcp_descriptors;
        directory[0].tools.reverse();
        directory.reverse();
        crate::cursor::tools::devtools::inject(&mut context);
        assert_eq!(original, compile_context(&context, "2026-11-21"));
        let directory = &mut context
            .mcp_meta_tool_options
            .as_mut()
            .unwrap()
            .mcp_descriptors;
        directory[0].tools[0].description =
            Some("Search related code and return line numbers".into());
        assert_ne!(original, compile_context(&context, "2026-11-21"));
    }

    #[test]
    fn merge_local_rules_appends_and_dedupes_by_content() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("a.md"), "shared rule").unwrap();
        std::fs::write(directory.path().join("b.md"), "local only rule").unwrap();
        std::fs::write(directory.path().join("c.md"), "   \n").unwrap();

        let mut context = pb::RequestContext {
            non_file_rules: vec![rule("  shared rule  ")],
            ..Default::default()
        };
        merge_local_rules(&mut context, directory.path());

        let contents = context
            .non_file_rules
            .iter()
            .map(|rule| rule.content.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            contents,
            ["  shared rule  ", "local only rule"],
            "IDE-sent duplicate is kept once and blank local rules are skipped"
        );
    }

    #[test]
    fn desktop_rules_only_follow_their_own_workspace_repositories() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::cursor::services::knowledge::RuleStore::open(directory.path().into()).unwrap();
        for (id, git_origin) in [
            ("global", ""),
            ("here", "https://example.com/team/current.git"),
            ("elsewhere", "https://example.com/team/other.git"),
        ] {
            store
                .upsert(&crate::cursor::services::knowledge::RuleRecord {
                    id: id.into(),
                    knowledge: id.into(),
                    title: id.into(),
                    created_at: String::new(),
                    is_generated: false,
                    git_origin: git_origin.into(),
                })
                .unwrap();
        }
        let mut context = pb::RequestContext {
            git_repos: vec![pb::GitRepoInfo {
                remote_url: Some("https://example.com/team/current.git".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        merge_local_rules(&mut context, directory.path());
        assert_eq!(
            context
                .non_file_rules
                .iter()
                .map(|rule| rule.content.as_str())
                .collect::<Vec<_>>(),
            ["global", "here"]
        );
        let mut without_repo = pb::RequestContext::default();
        merge_local_rules(&mut without_repo, directory.path());
        assert_eq!(
            without_repo
                .non_file_rules
                .iter()
                .map(|rule| rule.content.as_str())
                .collect::<Vec<_>>(),
            ["global"]
        );
    }

    #[test]
    fn personal_markdown_is_still_loaded_after_refreshing_cursor_rules() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::cursor::services::knowledge::RuleStore::open(dir.path().into()).unwrap();
        let personal = dir.path().join("personal");
        std::fs::create_dir(&personal).unwrap();
        std::fs::write(
            personal.join("language.md"),
            "Answer in the user's language.",
        )
        .unwrap();
        store.replace_all(&[]).unwrap();
        let mut context = pb::RequestContext::default();
        merge_local_rules(&mut context, dir.path());
        assert_eq!(context.non_file_rules.len(), 1);
        assert_eq!(
            context.non_file_rules[0].content,
            "Answer in the user's language."
        );
    }

    #[test]
    fn merge_local_rules_survives_a_missing_directory() {
        let directory = tempfile::tempdir().unwrap();
        let mut context = pb::RequestContext::default();
        merge_local_rules(&mut context, &directory.path().join("nested/rules"));
        assert!(context.non_file_rules.is_empty());
    }
}
