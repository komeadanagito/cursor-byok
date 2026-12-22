//! Exercises native Cursor rollback through real WebSocket connections and Agent Host RPCs.
use super::*;

fn state(n: u8) -> pb::ConversationStateStructure {
    pb::ConversationStateStructure {
        turns: (1..=n).map(|id| vec![id]).collect(),
        root_prompt_messages_json: (1..=n).map(|id| vec![id + 10]).collect(),
        ..Default::default()
    }
}

async fn greetings() -> (tempfile::TempDir, Computer, Phone, Agents) {
    let repo = super::super::super::git::tests::init_temp_repo().await;
    let computer = Computer::start().await;
    let mut row = session("one");
    row.status = pb::AgentHostSessionStatus::Idle as i32;
    row.workspace.as_mut().unwrap().workspace_paths =
        vec![repo.path().to_string_lossy().into_owned()];
    let mut agents = Agents::open(&computer.relay, vec![row]);
    let mut phone = computer.phone().await;
    phone.hear(|m| m["reachable"] == true).await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    agents.event("one", Event::ConversationState(state(0)));
    phone.hear(|m| m["open"] == true).await;
    for n in 1..=2 {
        phone
            .say(json!({"command":{"type":"send","text":"你好"}}))
            .await;
        let (id, _) = agents
            .called::<pb::SendAgentHostMessageRequest>("SendMessage")
            .await;
        let turn_id = format!("host-{n}");
        agents.answer(
            &id,
            pb::SendAgentHostMessageResponse {
                turn_id: turn_id.clone(),
            },
        );
        phone.hear_type("done").await;
        agents.event(
            "one",
            Event::InteractionUpdate(pb::InteractionUpdate {
                message: Some(pb::interaction_update::Message::UserMessageAppended(
                    pb::UserMessageAppendedUpdate {
                        user_message: Some(pb::UserMessage {
                            text: "你好".into(),
                            ..Default::default()
                        }),
                    },
                )),
            }),
        );
        agents.event("one", says("你好，有什么可以帮你？"));
        if n == 2 {
            std::fs::write(repo.path().join("later"), "second").unwrap();
        }
        agents.event("one", Event::ConversationState(state(n)));
        agents.event(
            "one",
            Event::TurnSettled(pb::AgentHostTurnSettled {
                turn_id,
                outcome: pb::AgentHostTurnOutcome::Completed as i32,
                ..Default::default()
            }),
        );
        phone.hear(|m| m["checkpointRev"] == n * 2).await;
    }
    (repo, computer, phone, agents)
}

#[tokio::test]
async fn before_first_noop_turn_reconnects_and_continues_with_no_abandoned_history() {
    let (repo, computer, mut phone, mut agents) = greetings().await;
    phone
        .say(json!({"command":{"type":"checkpoint_revert","id":"cp-1","target":"before"}}))
        .await;
    let (id, create) = agents
        .called::<pb::CreateAgentHostSessionRequest>("CreateSession")
        .await;
    assert_ne!(create.session_id, "one");
    assert!(create.initial_history.is_none());
    assert_eq!(
        create.session_options.unwrap().workspace_paths,
        vec![repo.path().to_string_lossy()]
    );
    agents.answer(&id, pb::CreateAgentHostSessionResponse {});
    let mut restored = session(&create.session_id);
    restored.status = pb::AgentHostSessionStatus::Idle as i32;
    restored.workspace.as_mut().unwrap().workspace_paths =
        vec![repo.path().to_string_lossy().into_owned()];
    agents.watch_event(pb::watch_agent_host_sessions_event::Event::Added(
        pb::AgentHostSessionAdded {
            session: Some(restored),
        },
    ));
    let reply = phone
        .hear(|m| m["type"] == "checkpoint_reverted" || m["type"] == "refused")
        .await;
    assert_eq!(reply["type"], "checkpoint_reverted", "{reply}");
    assert_eq!(reply["session"], create.session_id);
    assert_eq!(reply["prompt"], "你好");
    assert!(!repo.path().join("later").exists());
    drop(phone);
    let mut next = computer.phone().await;
    next.say(json!({"attach":reply["session"]})).await;
    agents.attached(&create.session_id).await;
    agents.event(&create.session_id, Event::ConversationState(state(0)));
    assert_eq!(next.hear(|m| m["open"] == true).await["rows"], json!([]));
    assert_eq!(
        next.command(json!({"type":"checkpoint_list"})).await["items"],
        json!([])
    );
    next.say(json!({"command":{"type":"send","text":"continue"}}))
        .await;
    let (id, send) = agents
        .called::<pb::SendAgentHostMessageRequest>("SendMessage")
        .await;
    assert_eq!(send.session_id, create.session_id);
    agents.answer(
        &id,
        pb::SendAgentHostMessageResponse {
            turn_id: "new".into(),
        },
    );
    next.hear_type("done").await;
}

#[tokio::test]
async fn after_first_turn_forks_at_host_identity_and_rejects_a_branch_with_stale_provider_roots() {
    let (repo, _computer, mut phone, mut agents) = greetings().await;
    for (branch, stale) in [("wrong", true), ("right", false)] {
        phone
            .say(json!({"command":{"type":"checkpoint_revert","id":"cp-1","target":"after"}}))
            .await;
        let (id, fork) = agents
            .called::<pb::ForkAgentHostSessionRequest>("ForkSession")
            .await;
        assert_eq!(fork.session_id, "one");
        assert_eq!(fork.last_turn_id.as_deref(), Some("host-1"));
        agents.answer(
            &id,
            pb::ForkAgentHostSessionResponse {
                session_id: branch.into(),
            },
        );
        agents.attached(branch).await;
        let mut snapshot = state(1);
        if stale {
            snapshot.root_prompt_messages_json = state(2).root_prompt_messages_json;
        }
        agents.event(branch, Event::ConversationState(snapshot));
        if stale {
            phone.hear_type("refused").await;
            assert!(repo.path().join("later").exists());
        } else {
            let reply = phone
                .hear(|m| m["type"] == "checkpoint_reverted" || m["type"] == "refused")
                .await;
            assert_eq!(reply["type"], "checkpoint_reverted", "{reply}");
            assert_eq!(reply["session"], branch);
            assert!(!repo.path().join("later").exists());
            let items = checkpoint::list(repo.path(), branch).await;
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].id, "cp-1");
        }
    }
}
