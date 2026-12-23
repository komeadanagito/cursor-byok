//! Exercises the Agent wire protocol through real browser connections.
#[path = "web_tests/cursor_revert.rs"]
mod cursor_revert;
#[path = "web_tests/desktop.rs"]
mod desktop;

use std::collections::HashMap;

use futures_util::SinkExt;
use prost::Message as _;
use tokio::{net::TcpListener, net::TcpStream, sync::mpsc};
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, Message as Frame},
    MaybeTlsStream, WebSocketStream,
};

use super::super::{
    relay::{testing::FakeCursor, Relay},
    ssh::{testing::cursor_state, SshChats},
};
use super::*;
use crate::{
    cursor::{conversation::UpstreamRetries, transport::MessageModes},
    model::{
        CanonicalMessage, ConversationId, ModelSpec, Origin, PreparedRun, PromptSpec, Role,
        RunAction, RunId, RunKind,
    },
    run::RunEvent,
    store::Store,
};

/// A real directory, so the file preview tests can write into it. The string
/// is leaked once; the directory itself lives as long as the test binary.
fn workspace_path() -> &'static str {
    use std::sync::OnceLock;
    static PATH: OnceLock<&'static str> = OnceLock::new();
    PATH.get_or_init(|| {
        let directory = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(directory.path().join("shop")).unwrap();
        let path = directory.path().join("shop").to_string_lossy().into_owned();
        std::mem::forget(directory);
        Box::leak(path.into_boxed_str())
    })
}

struct Computer {
    runtime: Workspace,
    relay: Relay,
    modes: MessageModes,
    store: Store,
    retries: UpstreamRetries,
    access: Arc<Access>,
    address: String,
    stop: CancellationToken,
}

impl Computer {
    async fn start() -> Self {
        let directory = tempfile::tempdir().unwrap().keep();
        let url = format!("sqlite://{}", directory.join("state.db").display());
        let store = Store::connect(&url).await.unwrap();
        let cursor = cursor_state(&[(
            "far",
            "deploy",
            "vscode-remote",
            "ssh-remote+box",
            "/srv/app",
        )])
        .await;
        let (relay, modes) = (Relay::default(), MessageModes::default());
        let retries = UpstreamRetries::default();
        let sessions = Sessions::new(
            relay.clone(),
            modes.clone(),
            SshChats::new(store.clone(), Some(cursor)),
            retries.clone(),
        );
        let stop = CancellationToken::new();
        let access = Arc::new(Access::open(store.clone(), stop.clone()).await.unwrap());
        let runtime = Workspace::new(
            sessions,
            AgentHub::disabled(),
            Models::new(store.clone(), None),
        );
        let phones = Phones::new(access.clone(), runtime.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        tokio::spawn({
            let runtime = runtime.clone();
            async move { runtime.sessions.follow(&runtime.overview).await }
        });
        let served = router(phones);
        tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
        Self {
            runtime,
            relay,
            modes,
            store,
            retries,
            access,
            address,
            stop,
        }
    }

    /// A run of the SSH conversation as this server kept it.
    async fn runs_over_ssh(&self, run: &str, messages: &[CanonicalMessage]) {
        let conversation_id = ConversationId::new("far");
        let base_checkpoint_id = self
            .store
            .import_checkpoint(&conversation_id, messages)
            .await
            .unwrap();
        self.store
            .claim_run(&PreparedRun {
                run_id: RunId::new(run),
                cursor_request_id: None,
                conversation_id,
                kind: RunKind::Root,
                model: ModelSpec::new("model"),
                prompt: PromptSpec {
                    instructions: String::new(),
                    tools: Vec::new(),
                },
                initial_messages: Vec::new(),
                action: RunAction::Start,
                base_checkpoint_id,
            })
            .await
            .unwrap();
    }

    async fn token(&self) -> String {
        let code = self.access.new_pairing_code().await.code;
        let paired = self.access.pair(&code, "phone", None).await;
        paired.unwrap().unwrap()
    }

    async fn phone(&self) -> Phone {
        let mut phone = Phone::connect(&self.address, &self.address).await.unwrap();
        phone.say(json!({"token": self.token().await})).await;
        phone
    }
}

struct Phone(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Phone {
    async fn connect(
        address: &str,
        origin: &str,
    ) -> std::result::Result<Self, tokio_tungstenite::tungstenite::Error> {
        let mut request = format!("ws://{address}/ws").into_client_request().unwrap();
        let origin = format!("http://{origin}").parse().unwrap();
        request.headers_mut().insert("origin", origin);
        Ok(Self(tokio_tungstenite::connect_async(request).await?.0))
    }

    async fn say(&mut self, message: Value) {
        self.0.send(Frame::text(message.to_string())).await.unwrap();
    }

    /// The next message that satisfies `wanted`.
    async fn hear(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let frame = self.0.next().await.expect("the server hung up").unwrap();
                if let Frame::Text(text) = frame {
                    let message: Value = serde_json::from_str(&text).unwrap();
                    if wanted(&message) {
                        return message;
                    }
                }
            }
        })
        .await
        .expect("the message did not come")
    }

    async fn hear_type(&mut self, kind: &str) -> Value {
        self.hear(|message| message["type"] == kind).await
    }

    async fn command(&mut self, command: Value) -> Value {
        self.say(json!({"command": command})).await;
        self.hear(|message| {
            [
                "done",
                "refused",
                "menu",
                "directories",
                "project_files",
                "project_preview",
                "image_preview",
                "git_status",
                "git_diff",
                "git_commit",
                "worktree_removed",
                "checkpoints",
                "checkpoint_diff",
                "checkpoint_reverted",
                "handoff_prepared",
                "handoff_done",
            ]
            .contains(&message["type"].as_str().unwrap_or_default())
        })
        .await
    }
}

type Action = Box<dyn FnOnce(&FakeCursor) + Send>;

/// Answers the overview as Cursor does, and hands every other call to the test.
struct Agents {
    calls: mpsc::UnboundedReceiver<(String, String, Vec<u8>)>,
    send: mpsc::UnboundedSender<Action>,
    streams: HashMap<String, String>,
    watch_id: Arc<parking_lot::Mutex<Option<String>>>,
}

impl Agents {
    fn open(relay: &Relay, sessions: Vec<pb::AgentHostSession>) -> Self {
        let mut cursor = FakeCursor::connect(relay);
        let (call, calls) = mpsc::unbounded_channel();
        let (send, mut actions) = mpsc::unbounded_channel::<Action>();
        let watch_id = Arc::new(parking_lot::Mutex::new(None));
        let watch_slot = Arc::clone(&watch_id);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    action = actions.recv() => match action {
                        Some(action) => action(&cursor),
                        None => return,
                    },
                    request = cursor.next() => {
                        let Some((id, method, data)) = request else { return };
                        let method = method.rsplit('/').next().unwrap().to_owned();
                        match method.as_str() {
                            "WatchSessions" => {
                                *watch_slot.lock() = Some(id.clone());
                                cursor.answer(&id, &pb::WatchAgentHostSessionsEvent {
                                    event: Some(pb::watch_agent_host_sessions_event::Event::Snapshot(
                                        pb::AgentHostSessionsSnapshot { sessions: sessions.clone() },
                                    )),
                                });
                            }
                            "ListWorkspaces" => cursor.answer(&id, &pb::ListAgentHostWorkspacesResponse {
                                workspaces: vec![workspace()],
                            }),
                            "CancelRequest" => {}
                            _ => { let _ = call.send((id, method, data)); }
                        }
                    }
                }
            }
        });
        Self {
            calls,
            send,
            streams: HashMap::new(),
            watch_id,
        }
    }

    fn watch_event(&self, event: pb::watch_agent_host_sessions_event::Event) {
        let id = self
            .watch_id
            .lock()
            .clone()
            .expect("WatchSessions not opened yet");
        self.answer(&id, pb::WatchAgentHostSessionsEvent { event: Some(event) });
    }

    async fn called<Request: prost::Message + Default>(
        &mut self,
        method: &str,
    ) -> (String, Request) {
        let call = tokio::time::timeout(Duration::from_secs(10), self.calls.recv());
        let (id, found, data) = call.await.expect("Cursor was not called").unwrap();
        assert_eq!(found, method);
        (id, Request::decode(data.as_slice()).unwrap())
    }

    /// Takes the phone's attach, so that `event` reaches it.
    async fn attached(&mut self, session: &str) {
        let (id, request) = self
            .called::<pb::AttachAgentHostSessionRequest>("AttachSession")
            .await;
        assert_eq!(request.session_id, session);
        self.streams.insert(session.into(), id);
    }

    fn answer(&self, id: &str, message: impl prost::Message + 'static) {
        let id = id.to_owned();
        let _ = self
            .send
            .send(Box::new(move |cursor| cursor.answer(&id, &message)));
    }

    fn event(&self, session: &str, event: Event) {
        self.answer(
            &self.streams[session],
            pb::AgentHostSessionEvent {
                event_id: 1,
                event: Some(event),
            },
        );
    }
}

fn workspace() -> pb::AgentHostWorkspace {
    pb::AgentHostWorkspace {
        workspace_paths: vec![workspace_path().into()],
        ..Default::default()
    }
}

fn session(id: &str) -> pb::AgentHostSession {
    pb::AgentHostSession {
        session_id: id.into(),
        title: Some(format!("about {id}")),
        status: pb::AgentHostSessionStatus::AwaitingInput as i32,
        model_id: Some("model-a".into()),
        workspace: Some(workspace()),
        ..Default::default()
    }
}

fn says(text: &str) -> Event {
    Event::InteractionUpdate(pb::InteractionUpdate {
        message: Some(pb::interaction_update::Message::TextDelta(
            pb::TextDeltaUpdate {
                text: text.into(),
                ..Default::default()
            },
        )),
    })
}

fn started() -> Event {
    Event::TurnStarted(pb::AgentHostTurnStarted {
        turn_id: "turn".into(),
    })
}

fn asks() -> Event {
    Event::TurnAwaitingInput(pb::AgentHostTurnAwaitingInput {
        turn_id: "turn".into(),
        interaction_id: "ask".into(),
        question: Some(pb::agent_host_turn_awaiting_input::Question::ExecApproval(
            pb::AgentHostApprovalRequest::default(),
        )),
        ..Default::default()
    })
}

#[tokio::test]
async fn only_the_page_itself_may_connect() {
    let computer = Computer::start().await;
    assert!(Phone::connect(&computer.address, "elsewhere.example")
        .await
        .is_err());
    assert!(Phone::connect(&computer.address, &computer.address)
        .await
        .is_ok());
}

#[tokio::test]
async fn a_device_that_is_not_paired_is_turned_away() {
    let computer = Computer::start().await;
    let mut phone = Phone::connect(&computer.address, &computer.address)
        .await
        .unwrap();
    phone.say(json!({"token": "guess"})).await;
    phone.hear_type("unpaired").await;
}

#[tokio::test]
async fn turning_remote_control_off_ends_the_session_but_not_the_pairing() {
    let computer = Computer::start().await;
    let mut phone = computer.phone().await;
    phone.hear_type("overview").await;
    computer.stop.cancel();
    let rest = async {
        let mut heard = Vec::new();
        while let Some(Ok(Frame::Text(text))) = phone.0.next().await {
            heard.push(text);
        }
        heard
    };
    let rest = tokio::time::timeout(Duration::from_secs(10), rest).await;
    let rest = rest.expect("the session went on");
    assert!(!rest.iter().any(|text| text.contains("unpaired")));
}

#[tokio::test]
async fn the_overview_follows_cursor_as_it_comes_and_goes() {
    let computer = Computer::start().await;
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == false).await;
    let agents = Agents::open(&computer.relay, vec![session("one")]);
    let overview = phone
        .hear(|it| it["workspaces"][0]["chats"][0]["id"] == "one")
        .await;
    let shop = &overview["workspaces"][0];
    assert_eq!(
        (&shop["id"], &shop["title"]),
        (&json!(workspace_path()), &json!("shop"))
    );
    assert_eq!(shop["chats"][0]["label"], "about one");
    assert_eq!(shop["chats"][0]["state"], "waiting");
    drop(agents);
    computer.relay.close();
    phone.hear(|it| it["reachable"] == false).await;
}

