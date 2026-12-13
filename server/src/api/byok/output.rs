//! Encodes normalized model events into Chat, Responses, and Anthropic Messages responses.
use std::{
    collections::{BTreeMap, HashSet},
    convert::Infallible,
};

use axum::{
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    model::{ProviderReplayState, Usage},
    provider::{FinishReason, ModelEvent, ProviderStream},
    Error, Result,
};

use super::{protocol::Protocol, replay};

#[derive(Default)]
struct ToolOutput {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct Output {
    text: String,
    thinking: String,
    replay_state: Option<ProviderReplayState>,
    tools: BTreeMap<usize, ToolOutput>,
    usage: Option<Usage>,
    finish: Option<FinishReason>,
}

impl Output {
    fn update(&mut self, event: &ModelEvent) {
        match event {
            ModelEvent::TextDelta(delta) => self.text.push_str(delta),
            ModelEvent::ThinkingDelta(delta) => self.thinking.push_str(delta),
            ModelEvent::ProviderReplayState(state) => self.replay_state = Some(state.clone()),
            ModelEvent::ToolCallStart {
                index,
                call_id,
                name,
            } => {
                self.tools.insert(
                    *index,
                    ToolOutput {
                        id: call_id.clone(),
                        name: name.clone(),
                        arguments: String::new(),
                    },
                );
            }
            ModelEvent::ToolCallArgumentsDelta { index, delta } => {
                if let Some(tool) = self.tools.get_mut(index) {
                    tool.arguments.push_str(delta);
                }
            }
            ModelEvent::Usage(usage) => self.usage = Some(*usage),
            ModelEvent::Done(reason) => self.finish = Some(*reason),
            _ => {}
        }
    }

    fn json(&self, protocol: Protocol, id: &str, model: &str) -> Value {
        let usage = self.usage_json(protocol);
        let finish = match self.finish.unwrap_or(FinishReason::Stop) {
            FinishReason::Stop => "stop",
            FinishReason::Length => "length",
            FinishReason::ToolUse => "tool_calls",
        };
        match protocol {
            Protocol::Chat => json!({"id":id,"object":"chat.completion","created":0,"model":model,
                "choices":[{"index":0,"message":{"role":"assistant","content":self.text,
                    "tool_calls":self.tools.values().map(|tool| json!({"id":tool.id,"type":"function",
                        "function":{"name":tool.name,"arguments":tool.arguments}})).collect::<Vec<_>>()},"finish_reason":finish}],
                "usage":usage}),
            Protocol::Responses => {
                let mut items = replay::build_responses_reasoning_items(
                    id,
                    &self.thinking,
                    self.replay_state.as_ref(),
                );
                if !self.text.is_empty() {
                    items.push(json!({"id":format!("msg_{id}"),"type":"message","status":"completed",
                    "role":"assistant","content":[{"type":"output_text","text":self.text,"annotations":[]}]}));
                }
                items.extend(self.tools.values().map(|tool| json!({"type":"function_call","id":format!("fc_{}",tool.id),
                    "call_id":tool.id,"name":tool.name,"arguments":tool.arguments,"status":"completed"})));
                json!({"id":id,"object":"response","created_at":0,"status":"completed","model":model,
                    "output":items,"output_text":self.text,
                    "usage":usage})
            }
            Protocol::Messages => {
                let mut content = Vec::new();
                if !self.thinking.is_empty() {
                    let signature = self
                        .replay_state
                        .as_ref()
                        .map(replay::encode_token)
                        .unwrap_or_else(|| replay::NO_REPLAY_SIGNATURE.to_owned());
                    content.push(json!({
                        "type": "thinking",
                        "thinking": self.thinking,
                        "signature": signature,
                    }));
                } else if let Some(state) = &self.replay_state {
                    content.push(json!({
                        "type": "redacted_thinking",
                        "data": replay::encode_token(state),
                    }));
                }
                if !self.text.is_empty() {
                    content.push(json!({"type":"text","text":self.text}));
                }
                content.extend(self.tools.values().map(|tool| {
                    json!({"type":"tool_use","id":tool.id,"name":tool.name,
                    "input":serde_json::from_str::<Value>(&tool.arguments).unwrap_or(json!({}))})
                }));
                json!({"id":id,"type":"message","role":"assistant","model":model,"content":content,
                    "stop_reason":if self.tools.is_empty() { match self.finish { Some(FinishReason::Length) => "max_tokens", _ => "end_turn" } } else { "tool_use" },
                    "stop_sequence":null,"usage":usage})
            }
        }
    }

