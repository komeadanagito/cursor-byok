//! Verifies desktop and phone connections share local work while keeping separate grants.
use super::*;
use crate::remote::{tests::remote, RemoteControl};

struct Server {
    address: String,
    task: tokio::task::JoinHandle<()>,
}

impl Server {
    async fn new(router: Router) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { address, task }
    }

    async fn connect(&self) -> Phone {
        Phone::connect(&self.address, &self.address).await.unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn ended(mut client: Phone) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = client.0.next().await {
            if frame.is_close() {
                break;
            }
        }
    })
    .await
    .expect("the session did not end with its grant");
}

async fn mobile(remote: &RemoteControl) -> (Server, Phone) {
    let (phones, token) = {
        let state = remote.inner.state.lock().await;
        let active = state.active.as_ref().unwrap();
        let code = active.access.new_pairing_code().await.code;
        let token = active
            .access
            .pair(&code, "mobile", None)
            .await
            .unwrap()
            .unwrap();
        (active.phones.clone(), token)
    };
    let server = Server::new(router(phones)).await;
    let mut phone = server.connect().await;
    phone.say(json!({"token":token})).await;
    phone.hear_type("computer").await;
    (server, phone)
}

#[tokio::test]
async fn loopback_desktop_starts_without_phone_access_and_stops_only_when_the_app_closes() {
    let remote = remote().await;
    let server = Server::new(remote.desktop_router()).await;
    let (mut first, mut second) = tokio::join!(server.connect(), server.connect());
    first.hear_type("overview").await;
    let project = tempfile::tempdir().unwrap();
    let path = project.path().to_str().unwrap();
    assert_eq!(
        first
            .command(json!({"type":"add_project","path":path}))
            .await["type"],
        "done"
    );
    let listed = |message: &Value| {
        message["workspaces"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["id"] == path))
    };
    second.hear(listed).await;
    let status = remote.status().await.unwrap();
    assert!(!status.enabled && !status.web_tunnel.bound && !status.web_tunnel.connected);
    assert!(status.devices.is_empty() && status.pairing.is_none());
    assert!(remote.pairing_link().await.is_err());
    assert!(!remote.inner.store.remote_enabled().await.unwrap());
    remote.disable().await.unwrap();
    first
        .say(json!({"draft":{"workspace":path,"agent":"codex"}}))
        .await;
    let chat = first.hear_type("chat").await;
    assert_eq!(chat["agent"], "codex");
    assert_eq!(chat["draft"], path);
    remote.close().await;
    tokio::join!(ended(first), ended(second));
    assert!(Phone::connect(&server.address, &server.address)
        .await
        .is_err());
    remote.restore().await.unwrap();
    let mut fresh = server.connect().await;
    let overview = fresh.hear_type("overview").await;
    assert!(!listed(&overview));
    assert!(!remote.status().await.unwrap().enabled);
    remote.close().await;
}

#[tokio::test]
async fn opening_the_local_agent_never_reconnects_a_saved_relay_when_phone_access_is_off() {
    let remote = remote().await;
    let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let binding = crate::store::WebTunnelSettings {
        server_url: format!("http://{}", relay.local_addr().unwrap()),
        token: "saved".into(),
        machine_id: "machine".into(),
        email: "owner@example.org".into(),
    };
    remote
        .inner
        .store
        .bind_web_tunnel(&binding, None)
        .await
        .unwrap();
    remote.restore().await.unwrap();
    let server = Server::new(remote.desktop_router()).await;
    let mut desktop = server.connect().await;
    desktop.hear_type("overview").await;
    assert!(
        tokio::time::timeout(Duration::from_millis(150), relay.accept())
            .await
            .is_err()
    );
    let status = remote.status().await.unwrap();
    assert!(!status.enabled && status.web_tunnel.bound);
    assert_eq!(
        status.web_tunnel.phase,
        crate::remote::WebTunnelPhase::Disabled
    );
    assert!(!remote.inner.store.remote_enabled().await.unwrap());
    assert_eq!(
        remote.inner.store.web_tunnel_settings().await.unwrap(),
        binding
    );
    remote.close().await;
}