#[tokio::test]
async fn an_attached_conversation_starts_with_its_history_and_then_sends_only_what_changes() {
    let computer = Computer::start().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.say(json!({"attach": "one"})).await;
    agents.attached("one").await;
    agents.event(
        "one",
        Event::ConversationState(pb::ConversationStateStructure {
            turns: vec![b"turn".to_vec()],
            mode: Some(pb::AgentMode::Plan as i32),
            ..Default::default()
        }),
    );
    let blob = |id: &[u8], data: Vec<u8>| pb::AgentHostSessionBlob {
        blob_id: id.to_vec(),
        data,
    };
    let (id, asked) = agents
        .called::<pb::GetAgentHostSessionBlobsRequest>("GetSessionBlobs")
        .await;
    assert_eq!(asked.blob_ids, vec![b"turn".to_vec()]);
    let turn = pb::ConversationTurnStructure {
        turn: Some(
            pb::conversation_turn_structure::Turn::AgentConversationTurn(
                pb::AgentConversationTurnStructure {
                    user_message: b"user".to_vec(),
                    ..Default::default()
                },
            ),
        ),
    };
    agents.answer(
        &id,
        pb::GetAgentHostSessionBlobsResponse {
            blobs: vec![blob(b"turn", turn.encode_to_vec())],
            ..Default::default()
        },
    );
    let (id, _) = agents
        .called::<pb::GetAgentHostSessionBlobsRequest>("GetSessionBlobs")
        .await;
    let user = pb::UserMessage {
        text: "earlier".into(),
        ..Default::default()
    };
    agents.answer(
        &id,
        pb::GetAgentHostSessionBlobsResponse {
            blobs: vec![blob(b"user", user.encode_to_vec())],
            ..Default::default()
        },
    );
    let chat = phone.hear(|it| it["rows"][0]["text"] == "earlier").await;
    assert_eq!((&chat["from"], &chat["mode"]), (&json!(0), &json!("plan")));
    agents.event("one", says("now"));
    let chat = phone
        .hear(|it| it["type"] == "chat" && it["from"] == 1)
        .await;
    assert_eq!(chat["rows"].as_array().unwrap().len(), 1);
    assert_eq!(chat["rows"][0]["blocks"][0]["runs"][0]["text"], "now");
}

#[tokio::test]
async fn a_new_conversation_begins_with_its_first_message_in_the_chosen_mode_and_model() {
    let computer = Computer::start().await;
    let other = computer.add_model().await;
    let mut agents = Agents::open(&computer.relay, Vec::new());
    let mut phone = computer.phone().await;
    phone
        .hear(|it| it["workspaces"][0]["id"] == workspace_path())
        .await;
    phone.say(json!({"draft": workspace_path()})).await;
    for pick in [
        json!({"type": "pick", "kind": "mode", "id": "plan"}),
        json!({"type": "pick", "kind": "model", "id": other}),
    ] {
        assert_eq!(phone.command(pick).await["type"], "done");
    }
    let photo = uuid::Uuid::new_v4().to_string();
    let png = test_png(4);
    assert_eq!(
        phone.command(image_chunk(&photo, 0, &png, true)).await["type"],
        "done"
    );
    phone
        .say(json!({"command": {"type": "send", "text": "hello", "images": [photo]}}))
        .await;
    let (id, create) = agents
        .called::<pb::CreateAgentHostSessionRequest>("CreateSession")
        .await;
    assert_eq!(
        create.session_options.unwrap().workspace_paths,
        vec![workspace_path().to_owned()]
    );
    agents.answer(&id, pb::CreateAgentHostSessionResponse {});
    agents.attached(&create.session_id).await;
    let (id, message) = agents
        .called::<pb::SendAgentHostMessageRequest>("SendMessage")
        .await;
    assert_eq!(message.text, "hello");
    assert_eq!(message.requested_model.unwrap().model_id, other);
    agents.answer(&id, pb::SendAgentHostMessageResponse::default());
    let done = phone.hear_type("done").await;
    assert_eq!(done["session"], json!(create.session_id));
    let chat = phone
        .hear(|it| it["type"] == "chat" && it["session"] == json!(create.session_id))
        .await;
    assert_eq!(chat["draft"], Value::Null);

    // What Cursor later asks this server to run carries no mode of its own.
    let mut run = pb::AgentClientMessage {
        message: Some(pb::agent_client_message::Message::RunRequest(
            pb::AgentRunRequest {
                action: Some(pb::ConversationAction {
                    action: Some(pb::conversation_action::Action::UserMessageAction(
                        pb::UserMessageAction {
                            user_message: Some(pb::UserMessage {
                                message_id: message.message_id.unwrap(),
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )),
    };
    computer.modes.fill(&mut run);
    computer.modes.fill(&mut run);
    let text = format!("{run:?}");
    assert!(text.contains("mode: Plan"), "{text}");
    let Some(pb::agent_client_message::Message::RunRequest(request)) = run.message else {
        panic!()
    };
    let Some(pb::conversation_action::Action::UserMessageAction(action)) =
        request.action.unwrap().action
    else {
        panic!()
    };
    let images = action
        .user_message
        .unwrap()
        .selected_context
        .unwrap()
        .selected_images;
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].mime_type, "image/png");
    assert_eq!(
        images[0].data_or_blob_id,
        Some(pb::selected_image::DataOrBlobId::Data(png))
    );
}

#[tokio::test]
async fn a_conversation_keeps_its_model_until_another_is_picked() {
    let computer = Computer::start().await;
    let other = computer.add_model().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"attach": "one"})).await;
    agents.attached("one").await;
    for (pick, expected) in [(None, "model-a"), (Some(other.as_str()), other.as_str())] {
        if let Some(id) = pick {
            phone
                .command(json!({"type": "pick", "kind": "model", "id": id}))
                .await;
        }
        phone
            .say(json!({"command": {"type": "send", "text": "go on"}}))
            .await;
        let (id, message) = agents
            .called::<pb::SendAgentHostMessageRequest>("SendMessage")
            .await;
        assert_eq!(message.requested_model.unwrap().model_id, expected);
        agents.answer(&id, pb::SendAgentHostMessageResponse::default());
        phone.hear_type("done").await;
    }
}

#[tokio::test]
async fn a_conversation_cannot_begin_where_cursor_has_no_workspace() {
    let computer = Computer::start().await;
    let other = computer.add_model().await;
    let _agents = Agents::open(&computer.relay, Vec::new());
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"draft": "/etc"})).await;
    phone
        .command(json!({"type": "pick", "kind": "model", "id": other}))
        .await;
    let reply = phone
        .command(json!({"type": "send", "text": "hello"}))
        .await;
    assert_eq!(reply["code"], "gone");
}

#[tokio::test]
async fn an_approval_reaches_cursor_once_and_a_late_one_is_refused() {
    let computer = Computer::start().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.say(json!({"attach": "one"})).await;
    agents.attached("one").await;
    agents.event("one", started());
    agents.event("one", asks());
    phone.hear(|it| it["asked"][0]["id"] == "ask").await;
    for (verdict, approved, status, reply) in [
        (
            "reject",
            false,
            pb::AgentHostInteractionResponseStatus::Accepted,
            "done",
        ),
        (
            "approve",
            true,
            pb::AgentHostInteractionResponseStatus::AlreadyResolved,
            "refused",
        ),
    ] {
        phone
            .say(json!({"command": {"type": "answer", "id": "ask", "verdict": verdict}}))
            .await;
        let (id, request) = agents
            .called::<pb::RespondToAgentHostInteractionRequest>("RespondToInteraction")
            .await;
        use pb::respond_to_agent_host_interaction_request::Answer;
        let Some(Answer::ExecApproval(result)) = request.answer else {
            panic!("not an approval");
        };
        assert_eq!(result.approved, approved);
        agents.answer(
            &id,
            pb::RespondToAgentHostInteractionResponse {
                status: status as i32,
            },
        );
        phone.hear_type(reply).await;
    }
}

#[tokio::test]
async fn stop_interrupts_the_running_turn_and_only_that() {
    let computer = Computer::start().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.say(json!({"attach": "one"})).await;
    agents.attached("one").await;
    assert_eq!(phone.command(json!({"type": "stop"})).await["code"], "gone");
    agents.event("one", started());
    phone.hear(|it| it["running"] == true).await;
    phone.say(json!({"command": {"type": "stop"}})).await;
    let (id, request) = agents
        .called::<pb::InterruptAgentHostTurnRequest>("InterruptTurn")
        .await;
    assert_eq!(request.turn_id, "turn");
    agents.answer(
        &id,
        pb::InterruptAgentHostTurnResponse { interrupted: true },
    );
    phone.hear_type("done").await;
}

#[tokio::test]
async fn a_conversation_is_taken_up_again_after_cursor_reconnects() {
    let computer = Computer::start().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.say(json!({"attach": "one"})).await;
    agents.attached("one").await;
    agents.event("one", says("before"));
    phone.hear(|it| it["rows"][0]["key"] == "1").await;
    drop(agents);
    computer.relay.close();
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    agents.attached("one").await;
    agents.event("one", says("after"));
    phone
        .hear(|it| it["rows"][0]["blocks"][0]["runs"][0]["text"] == "after")
        .await;
}

#[tokio::test]
async fn a_history_of_more_parts_than_cursor_gives_at_once_is_read_whole() {
    const STEPS: usize = 150;
    const CURSOR_LIMIT: usize = 64;
    let computer = Computer::start().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.say(json!({"attach": "one"})).await;
    agents.attached("one").await;
    agents.event(
        "one",
        Event::ConversationState(pb::ConversationStateStructure {
            turns: vec![b"turn".to_vec()],
            ..Default::default()
        }),
    );
    let turn = pb::ConversationTurnStructure {
        turn: Some(
            pb::conversation_turn_structure::Turn::AgentConversationTurn(
                pb::AgentConversationTurnStructure {
                    steps: (0..STEPS).map(|step| vec![step as u8]).collect(),
                    ..Default::default()
                },
            ),
        ),
    };
    let blob_of = |id: &Vec<u8>| {
        if id == b"turn" {
            return turn.encode_to_vec();
        }
        pb::ConversationStep {
            message: Some(pb::conversation_step::Message::AssistantMessage(
                pb::AssistantMessage {
                    text: format!("step {}", id[0]),
                },
            )),
        }
        .encode_to_vec()
    };
    let calls = 1 + STEPS.div_ceil(CURSOR_LIMIT);
    for _ in 0..calls {
        let (id, asked) = agents
            .called::<pb::GetAgentHostSessionBlobsRequest>("GetSessionBlobs")
            .await;
        assert!(asked.blob_ids.len() <= CURSOR_LIMIT);
        let blobs = asked.blob_ids.iter().map(|id| pb::AgentHostSessionBlob {
            blob_id: id.clone(),
            data: blob_of(id),
        });
        agents.answer(
            &id,
            pb::GetAgentHostSessionBlobsResponse {
                blobs: blobs.collect(),
                ..Default::default()
            },
        );
    }
    let chat = phone
        .hear(|it| it["rows"].as_array().is_some_and(|rows| !rows.is_empty()))
        .await;
    let rows = chat["rows"].as_array().unwrap();
    assert_eq!(rows.len(), STEPS);
    let last = &rows[STEPS - 1]["blocks"][0]["runs"][0]["text"];
    assert_eq!(*last, format!("step {}", STEPS - 1));
}

#[tokio::test]
async fn the_phone_is_told_while_the_model_is_tried_again_and_when_it_answers() {
    let computer = Computer::start().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.say(json!({"attach": "one"})).await;
    agents.attached("one").await;
    agents.event("one", started());
    let chat = phone.hear(|it| it["running"] == true).await;
    assert_eq!(chat["retry"], Value::Null);
    let run = computer.retries.of("one");
    run.hear(&RunEvent::ModelAttemptFailed {
        attempt: 2,
        message: "busy".into(),
    });
    phone.hear(|it| it["retry"] == 2).await;
    run.hear(&RunEvent::TextStart);
    phone
        .hear(|it| it["type"] == "chat" && it["retry"].is_null())
        .await;
}