    fn usage_json(&self, protocol: Protocol) -> Value {
        let usage = self.usage.unwrap_or_default();
        let input = usage
            .context_input_tokens
            .or(usage.input_tokens)
            .unwrap_or(0);
        let output = usage.output_tokens.unwrap_or(0);
        match protocol {
            Protocol::Chat => {
                let mut value = json!({"prompt_tokens":input,"completion_tokens":output,
                    "total_tokens":usage.total_tokens.unwrap_or(input.saturating_add(output))});
                if let Some(cached) = usage.cache_read_tokens {
                    value["prompt_tokens_details"] = json!({"cached_tokens":cached});
                }
                if let Some(reasoning) = usage.reasoning_tokens {
                    value["completion_tokens_details"] = json!({"reasoning_tokens":reasoning});
                }
                value
            }
            Protocol::Responses => {
                let mut value = json!({"input_tokens":input,"output_tokens":output,
                    "total_tokens":usage.total_tokens.unwrap_or(input.saturating_add(output))});
                if let Some(cached) = usage.cache_read_tokens {
                    value["input_tokens_details"] = json!({"cached_tokens":cached});
                }
                if let Some(reasoning) = usage.reasoning_tokens {
                    value["output_tokens_details"] = json!({"reasoning_tokens":reasoning});
                }
                value
            }
            Protocol::Messages => {
                let uncached =
                    usage
                        .context_input_tokens
                        .map_or(usage.input_tokens.unwrap_or(0), |total| {
                            total
                                .saturating_sub(usage.cache_read_tokens.unwrap_or(0))
                                .saturating_sub(usage.cache_write_tokens.unwrap_or(0))
                        });
                let mut value = json!({"input_tokens":uncached,"output_tokens":output});
                if let Some(cached) = usage.cache_read_tokens {
                    value["cache_read_input_tokens"] = json!(cached);
                }
                if let Some(written) = usage.cache_write_tokens {
                    value["cache_creation_input_tokens"] = json!(written);
                }
                value
            }
        }
    }
}

pub(super) async fn complete(
    protocol: Protocol,
    mut stream: ProviderStream,
    id: &str,
    model: &str,
) -> Result<Json<Value>> {
    let mut output = Output::default();
    while let Some(event) = stream.next().await {
        output.update(&event?);
    }
    if output.finish.is_none() {
        return Err(Error::Provider(
            "model stream ended without completion".into(),
        ));
    }
    Ok(Json(output.json(protocol, id, model)))
}

struct CancelOnDrop(CancellationToken);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[derive(Default)]
struct StreamState {
    next_index: usize,
    thinking_index: Option<usize>,
    thinking_closed: bool,
    reasoning_item_done: bool,
    text_index: Option<usize>,
    text_closed: bool,
    tool_indices: BTreeMap<usize, usize>,
    closed_tools: HashSet<usize>,
}

impl StreamState {
    fn ensure_thinking_index(&mut self) -> usize {
        *self.thinking_index.get_or_insert_with(|| {
            let idx = self.next_index;
            self.next_index += 1;
            idx
        })
    }

    fn ensure_text_index(&mut self) -> usize {
        *self.text_index.get_or_insert_with(|| {
            let idx = self.next_index;
            self.next_index += 1;
            idx
        })
    }

