//! QueryOne accounts authorize durable, independently revocable environment links.
use crate::support;

use axum::http::StatusCode;
use futures_util::StreamExt;
use serde_json::{json, Value};
use support::Server;
use tempfile::tempdir;
use tokio::time::{timeout, Duration};
use tokio_tungstenite::tungstenite::Message;

#[tokio::test]
async fn only_explicit_trusted_origins_can_receive_credentials() {
    let dir = tempdir().unwrap();
    for bad in [
        "",
        "http://example.com",
        "https://user:pass@example.com",
        "https://example.com/auth",
        "https://example.com?secret=yes",
        "https://example.com/#secret",
        "file:///tmp",
    ] {
        assert!(
            queryone_remote_relay::router("https://relay.example.org", bad, dir.path())
                .await
                .is_err(),
            "{bad}"
        );
        assert!(
            queryone_remote_relay::router(bad, "https://auth.example.org", dir.path())
                .await
                .is_err(),
            "{bad}"
        );
    }
}

#[tokio::test]
async fn the_account_comes_from_queryone_and_tokens_never_leave_the_identity_boundary() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let login = relay.login("a", "1").await;
    assert_eq!(login["email"], "verified-1@example.org");
    assert!(!login.to_string().contains("private-"));
    let id = login["machine_id"].as_str().unwrap();
    assert_eq!(login["url"], format!("{}/m/{id}", relay.url));
    let list = relay.list(login["token"].as_str().unwrap()).await;
    assert_eq!(list.headers()["cache-control"], "no-store");
    assert_eq!(
        list.json::<Value>().await.unwrap(),
        json!({"environments":[{"id":id,"name":"Host 1","online":false,"url":login["url"],"activity":super::activity::idle()}]})
    );
    for (email, password) in [("a", "invalid"), ("malformed", "queryone-password")] {
        let response = relay.http.post(format!("{}/auth/device-login",relay.url))
            .json(&json!({"email":format!("{email}@example.org"),"password":password,"client_key":"2".repeat(64),"machine_name":"other","user":{"id":5}}))
            .send().await.unwrap();
        assert!(!response.status().is_success());
        assert!(!response.text().await.unwrap().contains("queryone-password"));
    }
    assert_eq!(
        relay.list("private-access").await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(relay.list(id).await.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn two_factor_challenges_are_bound_to_the_requesting_machine_and_spent_once() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let challenge = relay.login("two", "1").await;
    assert_eq!(challenge["requires_2fa"], true);
    assert_eq!(challenge["user_email_masked"], "t***@example.org");
    assert!(challenge.get("token").is_none());
    let complete = |key: &str, code: &str| {
        relay.http.post(format!("{}/auth/device-login/2fa",relay.url))
        .json(&json!({"client_key":key.repeat(64),"machine_name":"host","totp_code":code,"temp_token":challenge["temp_token"]})).send()
    };
    assert_eq!(
        complete("2", "123456").await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(!complete("1", "654321").await.unwrap().status().is_success());
    let bound = complete("1", "123456")
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(bound["email"], "verified-3@example.org");
    assert!(bound["token"].is_string());
    assert_eq!(
        complete("1", "123456").await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn account_changes_rotate_access_and_the_old_connection_cannot_drop_its_replacement() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let a = relay.login("a", "1").await;
    let other = relay.login("a", "2").await;
    let b = relay.login("b", "3").await;
    let token = a["token"].as_str().unwrap();
    let mut first = relay.host(&a).await;
    let mut replacement = relay.host(&a).await;
    let Some(Ok(Message::Close(Some(close)))) =
        timeout(Duration::from_secs(2), first.next()).await.unwrap()
    else {
        panic!("superseded host did not receive Close")
    };
    assert_eq!(u16::from(close.code), 4001);
    let list = relay.list(token).await.json::<Value>().await.unwrap();
    let rows = list["environments"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .contains(&json!({"id":a["machine_id"],"name":"示例设备","online":true,"url":a["url"],"activity":super::activity::idle()})));
    assert!(!list.to_string().contains(b["machine_id"].as_str().unwrap()));
    let updated = relay.login("a", "1").await;
    assert_eq!(updated["machine_id"], a["machine_id"]);
    assert_ne!(updated["token"], a["token"]);
    assert_eq!(relay.list(token).await.status(), StatusCode::UNAUTHORIZED);
    assert!(matches!(
        timeout(Duration::from_secs(2), replacement.next())
            .await
            .unwrap(),
        Some(Ok(Message::Close(_)))
    ));
    let moved = relay.login("b", "1").await;
    assert_ne!(moved["machine_id"], a["machine_id"]);
    assert_eq!(
        relay
            .list(updated["token"].as_str().unwrap())
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let list = relay
        .list(other["token"].as_str().unwrap())
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(list["environments"].as_array().unwrap().len(), 1);
    assert_eq!(list["environments"][0]["id"], other["machine_id"]);
    assert!(relay
        .logout(moved["token"].as_str().unwrap())
        .await
        .status()
        .is_success());
    assert_eq!(
        relay.list(moved["token"].as_str().unwrap()).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        relay
            .list(b["token"].as_str().unwrap())
            .await
            .json::<Value>()
            .await
            .unwrap()["environments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn restarting_forgets_network_sessions_but_keeps_credentials_and_stable_ids() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let a = relay.login("a", "1").await;
    let mut host = relay.host(&a).await;
    support::send(&mut host, json!({"type":"ws_close","id":"gone"})).await;
    drop(host);
    drop(relay);
    let relay = Server::start(&auth, dir.path()).await;
    let list = relay
        .list(a["token"].as_str().unwrap())
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(list["environments"][0]["online"], false);
    assert_eq!(list["environments"][0]["id"], a["machine_id"]);
    assert_eq!(relay.login("a", "1").await["machine_id"], a["machine_id"]);
    for file in std::fs::read_dir(dir.path()).unwrap().flatten() {
        let bytes = std::fs::read(file.path()).unwrap();
        for secret in [
            "queryone-password",
            "private-access",
            "private-refresh",
            a["token"].as_str().unwrap(),
            &"1".repeat(64),
        ] {
            assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
        }
    }
}

#[tokio::test]
async fn excessive_login_attempts_return_retry_after_even_if_the_client_forwards_a_new_address() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    for i in 0..21 {
        let response = relay.http.post(format!("{}/auth/device-login",relay.url))
            .header("x-forwarded-for",format!("192.0.2.{i}"))
            .json(&json!({"email":"a@example.org","password":"invalid","client_key":"a".repeat(64),"machine_name":"X"}))
            .send().await.unwrap();
        if i == 20 {
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            assert!(response.headers().contains_key("retry-after"));
        } else {
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
    }
}

#[tokio::test]
async fn changing_the_identity_authority_invalidates_bearers_from_the_previous_authority() {
    let old_issuer = Server::identity().await;
    let new_issuer = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&old_issuer, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let token = bound["token"].as_str().unwrap();
    drop(relay);

    let relay = Server::start(&new_issuer, dir.path()).await;
    assert_eq!(relay.list(token).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(relay.logout(token).await.status(), StatusCode::UNAUTHORIZED);
    let current = relay.login("a", "1").await;
    assert_ne!(current["machine_id"], bound["machine_id"]);
}

#[tokio::test]
async fn a_failed_rebind_rolls_back_revocation_and_leaves_the_live_host_in_charge() {
    use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};

    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let token = bound["token"].as_str().unwrap();
    let mut host = relay.host(&bound).await;
    let options = SqliteConnectOptions::new().filename(dir.path().join("relay.sqlite3"));
    let mut db = SqliteConnection::connect_with(&options).await.unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_rebind BEFORE INSERT ON environments
            BEGIN SELECT RAISE(ABORT, 'failed after previous link was revoked'); END",
    )
    .execute(&mut db)
    .await
    .unwrap();
    let failure = relay
        .http
        .post(format!("{}/auth/device-login", relay.url))
        .json(&json!({
            "email":"b@example.org","password":"queryone-password",
            "client_key":"1".repeat(64),"machine_name":"other"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(failure.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!failure.text().await.unwrap().contains("previous link"));
    let list = relay.list(token).await.json::<Value>().await.unwrap();
    assert_eq!(list["environments"][0]["id"], bound["machine_id"]);
    assert_eq!(list["environments"][0]["online"], true);
    assert!(timeout(Duration::from_millis(100), host.next())
        .await
        .is_err());
    sqlx::query("DROP TRIGGER reject_rebind")
        .execute(&mut db)
        .await
        .unwrap();
    assert_ne!(
        relay.login("b", "1").await["machine_id"],
        bound["machine_id"]
    );
    assert_eq!(relay.list(token).await.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn concurrent_login_for_the_same_host_keeps_one_stable_id_and_one_live_credential() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let (first, second) = tokio::join!(relay.login("a", "1"), relay.login("a", "1"));
    assert_eq!(first["machine_id"], second["machine_id"]);
    assert_ne!(first["token"], second["token"]);
    let mut status = [
        relay.list(first["token"].as_str().unwrap()).await.status(),
        relay.list(second["token"].as_str().unwrap()).await.status(),
    ];
    status.sort();
    assert_eq!(status, [StatusCode::OK, StatusCode::UNAUTHORIZED]);
}
