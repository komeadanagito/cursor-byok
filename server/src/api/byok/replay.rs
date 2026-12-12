//! Encodes and decodes opaque provider replay state across stateless external wire protocols.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::model::ProviderReplayState;

const REPLAY_TOKEN_PREFIX: &str = "byok1:";
pub(super) const NO_REPLAY_SIGNATURE: &str = "byok1:none";

#[derive(Serialize, Deserialize)]
struct WireReplayEnvelope<'a> {
    #[serde(borrow)]
    k: &'a str,
    v: Value,
}

#[derive(Deserialize)]
struct OwnedWireReplayEnvelope {
    k: String,
    v: Value,
}

pub(super) fn encode_token(state: &ProviderReplayState) -> String {
    let payload = serde_json::to_vec(&WireReplayEnvelope {
        k: &state.provider_kind,
        v: state.value.clone(),
    })
    .expect("ProviderReplayState serializes to JSON");
    format!("{REPLAY_TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(payload))
}

pub(super) fn decode_token(token: &str) -> Option<ProviderReplayState> {
    let trimmed = token.trim();
    if trimmed == NO_REPLAY_SIGNATURE {
        return None;
    }
    let encoded = trimmed.strip_prefix(REPLAY_TOKEN_PREFIX)?;
    let bytes = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    let envelope: OwnedWireReplayEnvelope = serde_json::from_slice(&bytes).ok()?;
    (!envelope.k.is_empty()).then_some(ProviderReplayState {
        provider_kind: envelope.k,
        value: envelope.v,
    })
}

pub(super) fn build_responses_reasoning_items(
    id: &str,
    thinking: &str,
    replay_state: Option<&ProviderReplayState>,
) -> Vec<Value> {
    if let Some(state) = replay_state.filter(|state| state.provider_kind == "openai_responses") {
        if let Some(items) = state.value.get("items").and_then(Value::as_array) {
            if !items.is_empty() {
                return items
                    .iter()
                    .enumerate()
                    .map(|(idx, raw)| {
                        let mut item = raw.clone();
                        if let Some(obj) = item.as_object_mut() {
                            obj.insert("type".into(), Value::String("reasoning".into()));
                            if !obj
                                .get("id")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty())
                            {
                                obj.insert(
                                    "id".into(),
                                    Value::String(if idx == 0 {
                                        format!("rs_{id}")
                                    } else {
                                        format!("rs_{id}_{idx}")
                                    }),
                                );
                            }
                            let has_summary = obj
                                .get("summary")
                                .and_then(Value::as_array)
                                .is_some_and(|arr| !arr.is_empty());
                            if idx == 0 && !has_summary {
                                obj.insert(
                                    "summary".into(),
                                    if thinking.is_empty() {
                                        json!([])
                                    } else {
                                        json!([{"type": "summary_text", "text": thinking}])
                                    },
                                );
                            }
                        }
                        item
                    })
                    .collect();
            }
        }
    }

    if thinking.is_empty() && replay_state.is_none() {
        return Vec::new();
    }
    let mut item = json!({
        "id": format!("rs_{id}"),
        "type": "reasoning",
        "summary": if thinking.is_empty() {
            json!([])
        } else {
            json!([{"type": "summary_text", "text": thinking}])
        },
    });
    if let Some(state) = replay_state {
        item["encrypted_content"] = Value::String(encode_token(state));
    }
    vec![item]
}

pub(super) fn extract_responses_summary_text(item: &Value) -> String {
    let Some(summary) = item.get("summary").and_then(Value::as_array) else {
        return String::new();
    };
    summary
        .iter()
        .filter_map(|part| {
            part.as_str()
                .or_else(|| part.get("text").and_then(Value::as_str))
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn sanitize_openai_reasoning_item(item: &Value) -> Option<Value> {
    let obj = item.as_object()?;
    if !obj.contains_key("encrypted_content") && !obj.contains_key("id") {
        return None;
    }
    let mut projected = serde_json::Map::new();
    projected.insert("type".into(), Value::String("reasoning".into()));
    for key in ["id", "summary", "content", "encrypted_content"] {
        if let Some(val) = obj.get(key) {
            projected.insert(key.into(), val.clone());
        }
    }
    Some(Value::Object(projected))
}