    fn ensure_tool_index(&mut self, tool_index: usize) -> usize {
        if let Some(&idx) = self.tool_indices.get(&tool_index) {
            return idx;
        }
        let idx = self.next_index;
        self.next_index += 1;
        self.tool_indices.insert(tool_index, idx);
        idx
    }
}

pub(super) fn streamed(
    protocol: Protocol,
    mut provider: ProviderStream,
    cancellation: CancellationToken,
    id: String,
    model: String,
) -> Response {
    let events = async_stream::stream! {
        let _cancel = CancelOnDrop(cancellation);
        let mut output = Output::default();
        let mut state = StreamState::default();
        if matches!(protocol, Protocol::Chat) {
            yield Ok::<Event, Infallible>(Event::default().data(chat_chunk(&id, &model, json!({"role":"assistant"}), Value::Null).to_string()));
        } else if matches!(protocol, Protocol::Responses) {
            yield Ok(Event::default().event("response.created").data(json!({"type":"response.created","response":{"id":id,"object":"response","created_at":0,"status":"in_progress","model":model,"output":[]}}).to_string()));
            yield Ok(Event::default().event("response.in_progress").data(json!({"type":"response.in_progress","response":{"id":id,"object":"response","created_at":0,"status":"in_progress","model":model,"output":[]}}).to_string()));
        } else {
            yield Ok(Event::default().event("message_start").data(json!({"type":"message_start","message":{"id":id,"type":"message","role":"assistant","model":model,"content":[],"usage":{"input_tokens":0,"output_tokens":0}}}).to_string()));
        }

        while let Some(result) = provider.next().await {
            match result {
                Ok(event) => {
                    if matches!(event, ModelEvent::ThinkingDelta(_))
                        && state.thinking_index.is_none()
                        && !matches!(protocol, Protocol::Chat)
                    {
                        for (name, value) in stream_events(protocol, &ModelEvent::ThinkingStart, &id, &model, &output, &mut state) {
                            yield Ok(Event::default().event(name).data(value.to_string()));
                        }
                    }
                    if matches!(
                        event,
                        ModelEvent::TextStart
                            | ModelEvent::TextDelta(_)
                            | ModelEvent::ToolCallStart { .. }
                            | ModelEvent::ProviderReplayState(_)
                            | ModelEvent::Done(_)
                    ) && state.thinking_index.is_some()
                        && !state.thinking_closed
                    {
                        for (name, value) in stream_events(protocol, &ModelEvent::ThinkingEnd, &id, &model, &output, &mut state) {
                            yield Ok(Event::default().event(name).data(value.to_string()));
                        }
                    }
                    if matches!(event, ModelEvent::TextDelta(_))
                        && state.text_index.is_none()
                        && !matches!(protocol, Protocol::Chat)
                    {
                        for (name, value) in stream_events(protocol, &ModelEvent::TextStart, &id, &model, &output, &mut state) {
                            yield Ok(Event::default().event(name).data(value.to_string()));
                        }
                    }
                    if matches!(event, ModelEvent::Done(_)) {
                        if state.text_index.is_some() && !state.text_closed {
                            for (name, value) in stream_events(protocol, &ModelEvent::TextEnd, &id, &model, &output, &mut state) {
                                yield Ok(Event::default().event(name).data(value.to_string()));
                            }
                        }
                        let unclosed_tools: Vec<usize> = output
                            .tools
                            .keys()
                            .filter(|index| !state.closed_tools.contains(*index))
                            .copied()
                            .collect();
                        for index in unclosed_tools {
                            for (name, value) in stream_events(protocol, &ModelEvent::ToolCallEnd { index }, &id, &model, &output, &mut state) {
                                yield Ok(Event::default().event(name).data(value.to_string()));
                            }
                        }
                        if matches!(protocol, Protocol::Responses) && !state.reasoning_item_done {
                            for (name, value) in finalize_responses_reasoning(&id, &output, &mut state) {
                                yield Ok(Event::default().event(name).data(value.to_string()));
                            }
                        }
                    }
                    output.update(&event);
                    for (name, value) in stream_events(protocol, &event, &id, &model, &output, &mut state) {
                        yield Ok(Event::default().event(name).data(value.to_string()));
                    }
                }
                Err(error) => {
                    yield Ok(Event::default().event("error").data(json!({"error":{"message":error.to_string(),"type":"upstream_error"}}).to_string()));
                    return;
                }
            }
        }
        if output.finish.is_some() && matches!(protocol, Protocol::Chat) {
            yield Ok(Event::default().data("[DONE]"));
        }
    };
    Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response()
}

fn finalize_responses_reasoning(
    id: &str,
    output: &Output,
    state: &mut StreamState,
) -> Vec<(&'static str, Value)> {
    state.reasoning_item_done = true;
    let items =
        replay::build_responses_reasoning_items(id, &output.thinking, output.replay_state.as_ref());
    if items.is_empty() {
        return Vec::new();
    }
    let mut events = Vec::new();
    let mut iter = items.into_iter();
    if let Some(thinking_idx) = state.thinking_index {
        if let Some(first) = iter.next() {
            events.push((
                "response.output_item.done",
                json!({"type":"response.output_item.done","output_index":thinking_idx,"item":first}),
            ));
        }
    }
    for item in iter {
        let idx = state.next_index;
        state.next_index += 1;
        events.push((
            "response.output_item.added",
            json!({"type":"response.output_item.added","output_index":idx,"item":item}),
        ));
        events.push((
            "response.output_item.done",
            json!({"type":"response.output_item.done","output_index":idx,"item":item}),
        ));
    }
    events
}

fn chat_chunk(id: &str, model: &str, delta: Value, finish: Value) -> Value {
    json!({"id":id,"object":"chat.completion.chunk","created":0,"model":model,
        "choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
}

fn stream_events(
    protocol: Protocol,
    event: &ModelEvent,
    id: &str,
    model: &str,
    output: &Output,
    state: &mut StreamState,
) -> Vec<(&'static str, Value)> {
    match protocol {
        Protocol::Chat => match event {
            ModelEvent::TextDelta(delta) => vec![(
                "message",
                chat_chunk(id, model, json!({"content":delta}), Value::Null),
            )],
            ModelEvent::ToolCallStart {
                index,
                call_id,
                name,
            } => vec![(
                "message",
                chat_chunk(
                    id,
                    model,
                    json!({"tool_calls":[{"index":index,"id":call_id,"type":"function","function":{"name":name,"arguments":""}}]}),
                    Value::Null,
                ),
            )],
            ModelEvent::ToolCallArgumentsDelta { index, delta } => vec![(
                "message",
                chat_chunk(
                    id,
                    model,
                    json!({"tool_calls":[{"index":index,"function":{"arguments":delta}}]}),
                    Value::Null,
                ),
            )],
            ModelEvent::Done(reason) => {
                let finish = match reason {
                    FinishReason::Stop => "stop",
                    FinishReason::Length => "length",
                    FinishReason::ToolUse => "tool_calls",
                };
                let mut events = vec![("message", chat_chunk(id, model, json!({}), json!(finish)))];
                if output.usage.is_some() {
                    events.push((
                        "message",
                        json!({"id":id,"object":"chat.completion.chunk","created":0,"model":model,
                            "choices":[],"usage":output.usage_json(protocol)}),
                    ));
                }
                events
            }
            _ => Vec::new(),
        },
        Protocol::Responses => match event {
            ModelEvent::ThinkingStart if state.thinking_index.is_none() => {
                let idx = state.ensure_thinking_index();
                let item_id = format!("rs_{id}");
                vec![
                    (
                        "response.output_item.added",
                        json!({"type":"response.output_item.added","output_index":idx,"item":{"id":item_id,"type":"reasoning","summary":[]}}),
                    ),
                    (
                        "response.reasoning_summary_part.added",
                        json!({"type":"response.reasoning_summary_part.added","item_id":item_id,"output_index":idx,"summary_index":0,"part":{"type":"summary_text","text":""}}),
                    ),
                ]
            }
            ModelEvent::ThinkingDelta(delta) => {
                let idx = state.ensure_thinking_index();
                vec![(
                    "response.reasoning_summary_text.delta",
                    json!({"type":"response.reasoning_summary_text.delta","item_id":format!("rs_{id}"),"output_index":idx,"summary_index":0,"delta":delta}),
                )]
            }
            ModelEvent::ThinkingEnd if state.thinking_index.is_some() && !state.thinking_closed => {
                state.thinking_closed = true;
                let idx = state.thinking_index.unwrap();
                let item_id = format!("rs_{id}");
                vec![
                    (
                        "response.reasoning_summary_text.done",
                        json!({"type":"response.reasoning_summary_text.done","item_id":item_id,"output_index":idx,"summary_index":0,"text":output.thinking}),
                    ),
                    (
                        "response.reasoning_summary_part.done",
                        json!({"type":"response.reasoning_summary_part.done","item_id":item_id,"output_index":idx,"summary_index":0,"part":{"type":"summary_text","text":output.thinking}}),
                    ),
                ]
            }
            ModelEvent::TextStart if state.text_index.is_none() => {
                let idx = state.ensure_text_index();
                let item_id = format!("msg_{id}");
                vec![
                    (
                        "response.output_item.added",
                        json!({"type":"response.output_item.added","output_index":idx,"item":{"type":"message","id":item_id,"status":"in_progress","role":"assistant","content":[]}}),
                    ),
                    (
                        "response.content_part.added",
                        json!({"type":"response.content_part.added","item_id":item_id,"output_index":idx,"content_index":0,"part":{"type":"output_text","text":"","annotations":[]}}),
                    ),
                ]
            }
            ModelEvent::TextDelta(delta) => {
                let idx = state.ensure_text_index();
                vec![(
                    "response.output_text.delta",
                    json!({"type":"response.output_text.delta","item_id":format!("msg_{id}"),"delta":delta,"output_index":idx,"content_index":0}),
                )]
            }
            ModelEvent::TextEnd if state.text_index.is_some() && !state.text_closed => {
                state.text_closed = true;
                let idx = state.text_index.unwrap();
                let item_id = format!("msg_{id}");
                vec![
                    (
                        "response.output_text.done",
                        json!({"type":"response.output_text.done","item_id":item_id,"text":output.text,"output_index":idx,"content_index":0}),
                    ),
                    (
                        "response.content_part.done",
                        json!({"type":"response.content_part.done","item_id":item_id,"output_index":idx,"content_index":0,"part":{"type":"output_text","text":output.text,"annotations":[]}}),
                    ),
                    (
                        "response.output_item.done",
                        json!({"type":"response.output_item.done","output_index":idx,"item":{"type":"message","id":item_id,"status":"completed","role":"assistant","content":[{"type":"output_text","text":output.text,"annotations":[]}]}}),
                    ),
                ]
            }
            ModelEvent::ToolCallStart {
                index,
                call_id,
                name,
            } => {
                let out_idx = state.ensure_tool_index(*index);
                vec![(
                    "response.output_item.added",
                    json!({"type":"response.output_item.added","output_index":out_idx,"item":{"type":"function_call","id":format!("fc_{call_id}"),"call_id":call_id,"name":name,"arguments":"","status":"in_progress"}}),
                )]
            }
            ModelEvent::ToolCallArgumentsDelta { index, delta } => {
                let out_idx = state.ensure_tool_index(*index);
                let call_id = output
                    .tools
                    .get(index)
                    .map(|tool| tool.id.as_str())
                    .unwrap_or_default();
                vec![(
                    "response.function_call_arguments.delta",
                    json!({"type":"response.function_call_arguments.delta","item_id":format!("fc_{call_id}"),"output_index":out_idx,"delta":delta}),
                )]
            }
            ModelEvent::ToolCallEnd { index } if state.closed_tools.insert(*index) => {
                let out_idx = state.ensure_tool_index(*index);
                let tool = output.tools.get(index);
                let arguments = tool.map(|tool| tool.arguments.as_str()).unwrap_or_default();
                let call_id = tool.map(|tool| tool.id.as_str()).unwrap_or_default();
                let item_id = format!("fc_{call_id}");
                vec![
                    (
                        "response.function_call_arguments.done",
                        json!({"type":"response.function_call_arguments.done","item_id":item_id,"output_index":out_idx,"arguments":arguments}),
                    ),
                    (
                        "response.output_item.done",
                        json!({"type":"response.output_item.done","output_index":out_idx,"item":{"type":"function_call","id":item_id,"call_id":call_id,"name":tool.map(|tool| tool.name.as_str()).unwrap_or("tool"),"arguments":arguments,"status":"completed"}}),
                    ),
                ]
            }
            ModelEvent::Done(_) => vec![(
                "response.completed",
                json!({"type":"response.completed","response":output.json(protocol,id,model)}),
            )],
            _ => Vec::new(),
        },
        Protocol::Messages => match event {
            ModelEvent::ThinkingStart if state.thinking_index.is_none() => {
                let idx = state.ensure_thinking_index();
                vec![(
                    "content_block_start",
                    json!({"type":"content_block_start","index":idx,"content_block":{"type":"thinking","thinking":""}}),
                )]
            }
            ModelEvent::ThinkingDelta(delta) => {
                let idx = state.ensure_thinking_index();
                vec![(
                    "content_block_delta",
                    json!({"type":"content_block_delta","index":idx,"delta":{"type":"thinking_delta","thinking":delta}}),
                )]
            }
            ModelEvent::ThinkingEnd if state.thinking_index.is_some() && !state.thinking_closed => {
                state.thinking_closed = true;
                let idx = state.thinking_index.unwrap();
                vec![
                    (
                        "content_block_delta",
                        json!({"type":"content_block_delta","index":idx,"delta":{"type":"signature_delta","signature":replay::NO_REPLAY_SIGNATURE}}),
                    ),
                    (
                        "content_block_stop",
                        json!({"type":"content_block_stop","index":idx}),
                    ),
                ]
            }
            ModelEvent::TextStart if state.text_index.is_none() => {
                let idx = state.ensure_text_index();
                vec![(
                    "content_block_start",
                    json!({"type":"content_block_start","index":idx,"content_block":{"type":"text","text":""}}),
                )]
            }
            ModelEvent::TextDelta(delta) => {
                let mut events = Vec::new();
                let idx = if let Some(idx) = state.text_index {
                    idx
                } else {
                    let idx = state.ensure_text_index();
                    events.push((
                        "content_block_start",
                        json!({"type":"content_block_start","index":idx,"content_block":{"type":"text","text":""}}),
                    ));
                    idx
                };
                events.push((
                    "content_block_delta",
                    json!({"type":"content_block_delta","index":idx,"delta":{"type":"text_delta","text":delta}}),
                ));
                events
            }
            ModelEvent::TextEnd if state.text_index.is_some() && !state.text_closed => {
                state.text_closed = true;
                let idx = state.text_index.unwrap();
                vec![(
                    "content_block_stop",
                    json!({"type":"content_block_stop","index":idx}),
                )]
            }
            ModelEvent::ToolCallStart {
                index,
                call_id,
                name,
            } => {
                let out_idx = state.ensure_tool_index(*index);
                vec![(
                    "content_block_start",
                    json!({"type":"content_block_start","index":out_idx,"content_block":{"type":"tool_use","id":call_id,"name":name,"input":{}}}),
                )]
            }
            ModelEvent::ToolCallArgumentsDelta { index, delta } => {
                let out_idx = state.ensure_tool_index(*index);
                vec![(
                    "content_block_delta",
                    json!({"type":"content_block_delta","index":out_idx,"delta":{"type":"input_json_delta","partial_json":delta}}),
                )]
            }
            ModelEvent::ToolCallEnd { index } if state.closed_tools.insert(*index) => {
                let out_idx = state.ensure_tool_index(*index);
                vec![(
                    "content_block_stop",
                    json!({"type":"content_block_stop","index":out_idx}),
                )]
            }
            ModelEvent::ProviderReplayState(replay_state) => {
                let mut events = Vec::new();
                if let Some(text_idx) = state.text_index.filter(|_| !state.text_closed) {
                    state.text_closed = true;
                    events.push((
                        "content_block_stop",
                        json!({"type":"content_block_stop","index":text_idx}),
                    ));
                }
                let idx = state.next_index;
                state.next_index += 1;
                let encoded = replay::encode_token(replay_state);
                events.push((
                    "content_block_start",
                    json!({"type":"content_block_start","index":idx,"content_block":{"type":"redacted_thinking","data":encoded}}),
                ));
                events.push((
                    "content_block_stop",
                    json!({"type":"content_block_stop","index":idx}),
                ));
                events
            }
            ModelEvent::Done(reason) => {
                let stop = match reason {
                    FinishReason::Stop => "end_turn",
                    FinishReason::Length => "max_tokens",
                    FinishReason::ToolUse => "tool_use",
                };
                vec![
                    (
                        "message_delta",
                        json!({"type":"message_delta","delta":{"stop_reason":stop,"stop_sequence":null},"usage":output.usage_json(protocol)}),
                    ),
                    ("message_stop", json!({"type":"message_stop"})),
                ]
            }
            _ => Vec::new(),
        },
    }
}