#[tokio::test]
async fn ssh_text_goes_to_the_original_cursor_session_without_local_workspace_access() {
    let asked = |id: &str, text: &str| {
        let text = format!("<user_query>{text}</user_query>");
        CanonicalMessage::text(id, Role::User, Origin::User, text)
    };
    let computer = Computer::start().await;
    let other = computer.add_model().await;
    let first = asked("a", "deploy it");
    computer
        .runs_over_ssh("first", std::slice::from_ref(&first))
        .await;
    let mut agents = Agents::open(&computer.relay, Vec::new());
    let mut phone = computer.phone().await;
    let overview = phone
        .hear(|it| {
            let workspaces = it["workspaces"].as_array();
            workspaces.is_some_and(|all| all.iter().any(|one| one["host"] == "box"))
        })
        .await;
    let workspaces = overview["workspaces"].as_array().unwrap();
    let far = workspaces.iter().find(|it| it["host"] == "box").unwrap();
    assert_eq!(far["title"], "app");
    assert_eq!(far["chats"][0]["id"], "far");
    assert_eq!(far["chats"][0]["readOnly"], true);

    phone.say(json!({"attach": "far"})).await;
    let chat = phone.hear(|it| it["rows"][0]["text"] == "deploy it").await;
    assert_eq!(chat["readOnly"], true);
    assert_eq!(chat["running"], true);
    phone
        .say(json!({"command":{"type":"send","text":"and now"}}))
        .await;
    let (id, message) = agents
        .called::<pb::SendAgentHostMessageRequest>("SendMessage")
        .await;
    assert_eq!(message.session_id, "far");
    assert_eq!(message.text, "and now");
    agents.answer(&id, pb::SendAgentHostMessageResponse::default());
    phone.hear_type("done").await;
    for command in [
        json!({"type": "stop"}),
        json!({"type": "pick", "kind": "mode", "id": "plan"}),
    ] {
        assert_eq!(phone.command(command).await["code"], "read_only");
    }
    computer
        .runs_over_ssh("second", &[first, asked("b", "once more")])
        .await;
    phone
        .hear(|it| it["from"] == 1 && it["rows"][0]["text"] == "once more")
        .await;

    // A workspace of another computer is no place to begin a conversation.
    phone.say(json!({"draft": "ssh://box/srv/app"})).await;
    phone
        .command(json!({"type": "pick", "kind": "model", "id": other}))
        .await;
    let reply = phone
        .command(json!({"type": "send", "text": "hello"}))
        .await;
    assert_eq!(reply["code"], "gone");
}

