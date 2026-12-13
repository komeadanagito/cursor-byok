//! Parses external OpenAI Chat, OpenAI Responses, and Anthropic Messages requests.
use base64::Engine;
use serde_json::{json, Value};

use crate::{
    model::{
        ContentPart, ModelRequest, ModelSpec, ProjectedContent, ProjectedMessage, PromptSpec,
        ProviderReplayState, ProviderType, Role, ToolCallContent, ToolDefinition,
        ToolResultContent,
    },
    Error, Result,
};

use super::replay;

#[derive(Clone, Copy, Debug)]
pub(super) enum Protocol {
    Chat,
    Responses,
    Messages,
}

impl Protocol {
    pub(super) fn provider_type(self) -> ProviderType {
        match self {
            Self::Chat => ProviderType::OpenAiChat,
            Self::Responses => ProviderType::OpenAiResponses,
            Self::Messages => ProviderType::Anthropic,
        }
    }
}

pub(super) struct ParsedRequest {
    pub public_model_id: String,
    pub request: ModelRequest,
    pub stream: bool,
}

pub(super) fn parse(protocol: Protocol, body: &Value) -> Result<ParsedRequest> {
    let public_model_id = required_string(body, "model")?.to_owned();
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let mut prompt = PromptSpec {
        instructions: String::new(),
        tools: Vec::new(),
    };
    let mut history = Vec::new();
    let mut model = ModelSpec::new(&public_model_id);
    match protocol {
        Protocol::Chat => {
            parse_chat_messages(body.get("messages"), &mut prompt, &mut history)?;
            parse_tools(body.get("tools"), protocol, &mut prompt)?;
            model.max_output_tokens = body
                .get("max_completion_tokens")
                .or_else(|| body.get("max_tokens"))
                .and_then(Value::as_u64);
            apply_effort(
                &mut model,
                body.get("reasoning_effort").and_then(Value::as_str),
            );
        }
        Protocol::Responses => {
            prompt.instructions = body
                .get("instructions")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            match body.get("input") {
                Some(Value::String(text)) => history.push(text_message(0, Role::User, text)),
                Some(input) => parse_responses_input(input, &mut prompt, &mut history)?,
                None => return Err(Error::Protocol("input is required".into())),
            }
            parse_tools(body.get("tools"), protocol, &mut prompt)?;
            model.max_output_tokens = body.get("max_output_tokens").and_then(Value::as_u64);
            if let Some(reasoning) = body.get("reasoning").and_then(Value::as_object) {
                let effort = reasoning
                    .get("effort")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty());
                if effort == Some("none") {
                    model.reasoning.enabled = false;
                    model.reasoning.effort = None;
                } else {
                    model.reasoning.enabled = true;
                    model.reasoning.effort = effort.map(str::to_owned);
                }
            }
        }
        Protocol::Messages => {
            prompt.instructions = text_content(body.get("system")).unwrap_or_default();
            parse_anthropic_messages(body.get("messages"), &mut history)?;
            parse_tools(body.get("tools"), protocol, &mut prompt)?;
            model.max_output_tokens = body.get("max_tokens").and_then(Value::as_u64);
            if matches!(
                body.pointer("/thinking/type").and_then(Value::as_str),
                Some("enabled" | "adaptive")
            ) {
                model.reasoning.enabled = true;
            }
            apply_effort(
                &mut model,
                body.pointer("/output_config/effort")
                    .and_then(Value::as_str),
            );
        }
    }
    if history.is_empty() {
        return Err(Error::Protocol(
            "at least one input message is required".into(),
        ));
    }
    Ok(ParsedRequest {
        public_model_id,
        request: ModelRequest {
            prompt,
            model,
            history,
        },
        stream,
    })
}

fn apply_effort(model: &mut ModelSpec, raw: Option<&str>) {
    let Some(effort) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return;
    };
    if effort == "none" {
        model.reasoning.enabled = false;
        model.reasoning.effort = None;
    } else {
        model.reasoning.enabled = true;
        model.reasoning.effort = Some(effort.to_owned());
    }
}

fn required_string<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| Error::Protocol(format!("{field} is required")))
}

