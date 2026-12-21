//! Checks that the relay receives structured T3 activity rows without message or failure content.
use super::*;
use crate::remote::agents::AgentKind;
use axum::extract::ws::Message;
use tokio::sync::mpsc;

async fn observe(remote: &RemoteControl, capability: bool) -> mpsc::Receiver<Value> {
    let (tx, rx) = mpsc::channel(8);
    let connect = move |ws: WebSocketUpgrade, headers: axum::http::HeaderMap| async move {
        let host = headers["host"].to_str().unwrap().to_owned();
        ws.on_upgrade(move |mut socket| async move {
            let frame = json!({"type":"ready","machine_id":"m-test","url":format!("http://{host}/m/m-test"),"agent_activity":capability});
            socket.send(Message::Text(frame.to_string().into())).await.unwrap();
            while let Some(Ok(Message::Text(payload))) = socket.recv().await {
                tx.send(serde_json::from_str(&payload).unwrap()).await.unwrap();
            }
        })
    };
    let relay = server(Router::new().route("/tunnel/connect", get(connect))).await;
    bind(remote, relay).await;
    wait_phase(remote, "connected").await;
    rx
}

#[tokio::test]
async fn activity_is_opt_in_and_never_discloses_full_paths_prompts_or_failure_text() {
    for enabled in [false, true] {
        let remote = remote_control().await;
        let session = remote.inner.agents.get_or_create_session(
            "thread-1",
            AgentKind::Codex,
            "/secret/root/my-project".into(),
            "Fix build".into(),
        );
        let updated = {
            let mut state = session.lock();
            state.transcript.start_turn("private-turn-prompt".into());
            state.updated_ms -= 777;
            state.updated_ms
        };
        let mut rx = observe(&remote, enabled).await;
        if enabled {
            let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                msg,
                json!({
                    "type": "agent_activity",
                    "rows": [{
                        "phase": "running",
                        "updated_at_ms": updated,
                        "thread_id": "thread-1",
                        "project_title": "my-project",
                        "thread_title": "Fix build",
                        "agent": "codex"
                    }]
                })
            );
            assert!(!msg.to_string().contains("/secret/root"));
            assert!(!msg.to_string().contains("private-turn-prompt"));
            session
                .lock()
                .finish_turn(Some("private failure details".into()));
            let finished = session.lock().updated_ms;
            assert!(tokio::time::timeout(Duration::from_millis(300), rx.recv())
                .await
                .is_err());
            let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                msg,
                json!({
                    "type": "agent_activity",
                    "rows": [{
                        "phase": "failed",
                        "updated_at_ms": finished,
                        "thread_id": "thread-1",
                        "project_title": "my-project",
                        "thread_title": "Fix build",
                        "agent": "codex"
                    }]
                })
            );
            assert!(!msg.to_string().contains("private failure"));
        } else {
            assert!(tokio::time::timeout(Duration::from_millis(250), rx.recv())
                .await
                .is_err());
        }
        remote.disable().await.unwrap();
    }
}

#[test]
fn an_idle_local_agent_never_counts_as_a_terminal_event_and_prompts_keep_their_kind() {
    use crate::remote::{
        activity::{Phase, Row},
        agents::AgentSessionState,
        sessions::Verdict,
        transcript::AskedItem,
    };
    for kind in [
        AgentKind::ClaudeCode,
        AgentKind::Codex,
        AgentKind::Antigravity,
    ] {
        let mut state = AgentSessionState::new("a".into(), kind, String::new(), String::new());
        assert!(Row::local(&state).is_none());
        state.transcript.start_turn("real".into());
        for (prompt, phase) in [
            ("command", Phase::WaitingForApproval),
            ("questions", Phase::WaitingForInput),
        ] {
            let (tx, _rx) = mpsc::unbounded_channel();
            state.updated_ms = 1;
            state.push_approval(
                AskedItem {
                    id: "x".into(),
                    kind: prompt,
                    subject: "private".into(),
                    why: String::new(),
                    questions: Vec::new(),
                },
                tx,
            );
            assert!(state.updated_ms > 1);
            assert_eq!(Row::local(&state).unwrap().phase, phase);
            state.updated_ms = 1;
            assert!(state.resolve_approval("x", Verdict::Approve));
            assert!(state.updated_ms > 1);
            assert_eq!(Row::local(&state).unwrap().phase, Phase::Running);
        }
        state.finish_turn(None);
        assert_eq!(Row::local(&state).unwrap().phase, Phase::Completed);
    }
}

fn plain_row(
    phase: crate::remote::activity::Phase,
    updated_at_ms: i64,
) -> crate::remote::activity::Row {
    crate::remote::activity::Row {
        phase,
        updated_at_ms,
        thread_id: None,
        project_title: None,
        thread_title: None,
        agent: None,
    }
}

#[test]
fn stale_or_invalid_timestamps_drop_out_before_priority_and_the_256_row_limit() {
    use crate::remote::{activity::Phase::*, tunnel::activity::aggregate};
    let now = 2_000_000_000_000;
    for (phase, ttl) in [
        (Starting, 7200000),
        (Running, 7200000),
        (WaitingForApproval, 86400000),
        (WaitingForInput, 86400000),
        (Stale, 86400000),
        (Completed, 900000),
        (Failed, 900000),
    ] {
        let oldest = plain_row(phase, now - ttl);
        let invalid = [now - ttl - 1, 0, now + 60001, i64::MIN, i64::MAX]
            .map(|updated_at_ms| plain_row(phase, updated_at_ms));
        assert_eq!(
            aggregate(std::iter::once(oldest.clone()).chain(invalid), now),
            vec![oldest]
        );
    }
    let waiting = plain_row(WaitingForApproval, now - 500);
    let running = plain_row(Running, now - 300);
    let rows = (0..300)
        .map(|delta| plain_row(Completed, now - delta))
        .chain([running.clone(), waiting.clone()]);
    let result = aggregate(rows, now);
    assert_eq!(result.len(), 256);
    assert_eq!(result[..2], [waiting, running]);
    assert_eq!(result[2].updated_at_ms, now);
}

#[test]
fn reconnects_send_immediately_and_refreshes_preserve_the_real_timestamp() {
    use crate::remote::{activity::Phase, tunnel::activity::Publisher};
    use tokio::time::Instant;
    let start = Instant::now();
    let rows = vec![plain_row(Phase::Running, 4321)];
    let mut publisher = Publisher::default();
    assert_eq!(publisher.update(start, rows.clone()), Some(rows.clone()));
    assert_eq!(
        publisher.update(start + Duration::from_secs(29), rows.clone()),
        None
    );
    assert_eq!(
        publisher.update(start + Duration::from_secs(30), rows.clone()),
        Some(rows.clone())
    );
    assert_eq!(Publisher::default().update(start, rows.clone()), Some(rows));
}
