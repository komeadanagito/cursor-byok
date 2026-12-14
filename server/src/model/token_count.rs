//! Estimates provider-visible context size and formats configured token counts.

use super::{ContentPart, ProjectedContent, ProjectedMessage, PromptSpec};

const TOKENS_PER_MESSAGE_OVERHEAD: u64 = 8;
const TOKENS_PER_TOOL_CALL_OVERHEAD: u64 = 6;
const TOKENS_PER_IMAGE: u64 = 1_024;

pub(crate) fn estimate_context_tokens(prompt: &PromptSpec, messages: &[ProjectedMessage]) -> u64 {
    let instructions = estimate_text_tokens(&prompt.instructions);
    let tools = prompt.tools.iter().fold(0_u64, |total, tool| {
        total.saturating_add(estimate_json_tokens(tool))
    });
    instructions
        .saturating_add(tools)
        .saturating_add(estimate_projected_messages_tokens(messages))
}

pub(crate) fn estimate_projected_messages_tokens(messages: &[ProjectedMessage]) -> u64 {
    messages.iter().fold(0_u64, |total, message| {
        total.saturating_add(estimate_message_tokens(message))
    })
}

fn estimate_message_tokens(message: &ProjectedMessage) -> u64 {
    let content = match &message.content {
        ProjectedContent::Parts(parts) => estimate_parts_tokens(parts),
        ProjectedContent::Assistant {
            text,
            thinking,
            replay_state: _,
            calls,
        } => {
            let calls = calls.iter().fold(0_u64, |total, call| {
                total
                    .saturating_add(TOKENS_PER_TOOL_CALL_OVERHEAD)
                    .saturating_add(estimate_text_tokens(&call.call_id))
                    .saturating_add(estimate_text_tokens(&call.name))
                    .saturating_add(estimate_json_tokens(&call.arguments))
            });
            estimate_text_tokens(text)
                .saturating_add(estimate_text_tokens(thinking))
                .saturating_add(calls)
        }
        ProjectedContent::ToolResult(result) => {
            let content = if result.provider_parts.is_empty() {
                estimate_text_tokens(&result.content).saturating_add(
                    result
                        .image
                        .as_ref()
                        .map(|image| {
                            TOKENS_PER_IMAGE.saturating_add(estimate_text_tokens(&image.mime_type))
                        })
                        .unwrap_or_default(),
                )
            } else {
                estimate_parts_tokens(&result.provider_parts)
            };
            estimate_text_tokens(&result.call_id)
                .saturating_add(estimate_text_tokens(&result.name))
                .saturating_add(content)
        }
    };
    TOKENS_PER_MESSAGE_OVERHEAD.saturating_add(content)
}

fn estimate_parts_tokens(parts: &[ContentPart]) -> u64 {
    parts.iter().fold(0_u64, |total, part| {
        let tokens = match part {
            ContentPart::Text { text } => estimate_text_tokens(text),
            ContentPart::Image { mime_type, .. } => {
                TOKENS_PER_IMAGE.saturating_add(estimate_text_tokens(mime_type))
            }
            ContentPart::Media { source, .. } => match source {
                crate::model::MediaSource::Inline {
                    mime_type, data, ..
                } => TOKENS_PER_IMAGE
                    .saturating_add((data.len() as u64) / 4096)
                    .saturating_add(estimate_text_tokens(mime_type)),
                crate::model::MediaSource::Url { url, .. } => {
                    TOKENS_PER_IMAGE.saturating_add(estimate_text_tokens(url))
                }
                crate::model::MediaSource::FileId { file_id } => {
                    TOKENS_PER_IMAGE.saturating_add(estimate_text_tokens(file_id))
                }
            },
        };
        total.saturating_add(tokens)
    })
}

fn estimate_json_tokens(value: &impl serde::Serialize) -> u64 {
    serde_json::to_string(value)
        .map(|value| estimate_text_tokens(&value))
        .unwrap_or_default()
}

fn estimate_text_tokens(text: &str) -> u64 {
    let text = text.trim();
    if text.is_empty() {
        return 0;
    }
    let characters = text.chars().count() as u64;
    characters
        .div_ceil(4)
        .saturating_add(text.bytes().filter(|byte| *byte == b'\n').count() as u64)
        .max(1)
}

pub(crate) fn parse_token_count(value: &str) -> Option<u64> {
    let value = value.trim().to_ascii_lowercase();
    let (number, multiplier) = match value.chars().last()? {
        'k' => (&value[..value.len() - 1], 1_000),
        'm' => (&value[..value.len() - 1], 1_000_000),
        _ => (value.as_str(), 1),
    };
    number.parse::<u64>().ok()?.checked_mul(multiplier)
}

