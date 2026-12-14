//! Parses external OpenAI Chat, OpenAI Responses, and Anthropic Messages requests.
use base64::Engine;
use serde_json::{json, Value};

use crate::{
    model::{
        ContentPart, MediaKind, MediaSource, ModelRequest, ModelSpec, ProjectedContent,
        ProjectedMessage, PromptSpec, ProviderReplayState, ProviderType, Role, ToolCallContent,
        ToolDefinition, ToolResultContent,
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
                "image_url" | "input_image" | "image" => parse_image_part(part),
                "input_audio" | "audio" | "audio_url" => parse_audio_part(part),
                "input_video" | "video" | "video_url" => parse_video_part(part),
                "input_file" | "file" | "document" => parse_file_part(part),
                _ => Err(Error::Protocol(format!("unsupported content type: {kind}"))),
            }
        })
        .collect()
}

fn is_media_part_type(kind: &str) -> bool {
    matches!(
        kind,
        "image"
            | "image_url"
            | "input_image"
            | "input_audio"
            | "audio"
            | "audio_url"
            | "input_video"
            | "video"
            | "video_url"
            | "input_file"
            | "file"
            | "document"
    )
}

fn parse_data_url(url: &str) -> Result<(String, Vec<u8>)> {
    let (prefix, encoded) = url
        .split_once(',')
        .ok_or_else(|| Error::Protocol("invalid media data URL".into()))?;
    let body = prefix
        .strip_prefix("data:")
        .ok_or_else(|| Error::Protocol("invalid media data URL".into()))?;
    let mime_type = body
        .strip_suffix(";base64")
        .or_else(|| body.strip_suffix(";BASE64"))
        .ok_or_else(|| Error::Protocol("invalid base64 media data URL".into()))?;
    let data = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|_| Error::Protocol("invalid base64 media payload".into()))?;
    Ok((mime_type.to_owned(), data))
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_image_part(part: &Value) -> Result<ContentPart> {
    if let Some(file_id) = non_empty_str(
        part.get("file_id")
            .or_else(|| part.pointer("/image_url/file_id"))
            .or_else(|| part.pointer("/source/file_id")),
    ) {
        return Ok(ContentPart::Media {
            kind: MediaKind::Image,
            source: MediaSource::FileId {
                file_id: file_id.to_owned(),
            },
            filename: None,
        });
    }
    let url = non_empty_str(
        part.pointer("/image_url/url")
            .or_else(|| part.get("image_url"))
            .or_else(|| part.pointer("/source/url"))
            .or_else(|| part.pointer("/source/data")),
    )
    .ok_or_else(|| Error::Protocol("image URL or base64 source is required".into()))?;
    if url.starts_with("data:") {
        let (mime_type, data) = parse_data_url(url)?;
        let (mime_type, data, _) = normalize_vision_image(&mime_type, data);
        return Ok(ContentPart::Image { mime_type, data });
    }
    if url.starts_with("http://") || url.starts_with("https://") {
        return Ok(ContentPart::Media {
            kind: MediaKind::Image,
            source: MediaSource::Url {
                url: url.to_owned(),
                mime_type: non_empty_str(part.pointer("/source/media_type")).map(str::to_owned),
            },
            filename: None,
        });
    }
    if let Some(mime) = non_empty_str(part.pointer("/source/media_type")) {
        let data = base64::engine::general_purpose::STANDARD
            .decode(url)
            .map_err(|_| Error::Protocol("invalid base64 image".into()))?;
        let (mime_type, data, _) = normalize_vision_image(mime, data);
        return Ok(ContentPart::Image { mime_type, data });
    }
    Err(Error::Protocol(
        "image part requires data URL, http(s) URL, file_id, or base64 source".into(),
    ))
}

fn audio_format_to_mime(format: &str) -> String {
    match format.trim().to_ascii_lowercase().as_str() {
        "wav" => "audio/wav".into(),
        "mp3" | "mpeg" => "audio/mpeg".into(),
        "ogg" => "audio/ogg".into(),
        "flac" => "audio/flac".into(),
        "aac" => "audio/aac".into(),
        "m4a" | "mp4" => "audio/mp4".into(),
        "webm" => "audio/webm".into(),
        "pcm16" | "pcm" => "audio/pcm".into(),
        other if other.contains('/') => other.to_owned(),
        other if !other.is_empty() => format!("audio/{other}"),
        _ => "audio/wav".into(),
    }
}

