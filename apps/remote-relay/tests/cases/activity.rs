//! Verifies that the relay publishes only per-host counts for the current authenticated connection.
use serde_json::{json, Value};
use std::time::{Duration, UNIX_EPOCH};
use tempfile::tempdir;
use tokio::time::{sleep, timeout};

use crate::support::{
    cloud::{login, Browser},
    send, Server,
};

pub(super) fn idle() -> Value {
    json!({"running":0,"waiting_for_approval":0,"waiting_for_input":0,"completed":0,"failed":0})
}

async fn catalog(relay: &Server, bound: &Value) -> Value {
    let list = relay
        .list(bound["token"].as_str().unwrap())
        .await
        .json::<Value>()
        .await
        .unwrap();
    list["environments"][0].clone()
}

async fn wait_summary(relay: &Server, bound: &Value, expected: &Value) {
    timeout(Duration::from_secs(2), async {
        while &catalog(relay, bound).await["activity"] != expected {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("expected activity count did not arrive");
}

#[tokio::test]
async fn only_the_owning_account_sees_live_counts_and_old_terminal_states_expire() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let other = relay.login("b", "2").await;
    let owner = Browser::start(&relay)
        .await
        .success(&relay, "login", login("a"))
        .await;
    let mut host = relay.host(&bound).await;
    let now = UNIX_EPOCH.elapsed().unwrap().as_millis() as u64;
    let row = |phase: &str, age: u64| json!({"phase":phase,"updated_at_ms":now-age});
    let rows = vec![
        row("running", 0),
        row("starting", 0),
        row("running", 7_201_000),
        row("waiting_for_approval", 40_000_000),
        row("waiting_for_input", 1),
        row("waiting_for_approval", 86_401_000),
        row("stale", 1),
        row("completed", 800_000),
        row("failed", 1),
        row("completed", 901_000),
    ];
    send(&mut host, json!({"type":"agent_activity","rows":rows})).await;
    let counts = json!({"running":2,"waiting_for_approval":1,"waiting_for_input":1,"completed":1,"failed":1});
    wait_summary(&relay, &bound, &counts).await;
    assert_eq!(
        owner.refresh(&relay).await["environments"][0]["activity"],
        counts
    );
    assert_eq!(catalog(&relay, &other).await["activity"], idle());
    let _next = relay.host(&bound).await;
    assert_eq!(catalog(&relay, &bound).await["activity"], idle());
}

#[tokio::test]
async fn an_invalid_snapshot_cannot_smuggle_metadata_or_drop_the_control_connection() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let mut host = relay.host(&bound).await;
    let now = UNIX_EPOCH.elapsed().unwrap().as_millis();
    let row = json!({"phase":"running","updated_at_ms":now});
    let mut active = idle();
    active["running"] = json!(1);
    send(&mut host, json!({"type":"agent_activity","rows":[row]})).await;
    wait_summary(&relay, &bound, &active).await;
    for rows in [
        json!([{"phase":"failed","updated_at_ms":now,"title":"secret"}]),
        json!([{"phase":"foreign","updated_at_ms":now}]),
        json!(vec![row; 257]),
    ] {
        send(&mut host, json!({"type":"agent_activity","rows":rows})).await;
    }
    // A fifth snapshot in one second cannot replace the last good state.
    send(&mut host, json!({"type":"agent_activity","rows":[]})).await;
    sleep(Duration::from_millis(100)).await;
    let row = catalog(&relay, &bound).await;
    assert_eq!(row["online"], true);
    assert_eq!(row["activity"], active);
    assert!(!row.to_string().contains("secret"));
    sleep(Duration::from_secs(1)).await;
    send(&mut host, json!({"type":"agent_activity","rows":[]})).await;
    wait_summary(&relay, &bound, &idle()).await;
    send(
        &mut host,
        json!({"type":"agent_activity","rows":[{"phase":"running","updated_at_ms":now}]}),
    )
    .await;
    wait_summary(&relay, &bound, &active).await;
    drop(host);
    wait_summary(&relay, &bound, &idle()).await;
    assert_eq!(catalog(&relay, &bound).await["online"], false);
}