fn text_message(index: usize, role: Role, text: &str) -> ProjectedMessage {
    ProjectedMessage {
        message_id: format!("external:{index}"),
        role,
        content: ProjectedContent::Parts(vec![ContentPart::Text { text: text.into() }]),
    }
}

fn text_content(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(|part| {
                    part.as_str()
                        .or_else(|| part.get("text").and_then(Value::as_str))
                })
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        _ => None,
    }
}

fn parse_parts(value: Option<&Value>) -> Result<Vec<ContentPart>> {
    let value = value.ok_or_else(|| Error::Protocol("message content is required".into()))?;
    if let Some(text) = value.as_str() {
        return Ok(vec![ContentPart::Text { text: text.into() }]);
    }
    let array = value
        .as_array()
        .ok_or_else(|| Error::Protocol("message content must be text or an array".into()))?;
    array
        .iter()
        .map(|part| {
            let kind = part.get("type").and_then(Value::as_str).unwrap_or("text");
            match kind {
                "text" | "input_text" | "output_text" => Ok(ContentPart::Text {
                    text: required_string(part, "text")?.into(),
                }),
                "image_url" | "input_image" | "image" => {
                    let url = part
                        .pointer("/image_url/url")
                        .or_else(|| part.get("image_url"))
                        .or_else(|| part.pointer("/source/data"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| Error::Protocol("image data URL is required".into()))?;
                    let data_url = if url.starts_with("data:") {
                        url.to_owned()
                    } else if let Some(mime) =
                        part.pointer("/source/media_type").and_then(Value::as_str)
                    {
                        format!("data:{mime};base64,{url}")
                    } else {
                        return Err(Error::Protocol(
                            "only base64 image data URLs are supported".into(),
                        ));
                    };
                    let (prefix, encoded) = data_url
                        .split_once(',')
                        .ok_or_else(|| Error::Protocol("invalid image data URL".into()))?;
                    let mime_type = prefix
                        .strip_prefix("data:")
                        .and_then(|prefix| prefix.strip_suffix(";base64"))
                        .ok_or_else(|| Error::Protocol("invalid image data URL".into()))?;
                    let data = base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .map_err(|_| Error::Protocol("invalid base64 image".into()))?;
                    let (mime_type, data, _) = normalize_vision_image(mime_type, data);
                    Ok(ContentPart::Image { mime_type, data })
                }
                _ => Err(Error::Protocol(format!("unsupported content type: {kind}"))),
            }
        })
        .collect()
}

fn parse_tool_result_content(value: Option<&Value>) -> Result<(String, Vec<ContentPart>)> {
    let Some(value) = value else {
        return Ok((String::new(), Vec::new()));
    };
    if let Some(array) = value.as_array() {
        let has_image = array.iter().any(|part| {
            matches!(
                part.get("type").and_then(Value::as_str),
                Some("image" | "image_url" | "input_image")
            )
        });
        if has_image {
            let parts = parse_parts(Some(value))?;
            let joined = parts
                .iter()
                .filter_map(|part| match part {
                    ContentPart::Text { text } => Some(text.as_str()),
                    ContentPart::Image { .. } => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            return Ok((joined, parts));
        }
    }
    Ok((text_content(Some(value)).unwrap_or_default(), Vec::new()))
}

fn append_instructions(prompt: &mut PromptSpec, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if !prompt.instructions.is_empty() {
        prompt.instructions.push('\n');
    }
    prompt.instructions.push_str(trimmed);
}

fn parse_chat_messages(
    value: Option<&Value>,
    prompt: &mut PromptSpec,
    history: &mut Vec<ProjectedMessage>,
) -> Result<()> {
    let messages = value
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Protocol("messages must be an array".into()))?;
    for (index, message) in messages.iter().enumerate() {
        let role = required_string(message, "role")?;
        match role {
            "system" | "developer" => {
                if !history.is_empty() {
                    return Err(Error::Protocol(
                        "system messages must precede conversation messages".into(),
                    ));
                }
                let text = text_content(message.get("content"))
                    .ok_or_else(|| Error::Protocol("system content must be text".into()))?;
                if !prompt.instructions.is_empty() {
                    prompt.instructions.push('\n');
                }
                prompt.instructions.push_str(&text);
            }
            "user" => history.push(ProjectedMessage {
                message_id: format!("external:{index}"),
                role: Role::User,
                content: ProjectedContent::Parts(parse_parts(message.get("content"))?),
            }),
            "assistant" => {
                let text = text_content(message.get("content")).unwrap_or_default();
                let calls = message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .map(|calls| {
                        calls
                            .iter()
                            .enumerate()
                            .map(|(index, call)| {
                                let function = call.get("function").ok_or_else(|| {
                                    Error::Protocol("tool function is required".into())
                                })?;
                                let arguments = required_string(function, "arguments")?;
                                Ok(ToolCallContent {
                                    index,
                                    call_id: required_string(call, "id")?.into(),
                                    name: required_string(function, "name")?.into(),
                                    arguments: serde_json::from_str(arguments)?,
                                })
                            })
                            .collect::<Result<Vec<_>>>()
                    })
                    .transpose()?
                    .unwrap_or_default();
                history.push(ProjectedMessage {
                    message_id: format!("external:{index}"),
                    role: Role::Assistant,
                    content: ProjectedContent::Assistant {
                        text,
                        thinking: String::new(),
                        replay_state: None,
                        calls,
                    },
                });
            }
            "tool" => history.push(ProjectedMessage {
                message_id: format!("external:{index}"),
                role: Role::Tool,
                content: ProjectedContent::ToolResult(ToolResultContent {
                    call_id: required_string(message, "tool_call_id")?.into(),
                    name: message
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or_else(|| {
                            tool_name(
                                history,
                                message
                                    .get("tool_call_id")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default(),
                            )
                        })
                        .unwrap_or_else(|| "tool".into()),
                    content: text_content(message.get("content")).unwrap_or_default(),
                    is_error: false,
                    image: None,
                    provider_parts: Vec::new(),
                }),
            }),
            _ => return Err(Error::Protocol(format!("unsupported role: {role}"))),
        }
    }
    Ok(())
}

#[derive(Default)]
struct PendingResponsesAssistant {
    text: String,
    thinking: String,
    cross_replay: Option<ProviderReplayState>,
    openai_reasoning_items: Vec<Value>,
    calls: Vec<ToolCallContent>,
}

impl PendingResponsesAssistant {
    fn is_empty(&self) -> bool {
        self.text.is_empty()
            && self.thinking.is_empty()
            && self.cross_replay.is_none()
            && self.openai_reasoning_items.is_empty()
            && self.calls.is_empty()
    }

    fn flush(&mut self, history: &mut Vec<ProjectedMessage>) {
        if self.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.text);
        let thinking = std::mem::take(&mut self.thinking);
        let calls = std::mem::take(&mut self.calls);
        let openai_items = std::mem::take(&mut self.openai_reasoning_items);
        let replay_state = self.cross_replay.take().or_else(|| {
            (!openai_items.is_empty()).then(|| ProviderReplayState {
                provider_kind: "openai_responses".into(),
                value: json!({ "items": openai_items }),
            })
        });
        let message_id = format!("external:{}", history.len());
        if thinking.is_empty() && replay_state.is_none() && calls.is_empty() {
            history.push(ProjectedMessage {
                message_id,
                role: Role::Assistant,
                content: ProjectedContent::Parts(vec![ContentPart::Text { text }]),
            });
        } else {
            history.push(ProjectedMessage {
                message_id,
                role: Role::Assistant,
                content: ProjectedContent::Assistant {
                    text,
                    thinking,
                    replay_state,
                    calls,
                },
            });
        }
    }
}

fn parse_responses_input(
    value: &Value,
    prompt: &mut PromptSpec,
    history: &mut Vec<ProjectedMessage>,
) -> Result<()> {
    let items = value
        .as_array()
        .ok_or_else(|| Error::Protocol("input must be text or an array".into()))?;
    let mut pending = PendingResponsesAssistant::default();
    for item in items {
        match item.get("type").and_then(Value::as_str) {
            Some("reasoning") => {
                let summary = replay::extract_responses_summary_text(item);
                if !summary.is_empty() {
                    if !pending.thinking.is_empty() {
                        pending.thinking.push('\n');
                    }
                    pending.thinking.push_str(&summary);
                }
                let encrypted = item.get("encrypted_content").and_then(Value::as_str);
                if let Some(decoded) = encrypted.and_then(replay::decode_token) {
                    pending.cross_replay = Some(decoded);
                } else if let Some(projected) = replay::sanitize_openai_reasoning_item(item) {
                    pending.openai_reasoning_items.push(projected);
                }
            }
            Some("function_call") => {
                let index = pending.calls.len();
                let raw_args = item
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("{}");
                let arguments = if raw_args.trim().is_empty() {
                    json!({})
                } else {
                    serde_json::from_str(raw_args)?
                };
                pending.calls.push(ToolCallContent {
                    index,
                    call_id: required_string(item, "call_id")?.into(),
                    name: required_string(item, "name")?.into(),
                    arguments,
                });
            }
            Some("function_call_output") => {
                pending.flush(history);
                let call_id = required_string(item, "call_id")?;
                let (content, provider_parts) = parse_tool_result_content(item.get("output"))?;
                history.push(ProjectedMessage {
                    message_id: format!("external:{}", history.len()),
                    role: Role::Tool,
                    content: ProjectedContent::ToolResult(ToolResultContent {
                        call_id: call_id.into(),
                        name: tool_name(history, call_id).unwrap_or_else(|| "tool".into()),
                        content,
                        is_error: false,
                        image: None,
                        provider_parts,
                    }),
                });
            }
            Some("message") | None => {
                let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
                match role {
                    "system" | "developer" => {
                        pending.flush(history);
                        if history.is_empty() {
                            let text = text_content(item.get("content")).ok_or_else(|| {
                                Error::Protocol("system content must be text".into())
                            })?;
                            append_instructions(prompt, &text);
                        } else {
                            history.push(ProjectedMessage {
                                message_id: format!("external:{}", history.len()),
                                role: Role::User,
                                content: ProjectedContent::Parts(parse_parts(item.get("content"))?),
                            });
                        }
                    }
                    "user" => {
                        pending.flush(history);
                        history.push(ProjectedMessage {
                            message_id: format!("external:{}", history.len()),
                            role: Role::User,
                            content: ProjectedContent::Parts(parse_parts(item.get("content"))?),
                        });
                    }
                    "assistant" => {
                        let parts = parse_parts(item.get("content"))?;
                        for part in parts {
                            if let ContentPart::Text { text } = part {
                                pending.text.push_str(&text);
                            }
                        }
                    }
                    _ => return Err(Error::Protocol(format!("unsupported role: {role}"))),
                }
            }
            Some(other) => {
                return Err(Error::Protocol(format!(
                    "unsupported input item type: {other}"
                )));
            }
        }
    }
    pending.flush(history);
    Ok(())
}

fn parse_anthropic_messages(
    value: Option<&Value>,
    history: &mut Vec<ProjectedMessage>,
) -> Result<()> {
    let messages = value
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Protocol("messages must be an array".into()))?;
    for (index, message) in messages.iter().enumerate() {
        let role = required_string(message, "role")?;
        let content = message
            .get("content")
            .ok_or_else(|| Error::Protocol("content is required".into()))?;
        if let Some(blocks) = content.as_array() {
            let mut text_parts = Vec::new();
            let mut thinking = String::new();
            let mut replay_state = None;
            let mut calls = Vec::new();
            for (block_index, block) in blocks.iter().enumerate() {
                match block.get("type").and_then(Value::as_str) {
                    Some("thinking") => {
                        if let Some(text) = block.get("thinking").and_then(Value::as_str) {
                            thinking.push_str(text);
                        }
                        if let Some(sig) = block.get("signature").and_then(Value::as_str) {
                            if let Some(decoded) = replay::decode_token(sig) {
                                replay_state = Some(decoded);
                            }
                        }
                    }
                    Some("redacted_thinking") => {
                        if let Some(data) = block.get("data").and_then(Value::as_str) {
                            if let Some(decoded) = replay::decode_token(data) {
                                replay_state = Some(decoded);
                            }
                        }
                    }
                    Some("tool_use") => calls.push(ToolCallContent {
                        index: calls.len(),
                        call_id: required_string(block, "id")?.into(),
                        name: required_string(block, "name")?.into(),
                        arguments: block
                            .get("input")
                            .cloned()
                            .unwrap_or(Value::Object(Default::default())),
                    }),
                    Some("tool_result") => {
                        if role != "user" {
                            return Err(Error::Protocol(
                                "tool_result must be in a user message".into(),
                            ));
                        }
                        if !text_parts.is_empty() {
                            history.push(ProjectedMessage {
                                message_id: format!("external:{index}:{block_index}:text"),
                                role: Role::User,
                                content: ProjectedContent::Parts(std::mem::take(&mut text_parts)),
                            });
                        }
                        let call_id = required_string(block, "tool_use_id")?;
                        let (result_text, provider_parts) =
                            parse_tool_result_content(block.get("content"))?;
                        history.push(ProjectedMessage {
                            message_id: format!("external:{index}:{block_index}:tool"),
                            role: Role::Tool,
                            content: ProjectedContent::ToolResult(ToolResultContent {
                                call_id: call_id.into(),
                                name: tool_name(history, call_id).unwrap_or_else(|| "tool".into()),
                                content: result_text,
                                is_error: block
                                    .get("is_error")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false),
                                image: None,
                                provider_parts,
                            }),
                        });
                    }
                    _ => text_parts.extend(parse_parts(Some(&Value::Array(vec![block.clone()])))?),
                }
            }
            if role == "assistant" {
                let text = text_parts
                    .iter()
                    .filter_map(|part| {
                        if let ContentPart::Text { text } = part {
                            Some(text.as_str())
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("");
                if !text.is_empty()
                    || !thinking.is_empty()
                    || replay_state.is_some()
                    || !calls.is_empty()
                {
                    history.push(ProjectedMessage {
                        message_id: format!("external:{index}"),
                        role: Role::Assistant,
                        content: ProjectedContent::Assistant {
                            text,
                            thinking,
                            replay_state,
                            calls,
                        },
                    });
                }
            } else if !text_parts.is_empty() {
                history.push(ProjectedMessage {
                    message_id: format!("external:{index}"),
                    role: Role::User,
                    content: ProjectedContent::Parts(text_parts),
                });
            }
        } else {
            let role = match role {
                "user" => Role::User,
                "assistant" => Role::Assistant,
                _ => return Err(Error::Protocol(format!("unsupported role: {role}"))),
            };
            history.push(ProjectedMessage {
                message_id: format!("external:{index}"),
                role,
                content: ProjectedContent::Parts(parse_parts(Some(content))?),
            });
        }
    }
    Ok(())
}

fn parse_tools(value: Option<&Value>, protocol: Protocol, prompt: &mut PromptSpec) -> Result<()> {
    let Some(value) = value else {
        return Ok(());
    };
    let tools = value
        .as_array()
        .ok_or_else(|| Error::Protocol("tools must be an array".into()))?;
    for tool in tools {
        let function = if matches!(protocol, Protocol::Chat) {
            tool.get("function").unwrap_or(tool)
        } else {
            tool
        };
        if !matches!(protocol, Protocol::Chat)
            && tool
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind != "function")
            && function.get("name").is_none()
        {
            continue;
        }
        prompt.tools.push(ToolDefinition {
            name: required_string(function, "name")?.into(),
            description: function
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            parameters: function
                .get("parameters")
                .or_else(|| function.get("input_schema"))
                .cloned()
                .unwrap_or(json!({"type":"object","properties":{}})),
        });
    }
    Ok(())
}

fn tool_name(history: &[ProjectedMessage], call_id: &str) -> Option<String> {
    history
        .iter()
        .rev()
        .find_map(|message| match &message.content {
            ProjectedContent::Assistant { calls, .. } => calls
                .iter()
                .find(|call| call.call_id == call_id)
                .map(|call| call.name.clone()),
            _ => None,
        })
}

const MAX_VISION_IMAGE_BYTES: usize = 3 * 1024 * 1024;
const MAX_VISION_DIMENSION: u32 = 2048;
const VISION_JPEG_QUALITY: u8 = 85;

// Vision models cap effective tile resolution at 2048px on the long edge while upstream APIs
// reject multi-image payloads above ~20-50 MB. Keeping normal screenshots byte-for-byte untouched
// and deterministically re-encoding oversized frames preserves multi-turn prompt prefix caching.
fn normalize_vision_image(mime_type: &str, data: Vec<u8>) -> (String, Vec<u8>, bool) {
    let Ok(reader) = image::ImageReader::new(std::io::Cursor::new(&data)).with_guessed_format()
    else {
        return (mime_type.to_owned(), data, false);
    };
    let Ok((width, height)) = reader.into_dimensions() else {
        return (mime_type.to_owned(), data, false);
    };
    if data.len() <= MAX_VISION_IMAGE_BYTES
        && width <= MAX_VISION_DIMENSION
        && height <= MAX_VISION_DIMENSION
    {
        return (mime_type.to_owned(), data, false);
    }
    let Ok(mut decoded) = image::load_from_memory(&data) else {
        return (mime_type.to_owned(), data, false);
    };
    let resized = width > MAX_VISION_DIMENSION || height > MAX_VISION_DIMENSION;
    if resized {
        decoded = decoded.resize(
            MAX_VISION_DIMENSION,
            MAX_VISION_DIMENSION,
            image::imageops::FilterType::Triangle,
        );
    }
    let rgb = if decoded.color().has_alpha() {
        let rgba = decoded.into_rgba8();
        image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
            let [r, g, b, a] = rgba.get_pixel(x, y).0;
            let alpha = u16::from(a);
            let inv = 255 - alpha;
            image::Rgb([
                ((u16::from(r) * alpha + 255 * inv + 127) / 255) as u8,
                ((u16::from(g) * alpha + 255 * inv + 127) / 255) as u8,
                ((u16::from(b) * alpha + 255 * inv + 127) / 255) as u8,
            ])
        })
    } else {
        decoded.into_rgb8()
    };
    let mut encoded = Vec::new();
    if image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, VISION_JPEG_QUALITY)
        .encode_image(&rgb)
        .is_err()
    {
        return (mime_type.to_owned(), data, false);
    }
    if resized || encoded.len() < data.len() {
        ("image/jpeg".to_owned(), encoded, true)
    } else {
        (mime_type.to_owned(), data, false)
    }
}