#[tokio::test]
async fn turning_phones_off_during_startup_wins_over_the_saved_preference() {
    let remote = remote().await;
    remote.enable().await.unwrap();
    remote.close().await;
    assert!(remote.inner.store.remote_enabled().await.unwrap());
    let (restored, disabled) = tokio::join!(biased; remote.restore(), remote.disable());
    restored.unwrap();
    disabled.unwrap();
    assert!(!remote.status().await.unwrap().enabled);
    assert!(!remote.inner.store.remote_enabled().await.unwrap());
    remote.close().await;
}

#[tokio::test]
async fn a_phone_cannot_keep_approving_shell_commands_after_losing_access() {
    for loss in ["disable", "remove", "logout"] {
        let remote = remote().await;
        let mut agents = Agents::open(&remote.inner.relay, vec![session("one")]);
        remote.enable().await.unwrap();
        let (_network, mut phone) = mobile(&remote).await;
        remember_shell_approval(&mut phone, &mut agents).await;
        let server = Server::new(remote.desktop_router()).await;
        let mut desktop = server.connect().await;
        desktop.say(json!({"attach":"one"})).await;
        agents.attached("one").await;
        match loss {
            "disable" => remote.disable().await.unwrap(),
            "remove" => {
                let device = remote.status().await.unwrap().devices.remove(0);
                remote.remove_device(&device.id).await.unwrap();
            }
            _ => remote.web_tunnel_logout().await.unwrap(),
        }
        ended(phone).await;
        agents.event("one", started());
        agents.event("one", asks_shell("ask-2", "make test"));
        desktop.hear(|it| it["asked"][0]["id"] == "ask-2").await;
        assert!(
            tokio::time::timeout(Duration::from_millis(150), agents.calls.recv())
                .await
                .is_err(),
            "the old phone still auto-approved after {loss}"
        );
        remote.close().await;
    }
}

async fn remember_shell_approval(client: &mut Phone, agents: &mut Agents) {
    client.hear(|it| it["reachable"] == true).await;
    client.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    agents.event("one", started());
    agents.event("one", asks_shell("ask-1", "ls"));
    client.hear(|it| it["asked"][0]["id"] == "ask-1").await;
    client
        .say(json!({"command":{"type":"answer","id":"ask-1","verdict":"always"}}))
        .await;
    let (id, _) = agents
        .called::<pb::RespondToAgentHostInteractionRequest>("RespondToInteraction")
        .await;
    agents.answer(
        &id,
        pb::RespondToAgentHostInteractionResponse {
            status: pb::AgentHostInteractionResponseStatus::Accepted as i32,
        },
    );
    client.hear_type("done").await;
}

#[tokio::test]
async fn desktop_auto_approval_survives_disabling_phones_but_ends_with_the_app() {
    let remote = remote().await;
    let mut agents = Agents::open(&remote.inner.relay, vec![session("one")]);
    remote.enable().await.unwrap();
    let server = Server::new(remote.desktop_router()).await;
    let mut desktop = server.connect().await;
    remember_shell_approval(&mut desktop, &mut agents).await;
    remote.disable().await.unwrap();
    agents.event("one", asks_shell("ask-2", "make test"));
    let (id, request) = agents
        .called::<pb::RespondToAgentHostInteractionRequest>("RespondToInteraction")
        .await;
    assert_eq!(request.interaction_id, "ask-2");
    agents.answer(
        &id,
        pb::RespondToAgentHostInteractionResponse {
            status: pb::AgentHostInteractionResponseStatus::Accepted as i32,
        },
    );
    remote.close().await;
    ended(desktop).await;
    remote.restore().await.unwrap();
    let mut next = server.connect().await;
    next.hear(|it| it["reachable"] == true).await;
    next.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    agents.event("one", started());
    agents.event("one", asks_shell("ask-3", "make test"));
    next.hear(|it| it["asked"][0]["id"] == "ask-3").await;
    assert!(
        tokio::time::timeout(Duration::from_millis(150), agents.calls.recv())
            .await
            .is_err()
    );
    remote.close().await;
}