fn parse_audio_part(part: &Value) -> Result<ContentPart> {
    if let Some(file_id) = non_empty_str(
        part.get("file_id")
            .or_else(|| part.pointer("/audio_url/file_id"))
            .or_else(|| part.pointer("/input_audio/file_id"))
            .or_else(|| part.pointer("/source/file_id")),
    ) {
        return Ok(ContentPart::Media {
            kind: MediaKind::Audio,
            source: MediaSource::FileId {
                file_id: file_id.to_owned(),
            },
            filename: None,
        });
    }
    if let Some(encoded) = non_empty_str(part.pointer("/input_audio/data")) {
        let data = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| Error::Protocol("invalid base64 input_audio data".into()))?;
        let format = non_empty_str(part.pointer("/input_audio/format")).unwrap_or("wav");
        return Ok(ContentPart::Media {
            kind: MediaKind::Audio,
            source: MediaSource::Inline {
                mime_type: audio_format_to_mime(format),
                data,
            },
            filename: None,
        });
    }
    if let Some(url) = non_empty_str(
        part.pointer("/audio_url/url")
            .or_else(|| part.get("audio_url"))
            .or_else(|| part.get("url"))
            .or_else(|| part.pointer("/source/url")),
    ) {
        let source = if url.starts_with("data:") {
            let (mime_type, data) = parse_data_url(url)?;
            MediaSource::Inline { mime_type, data }
        } else if url.starts_with("http://") || url.starts_with("https://") {
            MediaSource::Url {
                url: url.to_owned(),
                mime_type: non_empty_str(part.pointer("/source/media_type")).map(str::to_owned),
            }
        } else {
            return Err(Error::Protocol(
                "audio_url must be a data URL or http(s) URL".into(),
            ));
        };
        return Ok(ContentPart::Media {
            kind: MediaKind::Audio,
            source,
            filename: None,
        });
    }
    if let Some(encoded) = non_empty_str(part.pointer("/source/data").or_else(|| part.get("data")))
    {
        let mime = non_empty_str(
            part.pointer("/source/media_type")
                .or_else(|| part.get("media_type"))
                .or_else(|| part.get("format")),
        )
        .map(audio_format_to_mime)
        .unwrap_or_else(|| "audio/wav".into());
        let data = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| Error::Protocol("invalid base64 audio data".into()))?;
        return Ok(ContentPart::Media {
            kind: MediaKind::Audio,
            source: MediaSource::Inline {
                mime_type: mime,
                data,
            },
            filename: None,
        });
    }
    Err(Error::Protocol(
        "audio part requires audio_url, input_audio.data, file_id, or base64 source".into(),
    ))
}

fn parse_video_part(part: &Value) -> Result<ContentPart> {
    if let Some(file_id) = non_empty_str(
        part.get("file_id")
            .or_else(|| part.pointer("/video_url/file_id"))
            .or_else(|| part.pointer("/source/file_id")),
    ) {
        return Ok(ContentPart::Media {
            kind: MediaKind::Video,
            source: MediaSource::FileId {
                file_id: file_id.to_owned(),
            },
            filename: None,
        });
    }
    if let Some(url) = non_empty_str(
        part.pointer("/video_url/url")
            .or_else(|| part.get("video_url"))
            .or_else(|| part.get("url"))
            .or_else(|| part.pointer("/source/url")),
    ) {
        let source = if url.starts_with("data:") {
            let (mime_type, data) = parse_data_url(url)?;
            MediaSource::Inline { mime_type, data }
        } else if url.starts_with("http://") || url.starts_with("https://") {
            MediaSource::Url {
                url: url.to_owned(),
                mime_type: non_empty_str(part.pointer("/source/media_type")).map(str::to_owned),
            }
        } else {
            return Err(Error::Protocol(
                "video_url must be a data URL or http(s) URL".into(),
            ));
        };
        return Ok(ContentPart::Media {
            kind: MediaKind::Video,
            source,
            filename: None,
        });
    }
    if let Some(encoded) = non_empty_str(part.pointer("/source/data").or_else(|| part.get("data")))
    {
        let mime_type = non_empty_str(
            part.pointer("/source/media_type")
                .or_else(|| part.get("media_type")),
        )
        .unwrap_or("video/mp4")
        .to_owned();
        let data = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| Error::Protocol("invalid base64 video data".into()))?;
        return Ok(ContentPart::Media {
            kind: MediaKind::Video,
            source: MediaSource::Inline { mime_type, data },
            filename: None,
        });
    }
    Err(Error::Protocol(
        "video part requires video_url, file_id, or base64 source".into(),
    ))
}

