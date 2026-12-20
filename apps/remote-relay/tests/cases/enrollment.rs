//! Proves that only the addressed account can approve a single-use, key-bound host request.
use serde_json::{json, Value};
use tempfile::tempdir;

use crate::support::{
    cloud::{body, login, Browser},
    proof::{request, Host},
    Server,
};

const ADDRESS: &str = "verified-1@example.org";

async fn account(relay: &Server, name: &str) -> Browser {
    Browser::start(relay)
        .await
        .success(relay, "login", login(name))
        .await
}

async fn list(relay: &Server, browser: &Browser) -> Vec<Value> {
    let response = relay
        .http
        .get(format!("{}/v1/client/host-requests", relay.url))
        .header("cookie", &browser.cookie)
        .send()
        .await
        .unwrap();
    body(response, 200).await["requests"]
        .as_array()
        .unwrap()
        .clone()
}

async fn decide(
    relay: &Server,
    browser: &Browser,
    id: &str,
    key: Option<&str>,
    status: u16,
) -> Value {
    let (decision, payload) = match key {
        Some(key) => ("approve", json!({"hostKeyThumbprint":key})),
        None => ("reject", json!({})),
    };
    let response = relay
        .http
        .post(format!(
            "{}/v1/client/host-requests/{id}/{decision}",
            relay.url
        ))
        .header("origin", &relay.url)
        .header("cookie", &browser.cookie)
        .header("x-queryone-csrf", &browser.csrf)
        .json(&payload)
        .send()
        .await
        .unwrap();
    body(response, status).await
}

async fn poll(relay: &Server, host: &Host, id: &str) -> Value {
    request(
        relay,
        &format!("/{id}/poll"),
        &host.proof(relay, id, "poll"),
        200,
    )
    .await
}

#[tokio::test]
async fn passwordless_enrollment_needs_an_explicit_approval_and_a_single_use_signed_claim() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let owner = account(&relay, "a").await;
    let stranger = account(&relay, "b").await;
    let host = Host::new();
    let create = host.create(&relay, "VERIFIED-1@example.org");
    let opened = request(&relay, "", &create, 200).await;
    let id = opened["requestId"].as_str().unwrap();
    assert!(id.starts_with("hr_"));
    assert_eq!(opened["status"], "pending");
    assert!(opened["challenge"].is_null());
    assert!(!opened.to_string().contains('@'));
    request(&relay, "", &create, 400).await;
    let reused = request(&relay, "", &host.create(&relay, ADDRESS), 200).await;
    assert_eq!(reused["requestId"], id);
    assert!(list(&relay, &stranger).await.is_empty());
    let requests = list(&relay, &owner).await;
    assert_eq!(requests.len(), 1);
    let entry = &requests[0];
    assert_eq!(entry["reported"]["hostName"], "我的电脑");
    assert_eq!(entry["hostKeyThumbprint"], host.thumbprint());
    assert_eq!(entry["code"].as_str().unwrap().len(), 9);
    assert_eq!(entry["requestId"], id);
    assert!(!entry.to_string().contains('@'));
    assert!(poll(&relay, &host, id).await["challenge"].is_null());
    decide(&relay, &stranger, id, Some(&host.thumbprint()), 404).await;
    decide(&relay, &owner, id, Some("wrong-key"), 400).await;
    let accepted = decide(&relay, &owner, id, Some(&host.thumbprint()), 200).await;
    assert_eq!(accepted["status"], "approved");
    decide(&relay, &owner, id, Some(&host.thumbprint()), 409).await;
    let approved = poll(&relay, &host, id).await;
    assert_eq!(approved["status"], "approved");
    let challenge = &approved["challenge"];
    assert!(challenge.is_string());
    let endpoint = format!("/{id}/link");
    request(
        &relay,
        &endpoint,
        &Host::new().link(&relay, id, challenge),
        400,
    )
    .await;
    request(
        &relay,
        &endpoint,
        &host.link(&relay, id, &json!("wrong")),
        400,
    )
    .await;
    let signed = host.link(&relay, id, challenge);
    let result = request(&relay, &endpoint, &signed, 200).await;
    assert_eq!(result["email"], "v***@example.org");
    assert!(result["token"].is_string());
    let _live = relay.host(&result).await;
    assert_eq!(
        owner.refresh(&relay).await["environments"][0]["online"],
        true
    );
    assert_eq!(poll(&relay, &host, id).await["status"], "linked");
    assert!(poll(&relay, &host, id).await["challenge"].is_null());
    assert!(list(&relay, &owner).await.is_empty());
    request(&relay, &endpoint, &host.link(&relay, id, challenge), 409).await;
    assert_eq!(
        relay.login("a", "a").await["machine_id"],
        result["machine_id"]
    );

    for file in std::fs::read_dir(dir.path()).unwrap().flatten() {
        let bytes = std::fs::read(file.path()).unwrap();
        for secret in [
            ADDRESS,
            "VERIFIED-1@example.org",
            challenge.as_str().unwrap(),
            result["token"].as_str().unwrap(),
            &"a".repeat(64),
        ] {
            assert!(!bytes
                .windows(secret.len())
                .any(|window| window == secret.as_bytes()));
        }
    }
}