#[tokio::test]
async fn context_and_effort_are_shown_and_go_with_the_next_message() {
    let computer = Computer::start().await;
    let other = computer.add_model().await;
    let model = computer
        .store
        .create_model(
            &serde_json::from_value(json!({
                "display_name": "Mine",
                "type": "openai",
                "base_url": "https://example.com/v1",
                "api_key": "key",
                "openai_endpoint": crate::model::OPENAI_CHAT_ENDPOINT,
                "tooltip_data": "Mine",
                "model_id": "maker-1",
                "context_window_tokens": 500_000,
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let mut one = session("one");
    one.model_id = Some(model.model_hash);
    let mut agents = Agents::open(&computer.relay, vec![one]);
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"attach": "one"})).await;
    agents.attached("one").await;
    let chat = phone
        .hear(|it| it["tuning"]["context"]["label"] == "500K")
        .await;
    assert_eq!(chat["tuning"]["context"]["now"], "500k");
    let efforts = chat["tuning"]["effort"]["items"].as_array().unwrap();
    assert!(efforts.iter().any(|it| it["id"] == "xhigh"));
    for (kind, id, reply) in [
        ("context", "1m", "done"),
        ("effort", "xhigh", "done"),
        ("effort", "endless", "refused"),
    ] {
        let pick = json!({"type": "pick", "kind": kind, "id": id});
        assert_eq!(phone.command(pick).await["type"], reply);
    }
    phone
        .say(json!({"command": {"type": "send", "text": "go on"}}))
        .await;
    let (id, message) = agents
        .called::<pb::SendAgentHostMessageRequest>("SendMessage")
        .await;
    let sent = message.requested_model.unwrap().parameters;
    let sent = sent
        .iter()
        .map(|it| (it.id.as_str(), it.value.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(sent, [("context", "1m"), ("reasoning", "xhigh")]);
    agents.answer(&id, pb::SendAgentHostMessageResponse::default());
    phone.hear_type("done").await;

    // Another model may not have what was set for this one.
    let picked = phone
        .command(json!({"type": "pick", "kind": "model", "id": other}))
        .await;
    assert_eq!(picked["type"], "done");
    let switched = phone
        .hear(|it| it["type"] == "chat" && it["modelId"] == other)
        .await;
    // Configured models still offer context choices after the previous overrides are cleared.
    let tuning = &switched["tuning"];
    assert!(tuning["context"]["items"].is_array());
    assert_ne!(tuning["context"]["now"], "1m");
    assert_ne!(tuning["effort"]["now"], "xhigh");
}

fn asks_shell(id: &str, command: &str) -> Event {
    Event::TurnAwaitingInput(pb::AgentHostTurnAwaitingInput {
        turn_id: "turn".into(),
        interaction_id: id.into(),
        question: Some(pb::agent_host_turn_awaiting_input::Question::ExecApproval(
            pb::AgentHostApprovalRequest {
                operation: Some(pb::AgentHostApprovalOperation {
                    details: Some(pb::agent_host_approval_operation::Details::Shell(
                        pb::AgentHostApprovalShellDetails {
                            command: command.into(),
                            ..Default::default()
                        },
                    )),
                }),
                ..Default::default()
            },
        )),
        ..Default::default()
    })
}

fn asks_read(id: &str) -> Event {
    Event::TurnAwaitingInput(pb::AgentHostTurnAwaitingInput {
        turn_id: "turn".into(),
        interaction_id: id.into(),
        question: Some(pb::agent_host_turn_awaiting_input::Question::ExecApproval(
            pb::AgentHostApprovalRequest {
                operation: Some(pb::AgentHostApprovalOperation {
                    details: Some(pb::agent_host_approval_operation::Details::Read(
                        pb::AgentHostApprovalReadDetails {
                            path: "/etc/passwd".into(),
                            ..Default::default()
                        },
                    )),
                }),
                ..Default::default()
            },
        )),
        ..Default::default()
    })
}

#[tokio::test]
async fn an_always_verdict_answers_later_approvals_of_the_same_kind_itself() {
    let computer = Computer::start().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.say(json!({"attach": "one"})).await;
    agents.attached("one").await;
    agents.event("one", started());
    agents.event("one", asks_shell("ask-1", "ls"));
    phone.hear(|it| it["asked"][0]["id"] == "ask-1").await;
    phone
        .say(json!({"command": {"type": "answer", "id": "ask-1", "verdict": "always"}}))
        .await;
    let (id, request) = agents
        .called::<pb::RespondToAgentHostInteractionRequest>("RespondToInteraction")
        .await;
    use pb::respond_to_agent_host_interaction_request::Answer;
    let Some(Answer::ExecApproval(result)) = request.answer else {
        panic!("not an approval");
    };
    assert!(result.approved, "always answers this approval too");
    agents.answer(
        &id,
        pb::RespondToAgentHostInteractionResponse {
            status: pb::AgentHostInteractionResponseStatus::Accepted as i32,
        },
    );
    agents.event(
        "one",
        Event::InteractionResolved(pb::AgentHostInteractionResolved {
            interaction_id: "ask-1".into(),
            ..Default::default()
        }),
    );
    phone.hear_type("done").await;

    // The next command approval is answered without the phone doing anything.
    agents.event("one", asks_shell("ask-2", "make test"));
    let (id, request) = agents
        .called::<pb::RespondToAgentHostInteractionRequest>("RespondToInteraction")
        .await;
    let Some(Answer::ExecApproval(result)) = request.answer else {
        panic!("not an approval");
    };
    assert!(result.approved);
    assert_eq!(request.interaction_id, "ask-2");
    agents.answer(
        &id,
        pb::RespondToAgentHostInteractionResponse {
            status: pb::AgentHostInteractionResponseStatus::Accepted as i32,
        },
    );
    // Cursor settles an accepted interaction and the phone stops asking it.
    agents.event(
        "one",
        Event::InteractionResolved(pb::AgentHostInteractionResolved {
            interaction_id: "ask-2".into(),
            ..Default::default()
        }),
    );
    // Another kind is still asked rather than answered.
    agents.event("one", asks_read("ask-3"));
    phone.hear(|it| it["asked"][0]["id"] == "ask-3").await;
}

async fn get_file(
    computer: &Computer,
    token: &str,
    query: &str,
    origin: &str,
) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!("http://{}/api/file?{query}", computer.address))
        .header("origin", format!("http://{origin}"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn a_paired_device_reads_files_of_the_open_workspace() {
    let computer = Computer::start().await;
    let _agents = Agents::open(&computer.relay, vec![session("one")]);
    std::fs::write(format!("{}/main.rs", workspace_path()), "fn main() {}").unwrap();
    let token = computer.token().await;
    let inside = get_file(
        &computer,
        &token,
        &format!("path={}/main.rs", workspace_path()),
        &computer.address,
    )
    .await;
    assert_eq!(inside.status(), 200);
    assert_eq!(inside.text().await.unwrap(), "fn main() {}");
    std::fs::remove_file(format!("{}/main.rs", workspace_path())).unwrap();
}

#[tokio::test]
async fn files_outside_the_workspace_and_without_a_token_are_refused() {
    let computer = Computer::start().await;
    let _agents = Agents::open(&computer.relay, vec![session("one")]);
    let token = computer.token().await;
    let secret = tempfile::tempdir().unwrap();
    std::fs::write(secret.path().join("secret.txt"), "hidden").unwrap();
    let outside = get_file(
        &computer,
        &token,
        &format!("path={}", secret.path().join("secret.txt").display()),
        &computer.address,
    )
    .await;
    assert_eq!(outside.status(), 404);
    // A path inside the workspace by its words alone — a symlink or .. — is out too.
    let sneaky = get_file(
        &computer,
        &token,
        &format!("path={}/../secret.txt", workspace_path()),
        &computer.address,
    )
    .await;
    assert_eq!(sneaky.status(), 404);
    let anonymous = get_file(
        &computer,
        "",
        &format!("path={}/main.rs", workspace_path()),
        &computer.address,
    )
    .await;
    assert_eq!(anonymous.status(), 401);
    let foreign = get_file(
        &computer,
        &token,
        &format!("path={}/main.rs", workspace_path()),
        "evil.example",
    )
    .await;
    assert_eq!(foreign.status(), 403);
}

// Browsers send no Origin on a same-origin GET (the preview's fetch and the
// image load both), so the guard cannot require one; Sec-Fetch-Site is what
// marks another site's page instead.
#[tokio::test]
async fn a_same_origin_get_without_an_origin_header_reads_the_file() {
    let computer = Computer::start().await;
    let _agents = Agents::open(&computer.relay, vec![session("one")]);
    std::fs::write(format!("{}/page.rs", workspace_path()), "fn page() {}").unwrap();
    let token = computer.token().await;
    let url = format!(
        "http://{}/api/file?path={}/page.rs",
        computer.address,
        workspace_path()
    );
    let bare = reqwest::Client::new()
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(bare.status(), 200);
    let same_site = reqwest::Client::new()
        .get(&url)
        .bearer_auth(&token)
        .header("sec-fetch-site", "same-origin")
        .send()
        .await
        .unwrap();
    assert_eq!(same_site.status(), 200);
    for foreign in ["cross-site", "same-site"] {
        let rejected = reqwest::Client::new()
            .get(&url)
            .bearer_auth(&token)
            .header("sec-fetch-site", foreign)
            .send()
            .await
            .unwrap();
        assert_eq!(rejected.status(), 403, "{foreign}");
    }
    std::fs::remove_file(format!("{}/page.rs", workspace_path())).unwrap();
}

#[tokio::test]
async fn binary_files_come_back_as_bytes_and_big_ones_are_cut() {
    let computer = Computer::start().await;
    let _agents = Agents::open(&computer.relay, vec![session("one")]);
    let token = computer.token().await;
    std::fs::write(
        format!("{}/pic.png", workspace_path()),
        [0x89, 0x50, 0x4e, 0x47, 1, 2, 3],
    )
    .unwrap();
    let reply = get_file(
        &computer,
        &token,
        &format!("path={}/pic.png", workspace_path()),
        &computer.address,
    )
    .await;
    assert_eq!(reply.status(), 200);
    assert_eq!(
        reply.headers()["content-type"].to_str().unwrap(),
        "image/png"
    );
    std::fs::write(
        format!("{}/big.txt", workspace_path()),
        "x".repeat(300 * 1024),
    )
    .unwrap();
    let big = get_file(
        &computer,
        &token,
        &format!("path={}/big.txt", workspace_path()),
        &computer.address,
    )
    .await;
    assert_eq!(big.status(), 200);
    assert_eq!(big.text().await.unwrap().len(), 256 * 1024);
    for file in ["pic.png", "big.txt"] {
        let _ = std::fs::remove_file(format!("{}/{file}", workspace_path()));
    }
}

#[tokio::test]
async fn git_status_diff_and_commit_work_over_remote_websocket() {
    let repo = super::super::git::tests::init_temp_repo().await;
    let repo_str = repo.path().to_string_lossy().into_owned();
    std::fs::write(repo.path().join("README.md"), "hello\nremote edit\n").unwrap();
    std::fs::write(repo.path().join("added.txt"), "new line\n").unwrap();

    let computer = Computer::start().await;
    let mut phone = computer.phone().await;
    let _overview = phone.hear_type("overview").await;

    phone
        .say(json!({ "draft": { "workspace": repo_str, "agent": "claude_code" } }))
        .await;
    let _chat = phone.hear_type("chat").await;

    let created = phone
        .command(json!({"type":"git_branch","name":"topic/test"}))
        .await;
    assert_eq!(created["type"], "done");
    let status = phone.command(json!({ "type": "git_status" })).await;
    assert_eq!(status["type"], "git_status");
    assert_eq!(status["status"]["isRepo"], true);
    assert_eq!(status["status"]["branch"], "main");
    assert_eq!(status["status"]["files"].as_array().unwrap().len(), 2);

    let diff = phone
        .command(json!({ "type": "git_diff", "path": "README.md" }))
        .await;
    assert_eq!(diff["type"], "git_diff");
    assert!(diff["diff"].as_str().unwrap().contains("+remote edit"));

    let bad_diff = phone
        .command(json!({ "type": "git_diff", "path": "../outside.txt" }))
        .await;
    assert_eq!(bad_diff["type"], "refused");
    assert_eq!(bad_diff["code"], "failed");

    let committed = phone
        .command(json!({ "type": "git_commit", "message": "feat: remote commit", "push": false }))
        .await;
    assert_eq!(committed["type"], "git_commit");
    assert_eq!(committed["summary"], "feat: remote commit");
    assert_eq!(committed["pushed"], false);

    let clean = phone.command(json!({ "type": "git_status" })).await;
    assert!(clean["status"]["files"].as_array().unwrap().is_empty());

    let refuse_primary = phone
        .command(json!({ "type": "worktree_remove", "force": true }))
        .await;
    assert_eq!(refuse_primary["type"], "refused");
}

#[tokio::test]
async fn revert_rewinds_the_selected_turn_across_reconnects_and_all_viewers() {
    let repo = super::super::git::tests::init_temp_repo().await;
    let root = repo.path();
    let id = "claude:revert";
    let computer = Computer::start().await;
    let shared = computer.runtime.agents.get_or_create_session(
        id,
        AgentKind::ClaudeCode,
        root.to_string_lossy().into_owned(),
        "Revert".into(),
    );
    shared.lock().transcript.said("imported");
    let long = "again".repeat(70);
    for reply in ["kept", "removed"] {
        let before = checkpoint::capture_before(root, id, &long)
            .await
            .unwrap()
            .unwrap();
        std::fs::write(root.join("README.md"), reply).unwrap();
        checkpoint::capture_after(root, id, before).await.unwrap();
        let mut state = shared.lock();
        state.transcript.said(&long);
        state.transcript.wrote(reply);
    }
    let mut phone = computer.phone().await;
    let mut viewer = computer.phone().await;
    for client in [&mut phone, &mut viewer] {
        client.say(json!({"attach":id})).await;
        assert_eq!(client.hear_type("chat").await["rows"][4]["text"], "removed");
    }
    let revert = json!({"type":"checkpoint_revert", "id":"cp-2", "target":"before"});
    shared.lock().transcript.start_turn("busy".into());
    assert_eq!(phone.command(revert.clone()).await["type"], "refused");
    assert_eq!(
        std::fs::read_to_string(root.join("README.md")).unwrap(),
        "removed"
    );
    shared.lock().finish_turn(None);
    let reply = phone.command(revert).await;
    assert_eq!(reply["type"], "checkpoint_reverted");
    assert_eq!(reply["prompt"], long);
    assert_eq!(
        std::fs::read_to_string(root.join("README.md")).unwrap(),
        "kept"
    );
    let delta = viewer.hear(|m| m["type"] == "chat" && m["from"] == 3).await;
    assert_eq!(delta["rows"], json!([]));
    let restarted = Computer::start().await;
    let replay = restarted.runtime.agents.get_or_create_session(
        id,
        AgentKind::ClaudeCode,
        root.to_string_lossy().into_owned(),
        "Revert".into(),
    );
    {
        let mut state = replay.lock();
        state.transcript.said("imported");
        for reply in ["kept", "removed"] {
            state.transcript.said(&long);
            state.transcript.wrote(reply);
        }
    }
    let mut reconnected = restarted.phone().await;
    reconnected.say(json!({"attach":id})).await;
    let chat = reconnected.hear_type("chat").await;
    assert_eq!(chat["rows"].as_array().unwrap().len(), 3);
    assert_eq!(chat["rows"][2]["text"], "kept");
    let continuation = replay.lock().continuation("fresh");
    assert!(continuation.contains("kept"));
    assert!(!continuation.contains("removed"));
    assert!(continuation.ends_with("fresh"));
    let after = json!({"type":"checkpoint_revert", "id":"cp-1", "target":"after"});
    assert_eq!(
        reconnected.command(after).await["type"],
        "checkpoint_reverted"
    );
    let handoff = reconnected
        .command(json!({"type":"handoff", "target_agent":"codex", "execute":false}))
        .await;
    let context = handoff["prompt"].as_str().unwrap();
    assert!(context.contains("kept"));
    assert!(!context.contains("removed"));
}

#[tokio::test]
async fn file_only_checkpoints_show_diffs_but_cannot_claim_a_cursor_revert() {
    let repo = super::super::git::tests::init_temp_repo().await;
    let repo_str = repo.path().to_string_lossy().into_owned();
    let session_id = "one";

    let before = super::super::checkpoint::capture_before(repo.path(), session_id, "add helper")
        .await
        .unwrap()
        .unwrap();
    std::fs::write(repo.path().join("README.md"), "hello\ncheckpoint edit\n").unwrap();
    std::fs::write(repo.path().join("helper.rs"), "pub fn help() {}\n").unwrap();
    super::super::checkpoint::capture_after(repo.path(), session_id, before)
        .await
        .unwrap();

    let computer = Computer::start().await;
    let mut sess = session(session_id);
    sess.status = pb::AgentHostSessionStatus::Idle as i32;
    sess.workspace = Some(pb::AgentHostWorkspace {
        workspace_paths: vec![repo_str.clone()],
        ..Default::default()
    });
    let _agents = Agents::open(&computer.relay, vec![sess]);
    let mut phone = computer.phone().await;
    let _overview = phone
        .hear(|m| m["type"] == "overview" && m["reachable"] == true)
        .await;

    phone.say(json!({ "attach": session_id })).await;

    let listed = phone.command(json!({ "type": "checkpoint_list" })).await;
    assert_eq!(listed["type"], "checkpoints");
    let items = listed["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], "cp-1");
    assert_eq!(items[0]["prompt"], "add helper");
    assert_eq!(items[0]["filesChanged"], 2);

    let diff = phone
        .command(json!({ "type": "checkpoint_diff", "id": "cp-1" }))
        .await;
    assert_eq!(diff["type"], "checkpoint_diff");
    assert!(diff["diff"].as_str().unwrap().contains("+checkpoint edit"));
    assert!(diff["diff"].as_str().unwrap().contains("+pub fn help() {}"));

    let reverted = phone
        .command(json!({ "type": "checkpoint_revert", "id": "cp-1", "target": "before" }))
        .await;
    assert_eq!(reverted["type"], "refused");
    assert_eq!(reverted["code"], "checkpoint_unsupported");
    assert_eq!(
        std::fs::read_to_string(repo.path().join("README.md")).unwrap(),
        "hello\ncheckpoint edit\n"
    );
    let restored = phone
        .command(json!({ "type": "checkpoint_revert", "id": "cp-1", "target": "after" }))
        .await;
    assert_eq!(restored["type"], "refused");
    assert!(repo.path().join("helper.rs").exists());
}

#[tokio::test]
async fn handoff_prepares_structured_context_for_target_agent_in_same_workspace() {
    let repo = super::super::git::tests::init_temp_repo().await;
    let repo_str = repo.path().to_string_lossy().into_owned();
    std::fs::write(repo.path().join("README.md"), "hello\nwork in progress\n").unwrap();

    let computer = Computer::start().await;
    let mut phone = computer.phone().await;
    let _overview = phone.hear_type("overview").await;

    phone
        .say(json!({ "draft": { "workspace": repo_str, "agent": "claude_code" } }))
        .await;
    let _chat = phone.hear_type("chat").await;

    let prepared = phone
        .command(json!({
            "type": "handoff",
            "target_agent": "codex",
            "note": "Finish unit tests",
            "execute": false
        }))
        .await;
    assert_eq!(prepared["type"], "handoff_prepared");
    assert_eq!(prepared["agent"], "codex");
    assert_eq!(prepared["workspace"], repo_str);
    let prompt = prepared["prompt"].as_str().unwrap();
    assert!(prompt.contains("[Handoff from Claude Code]"));
    assert!(prompt.contains("+work in progress"));
    assert!(prompt.contains("Finish unit tests"));

    let unknown = phone
        .command(json!({
            "type": "handoff",
            "target_agent": "nonexistent",
            "execute": false
        }))
        .await;
    assert_eq!(unknown["type"], "refused");
}

#[test]
fn desktop_agent_requires_an_explicit_matching_loopback_origin() {
    use super::super::desktop::desktop_origin;
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, "127.0.0.1:3001".parse().unwrap());
    assert!(!desktop_origin(&headers));
    headers.insert(header::ORIGIN, "http://127.0.0.1:3002".parse().unwrap());
    assert!(!desktop_origin(&headers));
    headers.insert(header::ORIGIN, "http://127.0.0.1:3001".parse().unwrap());
    assert!(desktop_origin(&headers));
    headers.append(header::ORIGIN, "http://elsewhere.example".parse().unwrap());
    assert!(!desktop_origin(&headers));
    headers.insert(header::HOST, "[::1]:3001".parse().unwrap());
    headers.insert(header::ORIGIN, "http://[::1]:3001".parse().unwrap());
    assert!(desktop_origin(&headers));
    headers.append(header::HOST, "elsewhere.example".parse().unwrap());
    assert!(!desktop_origin(&headers));
    headers.insert(header::HOST, "evil.example".parse().unwrap());
    headers.insert(header::ORIGIN, "http://evil.example".parse().unwrap());
    assert!(!desktop_origin(&headers));
}

#[tokio::test]
async fn paired_browser_lists_only_immediate_folders_without_registering_a_project() {
    let computer = Computer::start().await;
    let mut phone = computer.phone().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("中文 项目").join("nested")).unwrap();
    std::fs::create_dir(root.join(".hidden")).unwrap();
    std::fs::write(root.join("file"), "private").unwrap();
    let browse = |path: &std::path::Path| json!({"type":"list_directories","path":path});
    let listing = phone.command(browse(root)).await;
    assert_eq!(listing["type"], "directories");
    assert_eq!(listing["path"], json!(root));
    assert_eq!(listing["names"], json!([".hidden", "中文 项目"]));
    assert_eq!(listing["separator"], std::path::MAIN_SEPARATOR_STR);
    assert!(listing["next"].is_null());
    assert!(computer.runtime.projects.borrow().is_empty());
    for path in [root.join("missing"), root.join("file"), "relative".into()] {
        assert_eq!(
            phone.command(browse(&path)).await["code"],
            "invalid_project"
        );
    }
    let home = phone.command(json!({"type":"list_directories"})).await;
    assert_eq!(home["path"], json!(dirs::home_dir().unwrap()));
    assert_eq!(
        phone.command(browse(&root.join("中文 项目"))).await["names"],
        json!(["nested"])
    );
}

#[tokio::test]
async fn large_folders_can_be_browsed_to_the_end_without_duplicate_entries() {
    let computer = Computer::start().await;
    let mut phone = computer.phone().await;
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<_> = (0..525).map(|i| format!("project-{i:03}")).collect();
    for name in names.iter().rev() {
        std::fs::create_dir(dir.path().join(name)).unwrap();
    }
    let mut request = json!({"type":"list_directories","path":dir.path()});
    let mut all = Vec::new();
    loop {
        let page = phone.command(request.clone()).await;
        all.extend(page["names"].as_array().unwrap().iter().cloned());
        assert!(all.len() <= names.len());
        if page["next"].is_null() {
            break;
        }
        assert!(all.len() < names.len());
        request["after"] = page["next"].clone();
    }
    assert_eq!(json!(all), json!(names));
}

#[tokio::test]
async fn paired_clients_share_empty_projects_before_the_first_turn_and_after_reconnect() {
    let computer = Computer::start().await;
    let mut first = computer.phone().await;
    let mut second = computer.phone().await;
    second.hear_type("overview").await;
    let project = tempfile::tempdir().unwrap();
    let path = project.path().to_str().unwrap();
    let add = json!({"type":"add_project","path":path});
    for invalid in ["relative", &format!("{path}/missing")] {
        let reply = first
            .command(json!({"type":"add_project","path":invalid}))
            .await;
        assert_eq!(reply["type"], "refused");
    }
    let new = first.command(add.clone()).await;
    assert_eq!(new["type"], "done");
    assert_eq!(new["workspace"], path);
    let listed = |msg: &Value| {
        msg["workspaces"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["id"] == path))
    };
    let changed = second.hear(listed).await;
    assert!(changed["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["id"] == path && item["chats"] == json!([])));
    assert_eq!(second.command(add).await["type"], "done");
    drop(second);
    let mut again = computer.phone().await;
    let overview = again.hear(listed).await;
    assert_eq!(
        overview["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["id"] == path)
            .count(),
        1
    );
}

#[tokio::test]
async fn agent_drafts_offer_active_models_and_reject_stale_selections() {
    use crate::local_app::agents::AgentId;
    let computer = Computer::start().await;
    let mut phone = computer.phone().await;
    for agent in [AgentId::ClaudeCode, AgentId::Codex] {
        let mut config = computer.store.agent_config(agent).await.unwrap();
        let provider = &mut config.providers[0];
        provider.is_official = false;
        provider.model_id = "my-model".into();
        provider.api_key = "private-key".into();
        if agent == AgentId::ClaudeCode {
            provider.claude_slots.opus.model_id = "custom-opus".into();
            provider.claude_slots.opus.display_name = "My Opus".into();
        }
        computer
            .store
            .set_agent_config(agent, &config)
            .await
            .unwrap();
        phone
            .say(json!({"draft":{"workspace": workspace_path(),"agent":agent.as_str()}}))
            .await;
        let draft = phone.hear_type("chat").await;
        assert_eq!(draft["agent"], agent.as_str());
        assert_eq!(
            draft["modelId"], "my-model",
            "the configured default must be visible before sending"
        );
        assert_eq!(draft["model"], "my-model");
        assert!(!draft.to_string().contains("private-key"));
        let menu = phone.command(json!({"type":"menu","kind":"model"})).await;
        assert!(!menu.to_string().contains("private-key"));
        assert_eq!(menu["items"][0]["id"], "my-model");
        let id = if agent == AgentId::ClaudeCode {
            assert_eq!(menu["items"][1]["label"], "My Opus");
            "custom-opus"
        } else {
            assert_eq!(draft["tuning"]["effort"]["items"][0]["id"], "low");
            "my-model"
        };
        let pick = json!({"type":"pick","kind":"model","id":id});
        assert_eq!(phone.command(pick.clone()).await["type"], "done");
        // A repeated selection does not change the snapshot, so there is no second frame.
        if draft["modelId"] != id {
            assert_eq!(phone.hear_type("chat").await["modelId"], id);
        } else {
            assert_eq!(menu["items"][0]["label"], draft["model"]);
        }
        config.providers[0].model_id = "replacement".into();
        config.providers[0].claude_slots = Default::default();
        computer
            .store
            .set_agent_config(agent, &config)
            .await
            .unwrap();
        assert_eq!(phone.command(pick).await["type"], "refused");
    }
}

#[tokio::test]
async fn grok_draft_cannot_select_a_removed_model_or_send_it_after_removal() {
    let computer = Computer::start().await;
    let _agents = Agents::open(&computer.relay, Vec::new());
    let mut phone = computer.phone().await;
    let id = computer.add_model().await;
    phone.hear(|it| it["reachable"] == true).await;
    phone
        .say(json!({"draft":{"workspace":workspace_path(),"agent":"cursor"}}))
        .await;
    assert_eq!(phone.hear_type("chat").await["modelId"], id);
    let pick = json!({"type":"pick","kind":"model","id":id});
    assert_eq!(phone.command(pick.clone()).await["type"], "done");
    computer.store.delete_model(&id).await.unwrap();
    assert_eq!(phone.command(pick).await["code"], "no_model");
    assert_eq!(
        phone.command(json!({"type":"send","text":"hello"})).await["code"],
        "no_model"
    );
}

impl Computer {
    async fn add_model(&self) -> String {
        self.store.create_model(&serde_json::from_value(json!({
            "display_name":"Local Model","type":"openai","base_url":"https://example.com/v1",
            "api_key":"test","openai_endpoint":crate::model::OPENAI_CHAT_ENDPOINT,
            "tooltip_data":"Mine","model_id":"maker-1"
        })).unwrap()).await.unwrap().model_hash
    }
}

#[tokio::test]
async fn resumed_agent_keeps_a_mode_and_an_invalid_effort_is_refused() {
    let computer = Computer::start().await;
    let mut phone = computer.phone().await;
    phone.say(json!({"attach":"claude:restored"})).await;
    let chat = phone.hear_type("chat").await;
    assert_eq!(chat["mode"], "default");
    phone
        .say(json!({"draft":{"workspace":workspace_path(),"agent":"codex"}}))
        .await;
    assert_eq!(
        phone
            .command(json!({"type":"pick","kind":"effort","id":"unknown"}))
            .await["type"],
        "refused"
    );
}

#[tokio::test]
async fn forwarded_visits_wait_for_the_matching_desktop_approval_before_session_creation() {
    let computer = Computer::start().await;
    let runtime = Workspace::new(
        Sessions::new(
            computer.relay.clone(),
            computer.modes.clone(),
            SshChats::new(computer.store.clone(), None),
            computer.retries.clone(),
        ),
        AgentHub::disabled(),
        Models::new(computer.store.clone(), None),
    );
    let phones = Phones::new(computer.access.clone(), runtime);
    let relay_secret = phones.tunnel_secret().to_string();
    let app = router(phones);
    let post = |payload: Value, secret: String| {
        use tower::ServiceExt;
        app.clone().oneshot(
            axum::http::Request::post("/api/pair")
                .header("host", "remote.example")
                .header("origin", "https://remote.example")
                .header("content-type", "application/json")
                .header(TUNNEL_AUTH_HEADER, secret)
                .body(axum::body::Body::from(payload.to_string()))
                .unwrap(),
        )
    };
    let request = json!({"code":"", "name":"phone", "device":"dev"});
    assert_eq!(
        post(request.clone(), "wrong".into())
            .await
            .unwrap()
            .status(),
        401
    );
    let reply = post(request.clone(), relay_secret.clone()).await.unwrap();
    assert_eq!(reply.status(), 202);
    assert_eq!(reply.headers()["cache-control"], "no-store");
    let ticket: Value =
        serde_json::from_slice(&axum::body::to_bytes(reply.into_body(), 4096).await.unwrap())
            .unwrap();
    let summary = computer.access.summary().await;
    assert!(summary.devices.is_empty());
    assert_eq!(ticket["code"], summary.approvals[0].code);
    let poll = json!({"claim":ticket["claim"]});
    assert_eq!(
        post(poll.clone(), relay_secret.clone())
            .await
            .unwrap()
            .status(),
        202
    );
    assert!(computer.access.decide(&summary.approvals[0].id, true).await);
    let result = post(poll.clone(), relay_secret.clone()).await.unwrap();
    assert_eq!(result.status(), 200);
    assert_eq!(
        post(poll, relay_secret.clone()).await.unwrap().status(),
        410
    );
    let id = &computer.access.summary().await.devices[0].id;
    assert!(computer.access.remove(id).await.unwrap());
    assert_eq!(post(request, relay_secret).await.unwrap().status(), 202);
    assert!(computer.access.summary().await.devices.is_empty());
}

#[tokio::test]
async fn file_preview_rejects_credentials_in_a_url_even_when_valid() {
    let computer = Computer::start().await;
    let token = computer.token().await;
    let url = format!(
        "http://{}/api/file?token={token}&path=anything",
        computer.address
    );
    assert_eq!(reqwest::get(url).await.unwrap().status(), 401);
}

#[tokio::test]
async fn waiting_turn_queues_editable_messages_and_delivers_each_once_after_success() {
    let computer = Computer::start().await;
    let other = computer.add_model().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    agents.event("one", started());
    agents.event("one", asks());
    phone.hear(|it| it["asked"][0]["id"] == "ask").await;
    for text in ["A", "B", "remove"] {
        let reply = tokio::time::timeout(
            Duration::from_secs(2),
            phone.command(json!({"type":"send","text":text})),
        )
        .await
        .expect("Busy Cursor must not receive SendMessage");
        assert_eq!(reply["queued"], true);
    }
    let chat = phone.hear(|it| it["queued"][2]["text"] == "remove").await;
    let items = &chat["queued"];
    for cmd in [
        json!({"type":"queue_remove","id":items[2]["id"]}),
        json!({"type":"queue_move","id":items[1]["id"],"beforeId":items[0]["id"]}),
        json!({"type":"queue_edit","id":items[1]["id"],"text":"edited B"}),
        json!({"type":"pick","kind":"model","id":other}),
    ] {
        assert_eq!(phone.command(cmd).await["type"], "done");
    }
    assert!(agents.calls.try_recv().is_err());
    for (turn, expected, next) in [("turn", "edited B", "two"), ("two", "A", "three")] {
        let settled = Event::TurnSettled(pb::AgentHostTurnSettled {
            turn_id: turn.into(),
            outcome: pb::AgentHostTurnOutcome::Completed as i32,
            detail: None,
        });
        agents.event("one", settled.clone());
        agents.event("one", settled);
        let (id, msg) = agents
            .called::<pb::SendAgentHostMessageRequest>("SendMessage")
            .await;
        assert_eq!(msg.text, expected);
        assert_eq!(msg.model_id.as_deref(), Some("model-a"));
        agents.answer(
            &id,
            pb::SendAgentHostMessageResponse {
                turn_id: next.into(),
            },
        );
        agents.event(
            "one",
            Event::TurnStarted(pb::AgentHostTurnStarted {
                turn_id: next.into(),
            }),
        );
    }
    phone.hear(|it| it["queued"] == json!([])).await;
    assert!(agents.calls.try_recv().is_err());
}

#[tokio::test]
async fn interrupted_queue_survives_switching_chat_and_waits_for_explicit_resume() {
    let computer = Computer::start().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one"), session("two")]);
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    agents.event("one", started());
    phone.hear(|it| it["running"] == true).await;
    assert_eq!(
        tokio::time::timeout(
            Duration::from_secs(2),
            phone.command(json!({"type":"send","text":"later"}))
        )
        .await
        .unwrap()["queued"],
        true
    );
    agents.event(
        "one",
        Event::TurnSettled(pb::AgentHostTurnSettled {
            turn_id: "turn".into(),
            outcome: pb::AgentHostTurnOutcome::Interrupted as i32,
            detail: None,
        }),
    );
    phone.hear(|it| it["queuePaused"] == true).await;
    phone.say(json!({"attach":"two"})).await;
    agents.attached("two").await;
    assert_eq!(
        phone.hear(|it| it["session"] == "two").await["queued"],
        json!([])
    );
    drop(phone);
    let mut phone = computer.phone().await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    phone
        .hear(|it| it["queuePaused"] == true && it["queued"][0]["text"] == "later")
        .await;
    assert!(agents.calls.try_recv().is_err());
    phone.say(json!({"command":{"type":"queue_resume"}})).await;
    let (id, msg) = agents
        .called::<pb::SendAgentHostMessageRequest>("SendMessage")
        .await;
    assert_eq!(msg.text, "later");
    agents.answer(
        &id,
        pb::SendAgentHostMessageResponse {
            turn_id: "resumed".into(),
        },
    );
    phone.hear_type("done").await;
}

#[tokio::test]
async fn cursor_native_queue_drains_before_local_messages_even_after_switching_tabs() {
    let computer = Computer::start().await;
    let mut native = session("one");
    native.running_turn_id = Some("first".into());
    native.queued_turn_ids = vec!["second".into()];
    let mut agents = Agents::open(&computer.relay, vec![native, session("two")]);
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    let response = tokio::time::timeout(
        Duration::from_secs(2),
        phone.command(json!({"type":"send","text":"third"})),
    )
    .await
    .expect("overview already reports active turn");
    assert_eq!(response["queued"], true);
    phone.say(json!({"attach":"two"})).await;
    agents.attached("two").await;
    let settled = |turn: &str| {
        Event::TurnSettled(pb::AgentHostTurnSettled {
            turn_id: turn.into(),
            outcome: pb::AgentHostTurnOutcome::Completed as i32,
            detail: None,
        })
    };
    agents.event("one", settled("first"));
    assert!(
        tokio::time::timeout(Duration::from_millis(150), agents.calls.recv())
            .await
            .is_err()
    );
    agents.event(
        "one",
        Event::TurnStarted(pb::AgentHostTurnStarted {
            turn_id: "second".into(),
        }),
    );
    agents.event("one", settled("second"));
    let (id, request) = agents
        .called::<pb::SendAgentHostMessageRequest>("SendMessage")
        .await;
    assert_eq!(request.text, "third");
    agents.answer(
        &id,
        pb::SendAgentHostMessageResponse {
            turn_id: "third".into(),
        },
    );
}

#[tokio::test]
async fn revoking_the_queuing_device_never_releases_work_to_another_phone() {
    let computer = Computer::start().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    agents.event("one", started());
    phone.hear(|it| it["running"] == true).await;
    assert_eq!(
        phone.command(json!({"type":"send","text":"secret"})).await["queued"],
        true
    );
    let device = computer.access.summary().await.devices[0].id.clone();
    assert!(computer.access.remove(&device).await.unwrap());
    phone.hear_type("unpaired").await;
    let mut phone = computer.phone().await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    agents.event(
        "one",
        Event::TurnSettled(pb::AgentHostTurnSettled {
            turn_id: "turn".into(),
            outcome: pb::AgentHostTurnOutcome::Completed as i32,
            detail: None,
        }),
    );
    phone
        .hear(|it| it["queuePaused"] == true && it["queued"][0]["text"] == "secret")
        .await;
    assert!(
        tokio::time::timeout(Duration::from_millis(150), agents.calls.recv())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn failed_cli_turns_pause_only_their_own_queue_without_replacing_current_text() {
    let computer = Computer::start().await;
    let phones = &computer.runtime;
    for agent in [
        AgentKind::ClaudeCode,
        AgentKind::Codex,
        AgentKind::Antigravity,
    ] {
        let id = agent.format_session_id("active");
        let shared = phones
            .agents
            .get_or_create_session(&id, agent, String::new(), String::new());
        {
            let mut live = shared.lock();
            live.transcript.said("first");
            live.transcript.start_turn("turn".into());
        }
        let queued = QueuedMessage::new(
            "later".into(),
            Settings::Agent {
                images: Vec::new(),
                model: Some("model".into()),
                mode: Some("plan".into()),
                effort: Some("high".into()),
            },
            Grant::local(computer.stop.child_token()),
        );
        let queue = phones.queues.get(&id).ok().unwrap();
        assert!(matches!(
            queue::submit(&queue, phones, &id, queued, None, Some(&shared)).await,
            Ok(true)
        ));
        {
            let mut live = shared.lock();
            assert_eq!(live.transcript.running(), Some("turn"));
            assert_eq!(live.transcript.rows().len(), 1);
            assert_eq!(live.transcript.rows()[0].text(), "first");
            live.finish_turn(Some("fixture exited".into()));
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let mut status = json!({});
                phones
                    .queues
                    .project(Some(&id), &mut status, &phones.overview.borrow());
                assert_eq!(status["queued"][0]["text"], "later");
                if status["queuePaused"] == true {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn queue_rejects_stale_move_destinations_and_oversized_edits_atomically() {
    let computer = Computer::start().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    agents.event("one", started());
    phone.hear(|it| it["running"] == true).await;
    for text in ["A", "B"] {
        assert_eq!(
            phone.command(json!({"type":"send","text":text})).await["queued"],
            true
        );
    }
    let first = phone.hear(|it| it["queued"][1]["text"] == "B").await["queued"][0]["id"].clone();
    assert_eq!(
        phone
            .command(json!({"type":"queue_move","id":first,"beforeId":"missing"}))
            .await["code"],
        "gone"
    );
    assert_eq!(
        phone
            .command(json!({"type":"queue_edit","id":first,"text":" ".repeat(10)}))
            .await["code"],
        "gone"
    );
    assert_eq!(
        phone
            .command(json!({"type":"queue_move","id":first,"beforeId":null}))
            .await["type"],
        "done"
    );
    let status = phone.hear(|it| it["queued"][0]["text"] == "B").await;
    assert_eq!(status["queued"][1]["text"], "A");
    assert_eq!(
        phone
            .command(json!({"type":"send","text":"a".repeat(150_000)}))
            .await["queued"],
        true
    );
    assert_eq!(
        phone
            .command(json!({"type":"queue_edit","id":first,"text":"b".repeat(115_000)}))
            .await["code"],
        "queue_full"
    );
    assert!(agents.calls.try_recv().is_err());
}

#[tokio::test]
async fn project_files_require_a_known_draft_and_never_read_from_another_project() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};

    let computer = Computer::start().await;
    let mut phone = computer.phone().await;
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let item = "目录/有 空格 #1.txt";
    for (project, contents) in [(&first, "first"), (&second, "second")] {
        std::fs::create_dir(project.path().join("目录")).unwrap();
        std::fs::write(project.path().join(item), contents).unwrap();
    }
    let query = json!({"type":"project_files","query":"@./目录/有 #1"});
    let preview = json!({"type":"project_preview","path":item});
    phone.say(json!({"draft":first.path()})).await;
    for command in [query.clone(), preview.clone()] {
        let reply = phone.command(command).await;
        assert_eq!(reply["code"], "invalid_project");
    }
    for project in [&first, &second] {
        let reply = phone
            .command(json!({"type":"add_project","path":project.path()}))
            .await;
        assert_eq!(reply["type"], "done");
    }
    let files = phone.command(query).await;
    assert_eq!(files["type"], "project_files");
    assert_eq!(files["truncated"], false);
    assert_eq!(files["entries"], json!([{"path":item,"kind":"file"}]));
    let read = phone.command(preview.clone()).await;
    assert_eq!(read["type"], "project_preview");
    assert_eq!(read["path"], item);
    assert_eq!(read["bodyBase64"], STANDARD.encode("first"));
    assert_eq!(read["contentType"], "text/plain; charset=utf-8");
    assert_eq!(read["truncated"], false);
    let forbidden = phone
        .command(json!({"type":"project_preview","path":second.path().join(item)}))
        .await;
    assert_eq!(forbidden["code"], "invalid_project");
    phone.say(json!({"draft":second.path()})).await;
    assert_eq!(
        phone.command(preview).await["bodyBase64"],
        STANDARD.encode("second")
    );
}

#[tokio::test]
async fn project_files_follow_the_attached_cursor_chat_and_deny_ssh() {
    let computer = Computer::start().await;
    let prompt = CanonicalMessage::text("q", Role::User, Origin::User, "SSH");
    computer.runs_over_ssh("first", &[prompt]).await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;
    let file = "attached-cursor-project.txt";
    std::fs::write(std::path::Path::new(workspace_path()).join(file), "visible").unwrap();
    let query = json!({"type":"project_files","query":file});
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    let files = phone.command(query.clone()).await;
    assert_eq!(files["session"], "one");
    assert_eq!(files["entries"], json!([{"path":file,"kind":"file"}]));
    phone.say(json!({"attach":"far"})).await;
    assert_eq!(phone.command(query).await["code"], "read_only");
}

#[tokio::test]
async fn queued_cursor_turns_have_separate_diffs_even_before_turn_started_arrives() {
    let repo = super::super::git::tests::init_temp_repo().await;
    let computer = Computer::start().await;
    let mut row = session("one");
    row.status = pb::AgentHostSessionStatus::Idle as i32;
    row.workspace = Some(pb::AgentHostWorkspace {
        workspace_paths: vec![repo.path().to_string_lossy().into_owned()],
        ..Default::default()
    });
    let mut agents = Agents::open(&computer.relay, vec![row]);
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    phone
        .say(json!({"command":{"type":"send","text":"first"}}))
        .await;
    let (id, _) = agents
        .called::<pb::SendAgentHostMessageRequest>("SendMessage")
        .await;
    agents.answer(
        &id,
        pb::SendAgentHostMessageResponse {
            turn_id: "T1".into(),
        },
    );
    phone.hear_type("done").await;
    assert_eq!(
        phone.command(json!({"type":"send","text":"second"})).await["queued"],
        true
    );
    let settled = |id: &str| {
        Event::TurnSettled(pb::AgentHostTurnSettled {
            turn_id: id.into(),
            outcome: pb::AgentHostTurnOutcome::Completed as i32,
            detail: None,
        })
    };
    std::fs::write(repo.path().join("first.txt"), "first change\n").unwrap();
    agents.event("one", settled("T1"));
    let (id, msg) = agents
        .called::<pb::SendAgentHostMessageRequest>("SendMessage")
        .await;
    assert_eq!(msg.text, "second");
    agents.answer(
        &id,
        pb::SendAgentHostMessageResponse {
            turn_id: "T2".into(),
        },
    );
    std::fs::write(repo.path().join("second.txt"), "second change\n").unwrap();
    agents.event("one", settled("T2"));
    phone.hear(|it| it["checkpointRev"] == 4).await;
    for (id, expected, absent) in [
        ("cp-1", "first change", "second change"),
        ("cp-2", "second change", "first change"),
    ] {
        let reply = phone
            .command(json!({"type":"checkpoint_diff","id":id}))
            .await;
        let diff = reply["diff"].as_str().unwrap();
        assert!(diff.contains(expected) && !diff.contains(absent), "{diff}");
    }
}

#[tokio::test]
async fn queue_resume_before_stop_settles_releases_exactly_one_message_afterwards() {
    let computer = Computer::start().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    agents.event("one", started());
    phone.hear(|it| it["running"] == true).await;
    assert_eq!(
        phone
            .command(json!({"type":"send","text":"after stop"}))
            .await["queued"],
        true
    );
    phone.say(json!({"command":{"type":"stop"}})).await;
    let (id, _) = agents
        .called::<pb::InterruptAgentHostTurnRequest>("InterruptTurn")
        .await;
    agents.answer(
        &id,
        pb::InterruptAgentHostTurnResponse { interrupted: true },
    );
    phone.hear_type("done").await;
    assert_eq!(
        phone.command(json!({"type":"queue_resume"})).await["type"],
        "done"
    );
    assert!(agents.calls.try_recv().is_err());
    agents.event(
        "one",
        Event::TurnSettled(pb::AgentHostTurnSettled {
            turn_id: "turn".into(),
            outcome: pb::AgentHostTurnOutcome::Interrupted as i32,
            detail: None,
        }),
    );
    let (id, msg) = tokio::time::timeout(
        Duration::from_secs(2),
        agents.called::<pb::SendAgentHostMessageRequest>("SendMessage"),
    )
    .await
    .expect("resume was lost before stop settled");
    assert_eq!(msg.text, "after stop");
    agents.answer(
        &id,
        pb::SendAgentHostMessageResponse {
            turn_id: "next".into(),
        },
    );
    phone.hear(|it| it["queued"] == json!([])).await;
    assert!(agents.calls.try_recv().is_err());
}

fn image_chunk(id: &str, offset: usize, data: &[u8], last: bool) -> Value {
    use base64::Engine;
    json!({"type":"image_chunk","id":id,"offset":offset,"data":base64::engine::general_purpose::STANDARD.encode(data),"mimeType":"image/png","final":last})
}

fn test_png(width: u32) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(width, 1)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

#[tokio::test]
async fn image_previews_are_requested_only_from_the_attached_thread() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let computer = Computer::start().await;
    let png = test_png(1200);
    let shared = computer.runtime.agents.get_or_create_session(
        "claude:preview",
        AgentKind::ClaudeCode,
        workspace_path().into(),
        "fixture".into(),
    );
    shared
        .lock()
        .transcript
        .restore(vec![pb::AgentConversationTurn {
            user_message: Some(pb::UserMessage {
                text: "look".into(),
                selected_context: Some(pb::SelectedContext {
                    selected_images: vec![pb::SelectedImage {
                        data_or_blob_id: Some(pb::selected_image::DataOrBlobId::Data(png.clone())),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }]);
    let mut phone = computer.phone().await;
    phone.say(json!({"attach":"claude:preview"})).await;
    let chat = phone.hear_type("chat").await;
    assert!(!chat.to_string().contains(&STANDARD.encode(png)));
    let id = chat["rows"][0]["imageIds"][0].as_str().unwrap();
    let request = json!({"type":"image_preview", "id":id});
    let reply = phone.command(request.clone()).await;
    let bytes = STANDARD
        .decode(reply["bodyBase64"].as_str().unwrap())
        .unwrap();
    let preview = image::load_from_memory(&bytes).unwrap();
    assert!(preview.width() <= 800);
    assert_eq!(preview.height(), 1);
    phone.say(json!({"draft":workspace_path()})).await;
    phone.hear_type("chat").await;
    assert_eq!(phone.command(request).await["code"], "image_invalid");
}

#[tokio::test]
async fn image_upload_enforces_offsets_dimensions_and_chat_boundaries() {
    let computer = Computer::start().await;
    let mut phone = computer.phone().await;
    let id = uuid::Uuid::new_v4().to_string();
    let png = test_png(2);
    phone
        .say(json!({"draft":{"agent":"claude","workspace":workspace_path()}}))
        .await;
    phone.hear_type("chat").await;
    assert_eq!(
        phone.command(image_chunk(&id, 0, &png[..8], false)).await["type"],
        "done"
    );
    assert_eq!(
        phone.command(image_chunk(&id, 7, &png[8..], true)).await["code"],
        "image_invalid"
    );
    assert_eq!(
        phone.command(image_chunk(&id, 8, &png[8..], true)).await["type"],
        "done"
    );
    assert_eq!(
        phone.command(json!({"type":"image_cancel","id":id})).await["type"],
        "done"
    );
    assert_eq!(
        phone.command(image_chunk(&id, 0, b"not a png", true)).await["code"],
        "image_invalid"
    );
    assert_eq!(
        phone
            .command(image_chunk(&id, 0, &test_png(2001), true))
            .await["code"],
        "image_too_large"
    );
    assert_eq!(
        phone.command(image_chunk(&id, 0, &png, true)).await["type"],
        "done"
    );
    phone
        .say(json!({"draft":{"agent":"codex","workspace":workspace_path()}}))
        .await;
    phone.hear_type("chat").await;
    assert_eq!(
        phone
            .command(json!({"type":"send","text":"","images":[id]}))
            .await["code"],
        "image_invalid"
    );
    phone.say(json!({"draft":workspace_path()})).await;
    phone.hear_type("chat").await;
    assert_eq!(
        phone.command(image_chunk(&id, 0, &png, true)).await["type"],
        "done"
    );
}

#[tokio::test]
async fn image_only_queue_reports_count_without_publishing_image_data() {
    let computer = Computer::start().await;
    let shared = computer.runtime.agents.get_or_create_session(
        "claude:images",
        AgentKind::ClaudeCode,
        workspace_path().into(),
        "fixture".into(),
    );
    shared.lock().transcript.start_turn("first".into());
    let mut phone = computer.phone().await;
    phone.say(json!({"attach":"claude:images"})).await;
    phone.hear(|it| it["running"] == true).await;
    let id = uuid::Uuid::new_v4().to_string();
    assert_eq!(
        phone.command(image_chunk(&id, 0, &test_png(1), true)).await["type"],
        "done"
    );
    let send = json!({"type":"send","text":"","images":[id]});
    assert_eq!(phone.command(send.clone()).await["queued"], true);
    let status = phone.hear(|it| it["queued"][0]["images"] == 1).await;
    assert!(!status.to_string().contains("iVBOR"));
    assert_eq!(phone.command(send).await["code"], "image_invalid");
    shared.lock().cancel_turn();
}

#[tokio::test]
async fn project_files_allow_known_cli_drafts_but_never_default_to_the_server_working_directory() {
    let computer = Computer::start().await;
    let mut phone = computer.phone().await;
    let search = json!({"type":"project_files","query":"entry.rs"});
    for agent in [
        AgentKind::ClaudeCode,
        AgentKind::Codex,
        AgentKind::Antigravity,
    ] {
        let project = tempfile::tempdir().unwrap();
        let path = project.path().to_str().unwrap();
        std::fs::write(project.path().join("entry.rs"), "fn main() {}").unwrap();
        let draft =
            |workspace: &str| json!({"draft":{"workspace":workspace,"agent":agent.as_str()}});
        let cwd = std::env::current_dir().unwrap();
        phone.say(draft(cwd.to_str().unwrap())).await;
        assert_eq!(
            phone.command(search.clone()).await["code"],
            "invalid_project"
        );
        computer.runtime.agents.get_or_create_session(
            &agent.format_session_id("project-files"),
            agent,
            path.to_owned(),
            "Project".into(),
        );
        phone.say(draft(path)).await;
        let files = phone.command(search.clone()).await;
        assert_eq!(files["entries"], json!([{"path":"entry.rs","kind":"file"}]));
        let preview = json!({"type":"project_preview","path":"entry.rs"});
        assert_eq!(
            phone.command(preview.clone()).await["type"],
            "project_preview"
        );
        std::fs::write(project.path().join(".gitignore"), "entry.rs\n").unwrap();
        assert_eq!(phone.command(preview).await["code"], "invalid_project");
        assert_eq!(phone.command(search.clone()).await["entries"], json!([]));
    }
}

#[tokio::test]
async fn a_live_codex_session_limits_effort_to_the_selected_models_native_menu() {
    let computer = Computer::start().await;
    let id = "codex:efforts";
    let shared = computer.runtime.agents.get_or_create_session(
        id,
        AgentKind::Codex,
        workspace_path().into(),
        "fixture".into(),
    );
    let mut selected = Model::named("limited".into(), "Limited".into(), "limited".into());
    selected.native_effort = true;
    selected.effort.choices = vec![
        ("none".into(), "None".into()),
        ("high".into(), "High".into()),
    ];
    selected.effort.usual = Some("high".into());
    shared.lock().selected_model = Some(selected);
    let mut phone = computer.phone().await;
    phone.say(json!({"attach":id})).await;
    let chat = phone.hear_type("chat").await;
    let rule = json!([{"id":"none","label":"None"},{"id":"high","label":"High"}]);
    assert_eq!(chat["tuning"]["effort"]["items"], rule);
    assert_eq!(chat["tuning"]["effort"]["now"], "high");
    assert_eq!(
        phone.command(json!({"type":"menu","kind":"effort"})).await["items"],
        rule
    );
    let pick = |id: &str| json!({"type":"pick","kind":"effort","id":id});
    assert_eq!(phone.command(pick("medium")).await["type"], "refused");
    assert_eq!(phone.command(pick("none")).await["type"], "done");
    assert_eq!(
        phone.hear_type("chat").await["tuning"]["effort"]["now"],
        "none"
    );
    let mut plain = Model::named("plain".into(), "Plain".into(), "plain".into());
    plain.native_effort = true;
    {
        let mut live = shared.lock();
        live.available_models = vec![
            json!({"id":"limited","label":"Limited"}),
            json!({"id":"plain","label":"Plain"}),
        ];
        live.selected_model = Some(plain);
        live.bump();
    }
    assert!(phone.hear_type("chat").await["tuning"].is_null());
    assert_eq!(phone.command(pick("high")).await["type"], "refused");
}

#[tokio::test]
async fn agy_drafts_use_only_enabled_native_ids_and_their_own_thinking_levels() {
    let computer = Computer::start().await;
    let cursor_model_id = computer.add_model().await;
    let catalog = serde_json::from_value(json!({
        "binary_path":"/private/bin/agy",
        "models":[
            {"id":"gemini/native","name":"Pro","efforts":["fast","deep"]},
            {"id":"hidden","name":"Disabled"},
            {"id":"simple","name":"Simple"}
        ],
        "aliases":{"gemini/native":"My Gemini"},
        "disabled":["hidden"]
    }))
    .unwrap();
    computer
        .store
        .save_acp_catalog(Some(&catalog))
        .await
        .unwrap();
    let mut phone = computer.phone().await;
    phone
        .say(json!({"draft":{"workspace":workspace_path(),"agent":"antigravity"}}))
        .await;
    let chat = phone.hear_type("chat").await;
    assert!(chat["modelId"].is_null(), "preserve the native default");
    let menu = phone.command(json!({"type":"menu","kind":"model"})).await;
    assert_eq!(
        menu["items"],
        json!([
            {"id":"gemini/native","name":"gemini/native","label":"My Gemini"},
            {"id":"simple","name":"simple","label":"Simple"}
        ])
    );
    let pick = |kind: &str, id: &str| json!({"type":"pick","kind":kind,"id":id});
    assert_eq!(
        phone.command(pick("model", &cursor_model_id)).await["code"],
        "no_model",
        "Antigravity drafts must never accept Cursor/gateway channel model IDs"
    );
    assert_eq!(
        phone.command(pick("model", "hidden")).await["code"],
        "no_model"
    );
    assert_eq!(
        phone.command(pick("model", "gemini/native")).await["type"],
        "done"
    );
    let chat = phone.hear_type("chat").await;
    let levels = json!([{"id":"fast","label":"fast"},{"id":"deep","label":"deep"}]);
    assert_eq!(chat["tuning"]["effort"]["items"], levels);
    assert_eq!(
        phone.command(json!({"type":"menu","kind":"effort"})).await["items"],
        levels
    );
    assert_eq!(phone.command(pick("effort", "deep")).await["type"], "done");
    assert_eq!(
        phone.hear_type("chat").await["tuning"]["effort"]["now"],
        "deep"
    );
    assert_eq!(phone.command(pick("model", "simple")).await["type"], "done");
    assert!(phone.hear_type("chat").await["tuning"].is_null());
    assert_eq!(
        phone.command(pick("effort", "deep")).await["type"],
        "refused"
    );
    assert_eq!(
        phone.command(pick("model", "gemini/native")).await["type"],
        "done"
    );
    assert!(phone.hear_type("chat").await["tuning"]["effort"]["now"].is_null());
    computer.store.save_acp_catalog(None).await.unwrap();
    assert_eq!(
        phone
            .command(json!({"type":"send","text":"stale model"}))
            .await["code"],
        "no_model"
    );
}

#[tokio::test]
async fn the_effort_menu_and_selected_label_match_the_live_agy_config() {
    let computer = Computer::start().await;
    let id = "antigravity:efforts";
    let shared = computer.runtime.agents.get_or_create_session(
        id,
        AgentKind::Antigravity,
        workspace_path().into(),
        "fixture".into(),
    );
    let choices = vec![
        json!({"id":"fast","label":"Fast response"}),
        json!({"id":"deep","label":"Deep thought"}),
    ];
    {
        let mut agent = shared.lock();
        agent.available_efforts = choices.clone();
        agent.effort = Some("fast".into());
    }
    let mut phone = computer.phone().await;
    phone.say(json!({"attach":id})).await;
    let chat = phone.hear_type("chat").await;
    assert_eq!(chat["tuning"]["effort"]["items"], json!(choices));
    assert_eq!(chat["tuning"]["effort"]["label"], "Fast response");
    let menu = phone.command(json!({"type":"menu","kind":"effort"})).await;
    assert_eq!(menu["items"], chat["tuning"]["effort"]["items"]);
    let pick = |id: &str| json!({"type":"pick","kind":"effort","id":id});
    assert_eq!(phone.command(pick("high")).await["type"], "refused");
    assert_eq!(phone.command(pick("deep")).await["type"], "done");
    let after = phone.hear_type("chat").await;
    assert_eq!(after["tuning"]["effort"]["now"], "deep");
    assert_eq!(after["tuning"]["effort"]["label"], "Deep thought");
}

#[tokio::test]
async fn an_unsupported_effort_cannot_be_selected_before_agy_connects() {
    let computer = Computer::start().await;
    let mut phone = computer.phone().await;
    phone
        .say(json!({"draft":{"workspace":workspace_path(),"agent":"antigravity"}}))
        .await;
    let chat = phone.hear_type("chat").await;
    assert!(chat["tuning"].is_null());
    let menu = phone.command(json!({"type":"menu","kind":"effort"})).await;
    assert_eq!(menu["items"], json!([]));
    assert_eq!(
        phone
            .command(json!({"type":"pick","kind":"effort","id":"high"}))
            .await["type"],
        "refused"
    );
}

#[tokio::test]
async fn a_background_chat_reports_a_new_phase_before_the_next_cli_history_scan() {
    let computer = Computer::start().await;
    let hub = &computer.runtime.agents;
    let id = "codex:background";
    let shared = hub.get_or_create_session(
        id,
        AgentKind::Codex,
        workspace_path().into(),
        "personal project".into(),
    );
    shared.lock().transcript.start_turn("turn".into());
    shared.lock().bump();
    let mut phone = computer.phone().await;
    assert_eq!(phone.hear_type("overview").await["alerts"], json!([]));
    let revision = hub.subscribe_overview();
    {
        let mut session = shared.lock();
        session.transcript.push_text_delta("partial reply");
        session.bump();
        assert!(
            !revision.has_changed().unwrap(),
            "streamed tokens must not refresh the full sidebar"
        );
        session.finish_turn(None);
    }
    assert!(
        revision.has_changed().unwrap(),
        "completion must wake all connected clients without polling"
    );
    let message = phone.hear_type("overview").await;
    assert_eq!(
        message["alerts"],
        json!([{"session":id, "phase":"completed"}])
    );
    phone.say(json!("overview")).await;
    assert_eq!(phone.hear_type("overview").await["alerts"], json!([]));
}

#[tokio::test]
async fn idle_tabs_do_not_copy_the_history_and_queue_only_edits_need_no_replay() {
    let computer = Computer::start().await;
    let id = "codex:long-thread";
    let shared = computer.runtime.agents.get_or_create_session(
        id,
        AgentKind::Codex,
        workspace_path().into(),
        "editor".into(),
    );
    {
        let mut agent = shared.lock();
        agent.transcript.start_turn("run".into());
        agent.transcript.push_text_delta(&"stream ".repeat(4096));
        agent.bump();
    }
    let mut first = computer.phone().await;
    let mut observer = computer.phone().await;
    for tab in [&mut first, &mut observer] {
        tab.say(json!({"attach":id})).await;
        assert_eq!(
            tab.hear_type("chat").await["rows"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    let queued = first.command(json!({"type":"send","text":"next"})).await;
    assert_eq!(queued["queued"], true);
    let status = observer.hear(|it| it["queued"][0]["text"] == "next").await;
    assert_eq!(status["from"], 1);
    assert_eq!(status["rows"], json!([]));
    let edit = json!({"type":"queue_edit","id":status["queued"][0]["id"],"text":"revised"});
    assert_eq!(first.command(edit).await["type"], "done");
    let changed = observer
        .hear(|it| it["queued"][0]["text"] == "revised")
        .await;
    assert_eq!(changed["rows"], json!([]));
    tokio::time::sleep(PUBLISH_INTERVAL * 3).await;
    assert_eq!(
        shared.lock().snapshots.get(),
        2,
        "copy the transcript only on first attach or a new agent revision"
    );
    {
        let mut agent = shared.lock();
        agent.transcript.push_text_delta("continued");
        agent.bump();
    }
    for tab in [&mut first, &mut observer] {
        let update = tab
            .hear(|it| {
                it["rows"][0]["text"]
                    .as_str()
                    .is_some_and(|s| s.ends_with("continued"))
            })
            .await;
        assert_eq!(update["queued"][0]["text"], "revised");
    }
    shared.lock().cancel_turn();
}

#[test]
fn an_unknown_draft_agent_never_silently_routes_a_message_to_cursor() {
    let open = |agent: &str| {
        serde_json::from_value::<Request>(json!({"draft":{"workspace":"/project","agent":agent}}))
    };
    for driver in ["cursor", "claude_code", "codex", "antigravity"] {
        assert!(
            open(driver).is_ok(),
            "supported agent {driver} must open its own draft"
        );
    }
    for unknown in ["", "unknown", "z", "codex:thread", "claude_code "] {
        assert!(
            open(unknown).is_err(),
            "{unknown:?} cannot create a Cursor draft"
        );
    }
}

#[tokio::test]
async fn turn_settled_reaches_viewer_immediately_while_next_send_is_pending() {
    let computer = Computer::start().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    agents.event("one", started());
    phone.hear(|it| it["running"] == true).await;
    assert_eq!(
        phone.command(json!({"type":"send","text":"second"})).await["queued"],
        true
    );
    agents.event(
        "one",
        Event::TurnSettled(pb::AgentHostTurnSettled {
            turn_id: "turn".into(),
            outcome: pb::AgentHostTurnOutcome::Completed as i32,
            detail: None,
        }),
    );
    // The follow-up SendMessage is NOT answered yet, yet the viewer must still receive
    // the TurnSettled idle transition without blocking behind the next dispatch.
    let (send_id, req) = agents
        .called::<pb::SendAgentHostMessageRequest>("SendMessage")
        .await;
    assert_eq!(req.text, "second");
    tokio::time::timeout(
        Duration::from_millis(500),
        phone.hear(|it| it["type"] == "chat" && it["running"] == false),
    )
    .await
    .expect("TurnSettled must reach the viewer before the next queued SendMessage completes");
    agents.answer(
        &send_id,
        pb::SendAgentHostMessageResponse {
            turn_id: "two".into(),
        },
    );
    phone
        .hear(|it| it["type"] == "chat" && it["running"] == true && it["queued"] == json!([]))
        .await;
}

#[tokio::test]
async fn slow_send_never_freezes_live_publish_ticks_on_other_viewers() {
    let computer = Computer::start().await;
    let mut row = session("one");
    row.status = pb::AgentHostSessionStatus::Idle as i32;
    let mut agents = Agents::open(&computer.relay, vec![row]);
    let mut sender = computer.phone().await;
    let mut observer = computer.phone().await;
    for client in [&mut sender, &mut observer] {
        client.hear(|it| it["reachable"] == true).await;
        client.say(json!({"attach":"one"})).await;
        agents.attached("one").await;
    }
    sender
        .say(json!({"command":{"type":"send","text":"slow turn"}}))
        .await;
    let (send_id, req) = agents
        .called::<pb::SendAgentHostMessageRequest>("SendMessage")
        .await;
    assert_eq!(req.text, "slow turn");
    // While SendMessage is still blocked, live streaming updates on the observer must flow freely.
    agents.event("one", says("live token while send waits"));
    tokio::time::timeout(
        Duration::from_millis(500),
        observer.hear(|it| {
            it["type"] == "chat" && it["rows"][0]["text"] == "live token while send waits"
        }),
    )
    .await
    .expect("in-flight SendMessage must not freeze 40ms publish ticks on another viewer");
    agents.answer(
        &send_id,
        pb::SendAgentHostMessageResponse {
            turn_id: "t1".into(),
        },
    );
    sender.hear_type("done").await;
}

#[tokio::test]
async fn stale_adopted_cursor_turn_clears_when_overview_reports_idle_and_empty_turn_settled_clears_running(
) {
    let computer = Computer::start().await;
    let mut stale = session("one");
    stale.status = pb::AgentHostSessionStatus::Running as i32;
    stale.running_turn_id = Some("stale-turn".into());
    let mut two = session("two");
    two.status = pb::AgentHostSessionStatus::Idle as i32;
    let mut agents = Agents::open(&computer.relay, vec![stale, two]);
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;

    // Part A: stale running_turn_id adopted from Overview before WatchSessions catches up.
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    phone
        .hear(|it| it["type"] == "chat" && it["session"] == "one" && it["running"] == true)
        .await;

    let mut idle = session("one");
    idle.status = pb::AgentHostSessionStatus::Idle as i32;
    idle.running_turn_id = None;
    agents.watch_event(pb::watch_agent_host_sessions_event::Event::Updated(
        pb::AgentHostSessionUpdated {
            session: Some(idle),
        },
    ));
    tokio::time::timeout(
        Duration::from_secs(1),
        phone.hear(|it| it["type"] == "chat" && it["session"] == "one" && it["running"] == false),
    )
    .await
    .expect("reconciling against idle Overview must clear stale adopted cursor_turn");

    // Sending must now dispatch immediately rather than queuing behind the stale turn.
    phone
        .say(json!({"command":{"type":"send","text":"fresh prompt"}}))
        .await;
    let (send_id, req) = tokio::time::timeout(
        Duration::from_secs(1),
        agents.called::<pb::SendAgentHostMessageRequest>("SendMessage"),
    )
    .await
    .expect("fresh send must dispatch immediately after stale turn clears");
    assert_eq!(req.text, "fresh prompt");
    agents.answer(
        &send_id,
        pb::SendAgentHostMessageResponse {
            turn_id: "t-new".into(),
        },
    );
    phone.hear_type("done").await;

    // Part B: TurnSettled with empty turn_id must still clear running.
    phone.say(json!({"attach":"two"})).await;
    agents.attached("two").await;
    agents.event("two", started());
    phone
        .hear(|it| it["type"] == "chat" && it["session"] == "two" && it["running"] == true)
        .await;
    agents.event(
        "two",
        Event::TurnSettled(pb::AgentHostTurnSettled {
            turn_id: String::new(),
            outcome: pb::AgentHostTurnOutcome::Completed as i32,
            detail: None,
        }),
    );
    tokio::time::timeout(
        Duration::from_secs(1),
        phone.hear(|it| it["type"] == "chat" && it["session"] == "two" && it["running"] == false),
    )
    .await
    .expect("TurnSettled with empty turn_id must clear running state");
}

#[tokio::test]
async fn slow_checkpoint_list_preserves_fifo_replies_without_freezing_streaming_or_heartbeats() {
    let repo = super::super::git::tests::init_temp_repo().await;
    let repo_str = repo.path().to_string_lossy().into_owned();
    let before = super::super::checkpoint::capture_before(repo.path(), "one", "turn 1")
        .await
        .unwrap()
        .unwrap();
    std::fs::write(repo.path().join("README.md"), "updated\n").unwrap();
    super::super::checkpoint::capture_after(repo.path(), "one", before)
        .await
        .unwrap();

    let computer = Computer::start().await;
    let mut row = session("one");
    row.workspace = Some(pb::AgentHostWorkspace {
        workspace_paths: vec![repo_str],
        ..Default::default()
    });
    let mut agents = Agents::open(&computer.relay, vec![row]);
    let mut phone = computer.phone().await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;

    let (entered, release, _guard) = super::super::checkpoint::test_hook::arm(repo.path());
    // Send slow CheckpointList, then immediately send a fast Pick command behind it.
    phone
        .say(json!({"command":{"type":"checkpoint_list"}}))
        .await;
    entered.notified().await;
    phone
        .say(json!({"command":{"type":"pick","kind":"mode","id":"plan"}}))
        .await;

    // 1. Live streaming deltas must still arrive every 40ms while CheckpointList is blocked!
    agents.event("one", says("streaming during slow git"));
    tokio::time::timeout(
        Duration::from_millis(500),
        phone.hear(|it| {
            it["type"] == "chat" && it["rows"][0]["text"] == "streaming during slow git"
        }),
    )
    .await
    .expect("slow CheckpointList must not freeze live streaming publish ticks");

    // 2. Heartbeat Overview request must also answer while CheckpointList is blocked!
    phone.say(json!("overview")).await;
    tokio::time::timeout(Duration::from_millis(500), phone.hear_type("overview"))
        .await
        .expect("slow CheckpointList must not freeze overview heartbeats");

    // 3. Release CheckpointList and verify exact FIFO command reply order: checkpoints BEFORE done!
    release.notify_one();
    let mut replies = Vec::new();
    while replies.len() < 2 {
        let msg = tokio::time::timeout(
            Duration::from_secs(2),
            phone.hear(|m| matches!(m["type"].as_str(), Some("checkpoints" | "done" | "refused"))),
        )
        .await
        .expect("expected both FIFO command replies");
        replies.push(msg);
    }
    assert_eq!(replies[0]["type"], "checkpoints");
    assert_eq!(replies[0]["items"].as_array().unwrap().len(), 1);
    assert_eq!(replies[1]["type"], "done");
}

#[tokio::test]
async fn early_turn_started_before_conversation_state_does_not_skip_history_restore() {
    let computer = Computer::start().await;
    let mut agents = Agents::open(&computer.relay, vec![session("one")]);
    let mut phone = computer.phone().await;
    phone.say(json!({"attach": "one"})).await;
    agents.attached("one").await;

    // An early TurnStarted arrives BEFORE ConversationState.
    agents.event("one", started());
    agents.event(
        "one",
        Event::ConversationState(pb::ConversationStateStructure {
            turns: vec![b"turn".to_vec()],
            ..Default::default()
        }),
    );

    let blob = |id: &[u8], data: Vec<u8>| pb::AgentHostSessionBlob {
        blob_id: id.to_vec(),
        data,
    };
    let (id, asked) = tokio::time::timeout(
        Duration::from_secs(2),
        agents.called::<pb::GetAgentHostSessionBlobsRequest>("GetSessionBlobs"),
    )
    .await
    .expect("ConversationState after early TurnStarted must still fetch history blobs");
    assert_eq!(asked.blob_ids, vec![b"turn".to_vec()]);
    let turn = pb::ConversationTurnStructure {
        turn: Some(
            pb::conversation_turn_structure::Turn::AgentConversationTurn(
                pb::AgentConversationTurnStructure {
                    user_message: b"user".to_vec(),
                    ..Default::default()
                },
            ),
        ),
    };
    agents.answer(
        &id,
        pb::GetAgentHostSessionBlobsResponse {
            blobs: vec![blob(b"turn", turn.encode_to_vec())],
            ..Default::default()
        },
    );
    let (id, _) = agents
        .called::<pb::GetAgentHostSessionBlobsRequest>("GetSessionBlobs")
        .await;
    let user = pb::UserMessage {
        text: "earlier history".into(),
        ..Default::default()
    };
    agents.answer(
        &id,
        pb::GetAgentHostSessionBlobsResponse {
            blobs: vec![blob(b"user", user.encode_to_vec())],
            ..Default::default()
        },
    );

    let chat = phone
        .hear(|it| it["type"] == "chat" && it["rows"][0]["text"] == "earlier history")
        .await;
    assert_eq!(chat["running"], true);
    assert_eq!(chat["open"], true);
}
