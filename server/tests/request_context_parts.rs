//! Verifies a Run reads the request-context parts Cursor stages by Blob ID.
#[path = "support/fake_provider.rs"]
mod fake_provider;
#[path = "support/fixtures.rs"]
mod fixtures;

use std::sync::Arc;

use cursor_server::{
    cursor::{
        prompting::{PromptAssets, PromptCompiler},
        protocol::connect,
        protocol::proto::agent::v1 as pb,
        TransportCommand, TransportRegistry,
    },
    model::{ContentPart, ProjectedContent},
    provider::{FinishReason, ModelEvent},
    store::BlobId,
};
use prost::Message;

const RULE: &str = "Always answer in haiku.";

/// Cursor stages each part in its client Blob store under the digest of its
/// own encoding and only sends the references. Asking Cursor to rebuild the
/// whole context instead is a second round trip that Cursor sometimes never
/// answers, which left the turn waiting with no reply.
#[tokio::test]
async fn staged_context_parts_are_read_by_blob_id_and_cached_for_the_next_turn() {
    let (_store_dir, store) = fixtures::temp_store().await;
    let provider = fake_provider::FakeProvider::default();
    provider.push(stop("call-1"));
    provider.push(stop("call-2"));
    let registry = registry(store, &provider);

    let rules = pb::RequestContextRulesPart {
        non_file_rules: vec![pb::CursorRule {
            content: RULE.into(),
            ..Default::default()
        }],
        ..Default::default()
    }
    .encode_to_vec();
    let rules_id = BlobId::digest(&rules);

    let first = drive(
        &registry,
        "parts-request-1",
        "parts-user-1",
        &rules_id,
        &rules,
    )
    .await;
    assert_eq!(
        first.blob_gets, 1,
        "the missing rules part is read from Cursor once"
    );
    let second = drive(
        &registry,
        "parts-request-2",
        "parts-user-2",
        &rules_id,
        &rules,
    )
    .await;
    assert_eq!(
        second.blob_gets, 0,
        "a part read once is served from the local store on the next turn"
    );

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let context = requests[0]
        .history
        .iter()
        .find(|message| message.message_id.starts_with("request-context:"))
        .map(|message| {
            let ProjectedContent::Parts(parts) = &message.content else {
                panic!("request context message must be parts")
            };
            let [ContentPart::Text { text }] = parts.as_slice() else {
                panic!("request context message must be one text part")
            };
            text.clone()
        })
        .expect("the staged rules project as request context");
    assert!(
        context.contains(RULE),
        "the staged rule reaches the model: {context}"
    );

    registry.shutdown().await;
}

/// In Cursor's dual mode the whole context travels inline beside the
/// references, and the parts are not staged for reading.
#[tokio::test]
async fn an_inline_context_beside_its_references_is_used_as_sent() {
    let (_store_dir, store) = fixtures::temp_store().await;
    let provider = fake_provider::FakeProvider::default();
    provider.push(stop("call-1"));
    let registry = registry(store, &provider);

    let unstaged = BlobId::digest(b"never staged");
    let mut run = user_run("dual-request", "dual-user", &unstaged, 12);
    let Some(pb::agent_client_message::Message::RunRequest(request)) = run.message.as_mut() else {
        unreachable!()
    };
    let Some(pb::conversation_action::Action::UserMessageAction(action)) = request
        .action
        .as_mut()
        .and_then(|action| action.action.as_mut())
    else {
        unreachable!()
    };
    action.request_context = Some(pb::RequestContext {
        non_file_rules: vec![pb::CursorRule {
            content: RULE.into(),
            ..Default::default()
        }],
        ..Default::default()
    });

    let drove = drive_message(&registry, "dual-request", run, &unstaged, b"").await;
    assert_eq!(drove.blob_gets, 0, "an inline context needs no Blob read");
    let requests = provider.requests();
    assert!(
        requests[0]
            .history
            .iter()
            .any(|message| message.message_id.starts_with("request-context:")
                && format!("{:?}", message.content).contains(RULE)),
        "the inline rule reaches the model"
    );

    registry.shutdown().await;
}

struct Drive {
    blob_gets: usize,
}

async fn drive(
    registry: &TransportRegistry,
    request_id: &str,
    message_id: &str,
    rules_id: &BlobId,
    rules: &[u8],
) -> Drive {
    let run = user_run(request_id, message_id, rules_id, rules.len());
    drive_message(registry, request_id, run, rules_id, rules).await
}