#[tokio::test]
async fn retrying_a_signed_proof_after_restart_or_for_a_different_recipient_cannot_redeem_approval()
{
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let host = Host::new();
    let owner = account(&relay, "a").await;
    let first = request(&relay, "", &host.create(&relay, ADDRESS), 200).await;
    let id = first["requestId"].as_str().unwrap();
    let wrong = Host::new();
    request(
        &relay,
        &format!("/{id}/poll"),
        &wrong.proof(&relay, id, "poll"),
        400,
    )
    .await;
    request(
        &relay,
        &format!("/{id}/poll"),
        &host.proof(&relay, id, "cancel"),
        400,
    )
    .await;
    let mut stale = host.claims(&relay, json!({"requestId":id,"action":"poll"}));
    stale["exp"] = json!(1);
    request(&relay, &format!("/{id}/poll"), &host.sign(&stale), 400).await;
    let mut foreign = host.claims(&relay, json!({"requestId":id,"action":"poll"}));
    foreign["aud"] = json!("https://foreign.example.org");
    request(&relay, &format!("/{id}/poll"), &host.sign(&foreign), 400).await;
    decide(&relay, &owner, id, Some(&host.thumbprint()), 200).await;
    let approved = poll(&relay, &host, id).await;
    assert!(approved["challenge"].is_string());
    let next = request(
        &relay,
        "",
        &host.create(&relay, "verified-2@example.org"),
        200,
    )
    .await;
    assert_ne!(next["requestId"], id);
    assert_eq!(poll(&relay, &host, id).await["status"], "cancelled");
    request(
        &relay,
        &format!("/{id}/link"),
        &host.link(&relay, id, &approved["challenge"]),
        409,
    )
    .await;
    let new_id = next["requestId"].as_str().unwrap();
    drop(relay);
    let relay = Server::start(&auth, dir.path()).await;
    let b = account(&relay, "b").await;
    assert_eq!(list(&relay, &b).await[0]["requestId"], new_id);
    decide(&relay, &b, new_id, Some(&host.thumbprint()), 200).await;
    let revoked = decide(&relay, &b, new_id, None, 200).await;
    assert_eq!(revoked["status"], "rejected");
    assert_eq!(poll(&relay, &host, new_id).await["status"], "rejected");
    let current = request(&relay, "", &host.create(&relay, ADDRESS), 200).await;
    let current_id = current["requestId"].as_str().unwrap();
    let cancel = host.proof(&relay, current_id, "cancel");
    let cancelled = request(&relay, &format!("/{current_id}/cancel"), &cancel, 200).await;
    assert_eq!(cancelled["status"], "cancelled");
}

#[tokio::test]
async fn a_recipient_accepts_at_most_ten_pending_requests_and_the_server_throttles_creation() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    for i in 0..21 {
        let address = if i <= 10 {
            ADDRESS.to_string()
        } else {
            format!("n{i}@example.org")
        };
        let status = if i == 10 || i == 20 { 429 } else { 200 };
        request(&relay, "", &Host::new().create(&relay, &address), status).await;
    }
    let owner = account(&relay, "a").await;
    assert_eq!(list(&relay, &owner).await.len(), 10);
}