#[tokio::test]
async fn invalid_origins_and_file_requests_cannot_start_a_workspace_or_read_loopback_files() {
    let remote = remote().await;
    let mut cursor = FakeCursor::connect(&remote.inner.relay);
    let server = Server::new(remote.desktop_router()).await;
    assert!(Phone::connect(&server.address, "elsewhere.example")
        .await
        .is_err());
    let url = format!("http://{}/api/file", server.address);
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let file = || http.get(&url).query(&[("path", "/no-such-file")]);
    for invalid in [
        file(),
        file().header("sec-fetch-site", "cross-site"),
        file()
            .header("sec-fetch-site", "same-origin")
            .header("host", "evil.example"),
        file()
            .header("sec-fetch-site", "same-origin")
            .header("origin", "https://elsewhere.example"),
    ] {
        assert_eq!(invalid.send().await.unwrap().status(), 403);
    }
    let inactive = file()
        .header("sec-fetch-site", "same-origin")
        .send()
        .await
        .unwrap();
    assert!(!inactive.status().is_success());
    assert!(
        tokio::time::timeout(Duration::from_millis(120), cursor.next())
            .await
            .is_err()
    );
    let _desktop = server.connect().await;
    let (_, method, _) = tokio::time::timeout(Duration::from_secs(3), cursor.next())
        .await
        .unwrap()
        .unwrap();
    assert!(method.ends_with("WatchSessions"));
    assert_eq!(
        file()
            .header("sec-fetch-site", "same-origin")
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    remote.close().await;
}

#[tokio::test]
async fn phone_enable_disable_and_logout_keep_the_desktop_workspace_and_its_projects() {
    let remote = remote().await;
    let relay = Server::new(Router::new()).await;
    remote
        .inner
        .store
        .bind_web_tunnel(
            &crate::store::WebTunnelSettings {
                server_url: format!("http://{}", relay.address),
                token: "phone-test".into(),
                machine_id: "machine".into(),
                email: "owner@example.org".into(),
            },
            None,
        )
        .await
        .unwrap();
    remote.enable().await.unwrap();
    let (_mobile_server, mut phone) = mobile(&remote).await;
    let project = tempfile::tempdir().unwrap();
    let path = project.path().to_str().unwrap();
    let listed = |item: &Value| {
        item["workspaces"]
            .as_array()
            .is_some_and(|items| items.iter().any(|row| row["id"] == path))
    };
    assert_eq!(
        phone
            .command(json!({"type":"add_project","path":path}))
            .await["type"],
        "done"
    );
    let server = Server::new(remote.desktop_router()).await;
    let mut desktop = server.connect().await;
    desktop.hear(listed).await;
    remote.disable().await.unwrap();
    ended(phone).await;
    assert_eq!(remote.status().await.unwrap().devices.len(), 1);
    desktop.say(json!("overview")).await;
    desktop.hear(listed).await;
    remote.enable().await.unwrap();
    let (_new_server, mut phone) = mobile(&remote).await;
    phone.hear(listed).await;
    remote.web_tunnel_logout().await.unwrap();
    phone.hear_type("unpaired").await;
    assert!(remote.status().await.unwrap().devices.is_empty());
    desktop.say(json!("overview")).await;
    desktop.hear(listed).await;
    remote.close().await;
    ended(desktop).await;
}

#[tokio::test]
async fn disabling_phones_ends_even_unfinished_handshakes_and_invalidates_old_routes() {
    let remote = remote().await;
    remote.enable().await.unwrap();
    let (network, phone) = mobile(&remote).await;
    let waiting = network.connect().await;
    remote.disable().await.unwrap();
    tokio::join!(ended(waiting), ended(phone));
    remote.enable().await.unwrap();
    assert!(Phone::connect(&network.address, &network.address)
        .await
        .is_err());
    remote.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retired_phone_queue_cannot_be_resumed_while_its_lock_is_contended() {
    let remote = remote().await;
    let mut agents = Agents::open(&remote.inner.relay, vec![session("one")]);
    remote.enable().await.unwrap();
    let (_network, mut phone) = mobile(&remote).await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    agents.event("one", started());
    phone.hear(|it| it["running"] == true).await;
    assert_eq!(
        phone
            .command(json!({"type":"send","text":"stale command"}))
            .await["queued"],
        true
    );
    let item = phone.hear(|it| it["queued"][0]["id"].is_string()).await;
    let old_id = item["queued"][0]["id"].as_str().unwrap().to_owned();
    let workspace = remote.inner.state.lock().await.workspace.clone().unwrap();
    let queue = workspace.queues.get("one").ok().unwrap();
    let grant = Grant::local(workspace.stop.clone());
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (check_tx, check_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let mut locked = queue.lock();
        locked_tx.send(()).unwrap();
        check_rx.recv().unwrap();
        assert!(matches!(
            locked.change(Command::QueueResume, &grant),
            Err(Refusal::Gone)
        ));
        let edit = Command::QueueEdit {
            id: old_id,
            text: "new text".into(),
        };
        assert!(matches!(locked.change(edit, &grant), Err(Refusal::Gone)));
    });
    locked_rx.recv().unwrap();
    tokio::time::timeout(Duration::from_secs(2), remote.disable())
        .await
        .unwrap()
        .unwrap();
    remote.enable().await.unwrap();
    check_tx.send(()).unwrap();
    holder.join().unwrap();
    let mut snapshot = json!({});
    workspace
        .queues
        .project(Some("one"), &mut snapshot, &workspace.overview.borrow());
    assert_eq!(snapshot["queued"], json!([]));
    assert!(agents.calls.try_recv().is_err());
    remote.close().await;
}

#[tokio::test]
async fn disabled_phone_work_cannot_block_or_replace_desktop_messages_in_a_shared_queue() {
    let remote = remote().await;
    let mut agents = Agents::open(&remote.inner.relay, vec![session("one")]);
    remote.enable().await.unwrap();
    let (_network, mut phone) = mobile(&remote).await;
    let server = Server::new(remote.desktop_router()).await;
    let mut desktop = server.connect().await;
    for client in [&mut phone, &mut desktop] {
        client.hear(|it| it["reachable"] == true).await;
        client.say(json!({"attach":"one"})).await;
        agents.attached("one").await;
    }
    agents.event("one", started());
    desktop.hear(|it| it["running"] == true).await;
    assert_eq!(
        phone.command(json!({"type":"send","text":"phone"})).await["queued"],
        true
    );
    assert_eq!(
        desktop
            .command(json!({"type":"send","text":"desktop"}))
            .await["queued"],
        true
    );
    desktop
        .hear(|it| it["queued"][1]["text"] == "desktop")
        .await;
    remote.disable().await.unwrap();
    ended(phone).await;
    agents.event(
        "one",
        Event::TurnSettled(pb::AgentHostTurnSettled {
            turn_id: "turn".into(),
            outcome: pb::AgentHostTurnOutcome::Completed as i32,
            detail: None,
        }),
    );
    let (id, message) = agents
        .called::<pb::SendAgentHostMessageRequest>("SendMessage")
        .await;
    assert_eq!(message.text, "desktop");
    agents.answer(
        &id,
        pb::SendAgentHostMessageResponse {
            turn_id: "local".into(),
        },
    );
    desktop.hear(|it| it["queued"] == json!([])).await;
    assert!(agents.calls.try_recv().is_err());
    remote.close().await;
}

#[tokio::test]
async fn signing_out_cannot_leave_private_work_for_the_next_account_to_resume() {
    let remote = remote().await;
    let mut agents = Agents::open(&remote.inner.relay, vec![session("one")]);
    remote.enable().await.unwrap();
    let (_network, mut phone) = mobile(&remote).await;
    phone.hear(|it| it["reachable"] == true).await;
    phone.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    agents.event("one", started());
    phone.hear(|it| it["running"] == true).await;
    assert_eq!(
        phone
            .command(json!({"type":"send","text":"other account"}))
            .await["queued"],
        true
    );
    remote.web_tunnel_logout().await.unwrap();
    phone.hear_type("unpaired").await;
    let (_other, mut next) = mobile(&remote).await;
    next.hear(|it| it["reachable"] == true).await;
    next.say(json!({"attach":"one"})).await;
    agents.attached("one").await;
    let chat = next.hear_type("chat").await;
    assert_eq!(chat["queued"], json!([]));
    assert_eq!(
        next.command(json!({"type":"queue_resume"})).await["code"],
        "gone"
    );
    assert!(agents.calls.try_recv().is_err());
    remote.close().await;
}