async fn drive_message(
    registry: &TransportRegistry,
    request_id: &str,
    run: pb::AgentClientMessage,
    rules_id: &BlobId,
    rules: &[u8],
) -> Drive {
    let handle = registry.get_or_create(request_id).await.unwrap();
    let mut output = handle.subscribe();
    handle
        .command(TransportCommand::Append {
            seqno: 0,
            message: Box::new(run),
        })
        .await
        .unwrap();

    let mut append_seqno = 1;
    let mut blob_gets = 0;
    loop {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), output.recv())
            .await
            .expect("run finishes within timeout")
            .expect("output stays open until EndStream");
        let (flags, payload) = connect::decode_frames(&frame).unwrap().pop().unwrap();
        if flags & connect::END_STREAM_FLAG != 0 {
            break;
        }
        let reply = match pb::AgentServerMessage::decode(payload).unwrap().message {
            Some(pb::agent_server_message::Message::ExecServerMessage(exec)) => {
                assert!(
                    !matches!(
                        exec.message,
                        Some(pb::exec_server_message::Message::RequestContextArgs(_))
                    ),
                    "a Run with staged parts must not ask Cursor to rebuild its context"
                );
                continue;
            }
            Some(pb::agent_server_message::Message::KvServerMessage(kv)) => match kv.message {
                Some(pb::kv_server_message::Message::GetBlobArgs(get)) => {
                    let found = get.blob_id == rules_id.as_bytes();
                    blob_gets += usize::from(found);
                    kv_reply(
                        kv.id,
                        pb::kv_client_message::Message::GetBlobResult(pb::GetBlobResult {
                            blob_data: found.then(|| rules.to_vec()),
                            ..Default::default()
                        }),
                    )
                }
                _ => kv_reply(
                    kv.id,
                    pb::kv_client_message::Message::SetBlobResult(pb::SetBlobResult {
                        error: None,
                    }),
                ),
            },
            _ => continue,
        };
        handle
            .command(TransportCommand::Append {
                seqno: append_seqno,
                message: Box::new(reply),
            })
            .await
            .unwrap();
        append_seqno += 1;
    }
    Drive { blob_gets }
}

fn registry(
    store: cursor_server::store::Store,
    provider: &fake_provider::FakeProvider,
) -> TransportRegistry {
    let assets = PromptAssets::load(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("prompt/cursor")
            .as_path(),
    )
    .unwrap();
    TransportRegistry::new(
        store,
        Arc::new(provider.clone()),
        PromptCompiler::new(assets),
    )
}

fn stop(model_call_id: &str) -> Vec<ModelEvent> {
    vec![
        ModelEvent::Start {
            model_call_id: model_call_id.into(),
        },
        ModelEvent::TextStart,
        ModelEvent::TextDelta("ok".into()),
        ModelEvent::TextEnd,
        ModelEvent::Done(FinishReason::Stop),
    ]
}

fn kv_reply(id: u32, message: pb::kv_client_message::Message) -> pb::AgentClientMessage {
    pb::AgentClientMessage {
        message: Some(pb::agent_client_message::Message::KvClientMessage(
            pb::KvClientMessage {
                id,
                message: Some(message),
            },
        )),
    }
}

fn user_run(
    request_id: &str,
    message_id: &str,
    rules_id: &BlobId,
    rules_len: usize,
) -> pb::AgentClientMessage {
    pb::AgentClientMessage {
        message: Some(pb::agent_client_message::Message::RunRequest(
            pb::AgentRunRequest {
                action: Some(pb::ConversationAction {
                    action: Some(pb::conversation_action::Action::UserMessageAction(
                        pb::UserMessageAction {
                            user_message: Some(pb::UserMessage {
                                text: "hello".into(),
                                message_id: message_id.into(),
                                mode: pb::AgentMode::Agent as i32,
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                    )),
                    request_context_parts: Some(pb::RequestContextPartReferences {
                        rules_blob_id: rules_id.as_bytes().to_vec(),
                        rules_byte_length: rules_len as u32,
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                conversation_id: Some("parts-conversation".into()),
                run_id: Some(request_id.into()),
                requested_model: Some(pb::RequestedModel {
                    model_id: "test-model".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )),
    }
}