/// Gateway catalogs report windows such as 262144 and 1048576, which are not
/// decimal multiples but are what the models actually run with. Round to the
/// unit a picker reads naturally: 262144 → 262K, 1048576 → 1M.
pub(crate) fn format_token_count(tokens: u64) -> String {
    if tokens >= 1_000 {
        let thousands = (tokens + 500) / 1_000;
        if thousands >= 1_000 {
            return format!("{}M", (tokens + 500_000) / 1_000_000);
        }
        return format!("{thousands}K");
    }
    tokens.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        ProviderReplayState, Role, ToolCallContent, ToolDefinition, ToolResultContent,
    };

    fn prompt() -> PromptSpec {
        PromptSpec {
            instructions: "system instructions".into(),
            tools: vec![ToolDefinition {
                name: "Read".into(),
                description: "Read a file".into(),
                parameters: serde_json::json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            }],
        }
    }

    #[test]
    fn context_estimate_grows_with_provider_visible_text_and_tools() {
        let short = vec![ProjectedMessage {
            message_id: "short".into(),
            role: Role::User,
            content: ProjectedContent::Parts(vec![ContentPart::Text {
                text: "hello".into(),
            }]),
        }];
        let long = vec![ProjectedMessage {
            message_id: "long".into(),
            role: Role::User,
            content: ProjectedContent::Parts(vec![ContentPart::Text {
                text: "x".repeat(40_000),
            }]),
        }];
        let without_tools = PromptSpec {
            instructions: prompt().instructions,
            tools: Vec::new(),
        };

        assert!(
            estimate_context_tokens(&prompt(), &short)
                > estimate_context_tokens(&without_tools, &short)
        );
        assert!(
            estimate_context_tokens(&prompt(), &long) > estimate_context_tokens(&prompt(), &short)
        );
    }

    #[test]
    fn token_counts_round_to_a_readable_unit() {
        assert_eq!(format_token_count(200_000), "200K");
        assert_eq!(format_token_count(1_048_576), "1M");
        assert_eq!(format_token_count(922_000), "922K");
        assert_eq!(format_token_count(262_144), "262K");
        assert_eq!(format_token_count(512), "512");
    }

    #[test]
    fn context_estimate_counts_tool_calls_results_and_images() {
        let assistant = ProjectedMessage {
            message_id: "assistant".into(),
            role: Role::Assistant,
            content: ProjectedContent::Assistant {
                text: String::new(),
                thinking: "reasoning".into(),
                replay_state: None,
                calls: vec![ToolCallContent {
                    index: 0,
                    call_id: "call-1".into(),
                    name: "Read".into(),
                    arguments: serde_json::json!({"path": "/tmp/file"}),
                }],
            },
        };
        let text_result = ProjectedMessage {
            message_id: "result-text".into(),
            role: Role::Tool,
            content: ProjectedContent::ToolResult(ToolResultContent {
                call_id: "call-1".into(),
                name: "Read".into(),
                content: "file contents".into(),
                is_error: false,
                image: None,
                provider_parts: Vec::new(),
            }),
        };
        let image_result = ProjectedMessage {
            message_id: "result-image".into(),
            role: Role::Tool,
            content: ProjectedContent::ToolResult(ToolResultContent {
                call_id: "call-1".into(),
                name: "Read".into(),
                content: "file contents".into(),
                is_error: false,
                image: None,
                provider_parts: vec![ContentPart::Image {
                    mime_type: "image/png".into(),
                    data: vec![0; 32],
                }],
            }),
        };

        let base = estimate_context_tokens(&prompt(), &[]);
        let with_call = estimate_context_tokens(&prompt(), std::slice::from_ref(&assistant));
        let with_text = estimate_context_tokens(&prompt(), &[assistant.clone(), text_result]);
        let with_image = estimate_context_tokens(&prompt(), &[assistant, image_result]);
        assert!(with_call > base);
        assert!(with_text > with_call);
        assert!(with_image > with_text);
    }

    #[test]
    fn assistant_replay_state_does_not_duplicate_thinking_or_count_signature() {
        let assistant = |replay_state| ProjectedMessage {
            message_id: "assistant".into(),
            role: Role::Assistant,
            content: ProjectedContent::Assistant {
                text: "answer".into(),
                thinking: "reasoning".repeat(1_000),
                replay_state,
                calls: Vec::new(),
            },
        };
        let without_replay = assistant(None);
        let with_replay = assistant(Some(ProviderReplayState {
            provider_kind: "anthropic".into(),
            value: serde_json::json!({
                "blocks": [{
                    "type": "thinking",
                    "thinking": "reasoning".repeat(1_000),
                    "signature": "s".repeat(282_100)
                }]
            }),
        }));

        assert_eq!(
            estimate_projected_messages_tokens(&[without_replay]),
            estimate_projected_messages_tokens(&[with_replay])
        );
    }
}