async fn snapshot(dir: &std::path::Path, stage: &str, expected: (i64, i64, i64)) {
    let (mut copy, bytes) = crate::support::process::snapshot_copy(dir, stage).await;
    let totals: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM host_requests), (SELECT count(*) FROM host_request_proofs),
        (SELECT count(*) FROM environments)",
    )
    .fetch_one(&mut copy)
    .await
    .unwrap();
    eprintln!("{stage}: {bytes} bytes, (requests, proofs, environments) = {totals:?}");
    assert_eq!(totals, expected);
}

#[tokio::test]
async fn a_crash_does_not_revive_spent_proofs_and_a_failed_link_keeps_its_approval() {
    use crate::support::process::{free_origin, start};
    use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};

    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let origin = free_origin().await;
    let relay = Server::external(origin.clone(), auth.http.clone());
    let first = start(&auth.url, &origin, dir.path(), &auth.http).await;
    snapshot(dir.path(), "empty", (0, 0, 0)).await;
    let host = Host::new();
    let create = host.create(&relay, ADDRESS);
    let opened = request(&relay, "", &create, 200).await;
    let id = opened["requestId"].as_str().unwrap();
    let owner = account(&relay, "a").await;
    decide(&relay, &owner, id, Some(&host.thumbprint()), 200).await;
    let approved = poll(&relay, &host, id).await;
    snapshot(dir.path(), "approved", (1, 2, 0)).await;
    drop(first);
    let _second = start(&auth.url, &origin, dir.path(), &auth.http).await;
    request(&relay, "", &create, 400).await;
    let options = SqliteConnectOptions::new().filename(dir.path().join("relay.sqlite3"));
    let mut db = SqliteConnection::connect_with(&options).await.unwrap();
    sqlx::query(
        "CREATE TRIGGER fail_link BEFORE INSERT ON environments
        BEGIN SELECT RAISE(ABORT, 'failed during enrollment'); END",
    )
    .execute(&mut db)
    .await
    .unwrap();
    let link = format!("/{id}/link");
    let proof = host.link(&relay, id, &approved["challenge"]);
    request(&relay, &link, &proof, 500).await;
    request(&relay, &link, &proof, 400).await;
    snapshot(dir.path(), "rolled-back", (1, 3, 0)).await;
    sqlx::query("DROP TRIGGER fail_link")
        .execute(&mut db)
        .await
        .unwrap();
    let signed = host.link(&relay, id, &approved["challenge"]);
    let bound = request(&relay, &link, &signed, 200).await;
    let _socket = relay.host(&bound).await;
    snapshot(dir.path(), "linked", (1, 4, 1)).await;
}

#[tokio::test]
async fn expired_approvals_and_link_challenges_cannot_be_spent_or_renewed_by_replay() {
    use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let owner = account(&relay, "a").await;
    let host = Host::new();
    let opened = request(&relay, "", &host.create(&relay, ADDRESS), 200).await;
    let id = opened["requestId"].as_str().unwrap();
    decide(&relay, &owner, id, Some(&host.thumbprint()), 200).await;
    let approved = poll(&relay, &host, id).await;
    let options = SqliteConnectOptions::new().filename(dir.path().join("relay.sqlite3"));
    let mut db = SqliteConnection::connect_with(&options).await.unwrap();
    sqlx::query("UPDATE host_requests SET challenge_until=unixepoch()-1")
        .execute(&mut db)
        .await
        .unwrap();
    let link = format!("/{id}/link");
    request(
        &relay,
        &link,
        &host.link(&relay, id, &approved["challenge"]),
        400,
    )
    .await;
    let fresh = poll(&relay, &host, id).await;
    assert_ne!(fresh["challenge"], approved["challenge"]);
    sqlx::query("UPDATE host_requests SET expires_at=unixepoch()-1")
        .execute(&mut db)
        .await
        .unwrap();
    request(
        &relay,
        &link,
        &host.link(&relay, id, &fresh["challenge"]),
        409,
    )
    .await;
    assert_eq!(poll(&relay, &host, id).await["status"], "expired");
    assert!(list(&relay, &owner).await.is_empty());
    let next = request(&relay, "", &host.create(&relay, ADDRESS), 200).await;
    assert_ne!(next["requestId"], id);
}