fn infer_file_mime(filename: Option<&str>) -> String {
    let ext = filename
        .and_then(|name| name.rsplit_once('.'))
        .map(|(_, ext)| ext.to_ascii_lowercase());
    match ext.as_deref() {
        Some("pdf") | None => "application/pdf".into(),
        Some("txt" | "md") => "text/plain".into(),
        Some("csv") => "text/csv".into(),
        Some("json") => "application/json".into(),
        Some("mp4") => "video/mp4".into(),
        Some("mp3") => "audio/mpeg".into(),
        Some("wav") => "audio/wav".into(),
        _ => "application/octet-stream".into(),
    }
}

fn parse_file_part(part: &Value) -> Result<ContentPart> {
    let filename = non_empty_str(
        part.get("filename")
            .or_else(|| part.pointer("/file/filename"))
            .or_else(|| part.get("title")),
    )
    .map(str::to_owned);
    if let Some(file_id) = non_empty_str(
        part.get("file_id")
            .or_else(|| part.pointer("/file/file_id"))
            .or_else(|| part.pointer("/source/file_id")),
    ) {
        return Ok(ContentPart::Media {
            kind: MediaKind::File,
            source: MediaSource::FileId {
                file_id: file_id.to_owned(),
            },
            filename,
        });
    }
    if let Some(url) = non_empty_str(
        part.get("file_url")
            .or_else(|| part.pointer("/file/file_url"))
            .or_else(|| part.pointer("/source/url")),
    ) {
        let source = if url.starts_with("data:") {
            let (mime_type, data) = parse_data_url(url)?;
            MediaSource::Inline { mime_type, data }
        } else if url.starts_with("http://") || url.starts_with("https://") {
            MediaSource::Url {
                url: url.to_owned(),
                mime_type: non_empty_str(part.pointer("/source/media_type")).map(str::to_owned),
            }
        } else {
            return Err(Error::Protocol(
                "file_url must be a data URL or http(s) URL".into(),
            ));
        };
        return Ok(ContentPart::Media {
            kind: MediaKind::File,
            source,
            filename,
        });
    }
    if let Some(raw) = non_empty_str(
        part.get("file_data")
            .or_else(|| part.pointer("/file/file_data"))
            .or_else(|| part.pointer("/source/data")),
    ) {
        let (mime_type, data) = if raw.starts_with("data:") {
            parse_data_url(raw)?
        } else {
            let mime = non_empty_str(
                part.pointer("/source/media_type")
                    .or_else(|| part.get("media_type")),
            )
            .map(str::to_owned)
            .unwrap_or_else(|| infer_file_mime(filename.as_deref()));
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(raw)
                .map_err(|_| Error::Protocol("invalid base64 file_data".into()))?;
            (mime, decoded)
        };
        return Ok(ContentPart::Media {
            kind: MediaKind::File,
            source: MediaSource::Inline { mime_type, data },
            filename,
        });
    }
    Err(Error::Protocol(
        "file/document part requires file_data, file_url, file_id, or base64 source".into(),
    ))
}