pub(super) fn normalize_body_images(body: &mut Value) {
    if let Some(messages) = body.get_mut("messages") {
        normalize_json_images(messages);
    }
    if let Some(input) = body.get_mut("input") {
        normalize_json_images(input);
    }
}

fn normalize_json_images(value: &mut Value) {
    match value {
        Value::Array(items) => {
            for item in items {
                normalize_json_images(item);
            }
        }
        Value::Object(map) => {
            let kind = map.get("type").and_then(Value::as_str);
            if matches!(kind, Some("image_url" | "input_image" | "image")) {
                if let Some(image_url) = map.get_mut("image_url") {
                    match image_url {
                        Value::String(url) => normalize_data_url_in_place(url),
                        Value::Object(inner) => {
                            if let Some(Value::String(url)) = inner.get_mut("url") {
                                normalize_data_url_in_place(url);
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(Value::Object(source)) = map.get_mut("source") {
                    let media_type = source
                        .get("media_type")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let raw_b64 = source.get("data").and_then(Value::as_str);
                    if let (Some(mime), Some(encoded)) = (media_type, raw_b64) {
                        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded)
                        {
                            let (new_mime, new_bytes, changed) =
                                normalize_vision_image(&mime, bytes);
                            if changed {
                                source.insert("media_type".into(), Value::String(new_mime));
                                source.insert(
                                    "data".into(),
                                    Value::String(
                                        base64::engine::general_purpose::STANDARD
                                            .encode(&new_bytes),
                                    ),
                                );
                            }
                        }
                    }
                }
                return;
            }
            for child in map.values_mut() {
                normalize_json_images(child);
            }
        }
        _ => {}
    }
}

fn normalize_data_url_in_place(url: &mut String) {
    let Some((prefix, encoded)) = url.split_once(',') else {
        return;
    };
    let Some(mime_type) = prefix
        .strip_prefix("data:")
        .and_then(|prefix| prefix.strip_suffix(";base64"))
    else {
        return;
    };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded) else {
        return;
    };
    let (new_mime, new_bytes, changed) = normalize_vision_image(mime_type, bytes);
    if changed {
        *url = format!(
            "data:{new_mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&new_bytes)
        );
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use base64::Engine;
    use image::{ImageFormat, Rgba, RgbaImage};
    use serde_json::json;

    use super::{normalize_body_images, parse, Protocol};
    use crate::model::{ContentPart, ProjectedContent};

    fn encode_png(width: u32, height: u32) -> Vec<u8> {
        let img = RgbaImage::from_fn(width, height, |x, y| {
            Rgba([(x % 251) as u8, (y % 241) as u8, ((x ^ y) % 239) as u8, 255])
        });
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .expect("encode synthetic png");
        out
    }

    #[test]
    fn oversized_images_deterministically_downscale_to_vision_bounds_while_normal_images_stay_untouched(
    ) {
        let small_png = encode_png(64, 64);
        let small_url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&small_png)
        );

        let huge_png = encode_png(3600, 2400);
        let huge_url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&huge_png)
        );

        let request_body = json!({
            "model": "codex/gpt-6.3-astra",
            "input": [{
                "type": "message",
                "role": "user",
                "content": [
                    { "type": "input_image", "image_url": small_url },
                    { "type": "input_image", "image_url": huge_url }
                ]
            }]
        });

        let first = parse(Protocol::Responses, &request_body).expect("parse responses request");
        let second =
            parse(Protocol::Responses, &request_body).expect("parse responses request again");

        let ProjectedContent::Parts(first_parts) = &first.request.history[0].content else {
            panic!("expected user parts");
        };
        let ProjectedContent::Parts(second_parts) = &second.request.history[0].content else {
            panic!("expected user parts");
        };

        let ContentPart::Image {
            mime_type: small_mime,
            data: small_data,
        } = &first_parts[0]
        else {
            panic!("expected first image part");
        };
        assert_eq!(small_mime, "image/png");
        assert_eq!(
            small_data, &small_png,
            "normal images within vision bounds must stay byte-for-byte untouched"
        );

        let ContentPart::Image {
            mime_type: huge_mime,
            data: huge_data,
        } = &first_parts[1]
        else {
            panic!("expected second image part");
        };
        assert_eq!(huge_mime, "image/jpeg");
        assert!(
            huge_data.len() < huge_png.len(),
            "downscaled JPEG ({}) must shrink oversized image ({})",
            huge_data.len(),
            huge_png.len()
        );
        let decoded = image::load_from_memory(huge_data).expect("decode downscaled jpeg");
        assert_eq!(decoded.width(), 2048);
        assert_eq!(decoded.height(), 1365);

        let ContentPart::Image {
            data: second_huge_data,
            ..
        } = &second_parts[1]
        else {
            panic!("expected second run image part");
        };
        assert_eq!(
            huge_data, second_huge_data,
            "repeated turns must produce identical image bytes to preserve prompt prefix caching"
        );

        let mut forward_body = request_body.clone();
        normalize_body_images(&mut forward_body);
        assert_eq!(
            forward_body["input"][0]["content"][0]["image_url"]
                .as_str()
                .unwrap(),
            request_body["input"][0]["content"][0]["image_url"]
                .as_str()
                .unwrap(),
            "native-forwarded normal image URL must stay untouched"
        );
        let normalized_huge_url = forward_body["input"][0]["content"][1]["image_url"]
            .as_str()
            .unwrap();
        assert!(normalized_huge_url.starts_with("data:image/jpeg;base64,"));
    }
}