fn parse_tool_result_content(value: Option<&Value>) -> Result<(String, Vec<ContentPart>)> {
    let Some(value) = value else {
        return Ok((String::new(), Vec::new()));
    };
    if let Some(array) = value.as_array() {
        let has_media = array.iter().any(|part| {
            part.get("type")
                .and_then(Value::as_str)
                .is_some_and(is_media_part_type)
        });
        if has_media {
            let parts = parse_parts(Some(value))?;
            let joined = parts
                .iter()
                .filter_map(|part| match part {
                    ContentPart::Text { text } => Some(text.as_str()),
                    ContentPart::Image { .. } | ContentPart::Media { .. } => None,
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

    #[test]
    fn multimodal_audio_video_file_and_remote_urls_parse_across_user_and_tool_outputs() {
        let wav_b64 = base64::engine::general_purpose::STANDARD.encode(b"RIFF-fake-wav");
        let mp4_b64 = base64::engine::general_purpose::STANDARD.encode(b"ftyp-fake-mp4");
        let pdf_b64 = base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.7-fake");

        let responses_req = json!({
            "model": "codex/gpt-6.3-astra",
            "input": [
                {
                    "type": "message",
                    "role": "user",
                    "content": [
                        { "type": "input_audio", "audio_url": format!("data:audio/wav;base64,{wav_b64}") },
                        { "type": "input_video", "video_url": "https://cdn.example.com/demo.mp4" },
                        {
                            "type": "input_file",
                            "filename": "script.pdf",
                            "file_data": format!("data:application/pdf;base64,{pdf_b64}")
                        },
                        { "type": "input_image", "file_id": "file-img-123" }
                    ]
                },
                {
                    "type": "function_call",
                    "call_id": "call_audio_1",
                    "name": "extract_audio",
                    "arguments": "{}"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_audio_1",
                    "output": [
                        { "type": "input_text", "text": "extracted clip" },
                        { "type": "input_audio", "audio_url": format!("data:audio/mpeg;base64,{wav_b64}") }
                    ]
                }
            ]
        });

        let parsed_resp =
            parse(Protocol::Responses, &responses_req).expect("parse multimodal responses");
        let ProjectedContent::Parts(user_parts) = &parsed_resp.request.history[0].content else {
            panic!("expected user parts");
        };
        assert_eq!(user_parts.len(), 4);
        assert!(matches!(
            &user_parts[0],
            ContentPart::Media {
                kind: crate::model::MediaKind::Audio,
                source: crate::model::MediaSource::Inline { mime_type, data },
                ..
            } if mime_type == "audio/wav" && data == b"RIFF-fake-wav"
        ));
        assert!(matches!(
            &user_parts[1],
            ContentPart::Media {
                kind: crate::model::MediaKind::Video,
                source: crate::model::MediaSource::Url { url, .. },
                ..
            } if url == "https://cdn.example.com/demo.mp4"
        ));
        assert!(matches!(
            &user_parts[2],
            ContentPart::Media {
                kind: crate::model::MediaKind::File,
                source: crate::model::MediaSource::Inline { mime_type, data },
                filename: Some(name),
            } if mime_type == "application/pdf" && data == b"%PDF-1.7-fake" && name == "script.pdf"
        ));
        assert!(matches!(
            &user_parts[3],
            ContentPart::Media {
                kind: crate::model::MediaKind::Image,
                source: crate::model::MediaSource::FileId { file_id },
                ..
            } if file_id == "file-img-123"
        ));

        let ProjectedContent::ToolResult(tool_res) = &parsed_resp.request.history[2].content else {
            panic!("expected tool result");
        };
        assert_eq!(tool_res.content, "extracted clip");
        assert_eq!(tool_res.provider_parts.len(), 2);

        let chat_req = json!({
            "model": "grok/grok-4.20",
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "input_audio", "input_audio": { "data": wav_b64, "format": "mp3" } },
                    { "type": "video_url", "video_url": { "url": format!("data:video/mp4;base64,{mp4_b64}") } },
                    { "type": "file", "file": { "filename": "doc.pdf", "file_data": pdf_b64 } }
                ]
            }]
        });
        let parsed_chat = parse(Protocol::Chat, &chat_req).expect("parse multimodal chat");
        let ProjectedContent::Parts(chat_parts) = &parsed_chat.request.history[0].content else {
            panic!("expected chat parts");
        };
        assert_eq!(chat_parts.len(), 3);

        let anthropic_req = json!({
            "model": "zed/claude-sonnet-4-6",
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "document",
                    "title": "spec.pdf",
                    "source": {
                        "type": "base64",
                        "media_type": "application/pdf",
                        "data": pdf_b64
                    }
                }]
            }]
        });
        let parsed_anth =
            parse(Protocol::Messages, &anthropic_req).expect("parse multimodal anthropic");
        let ProjectedContent::Parts(anth_parts) = &parsed_anth.request.history[0].content else {
            panic!("expected anthropic parts");
        };
        assert_eq!(anth_parts.len(), 1);
    }
}
