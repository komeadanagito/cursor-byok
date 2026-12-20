//! Exercises crash recovery and process ownership on a real isolated SQLite database.
use crate::support::Server;
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use std::time::Duration;
use tempfile::tempdir;

use crate::support::process::{command, free_origin, start};

#[tokio::test]
async fn a_new_process_recovers_committed_links_after_a_crash_but_not_after_logout() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let url = free_origin().await;
    let first = start(&auth.url, &url, dir.path(), &client).await;
    let reply = client
        .post(format!("{url}/auth/device-login"))
        .json(&json!({
            "email": "a@example.org", "password": "queryone-password",
            "client_key": "e".repeat(64), "machine_name": "QueryOne"
        }))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let token = reply["token"].as_str().unwrap();
    let simultaneous = command(&auth.url, &free_origin().await, dir.path())
        .output()
        .unwrap();
    assert!(!simultaneous.status.success());
    assert!(String::from_utf8_lossy(&simultaneous.stderr).contains("already in use"));
    drop(first);
    let second = start(&auth.url, &url, dir.path(), &client).await;
    let catalog = || {
        client
            .get(format!("{url}/api/environments"))
            .bearer_auth(token)
            .send()
    };
    let list = catalog().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(list["environments"][0]["id"], reply["machine_id"]);
    assert_eq!(list["environments"][0]["online"], false);
    assert!(client
        .post(format!("{url}/auth/device-logout"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    drop(second);
    let _third = start(&auth.url, &url, dir.path(), &client).await;
    assert_eq!(catalog().await.unwrap().status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn starting_without_an_explicit_login_origin_fails_closed() {
    let dir = tempdir().unwrap();
    let result = command("unused", "http://127.0.0.1:0", dir.path())
        .env_remove("QUERYONE_RELAY_AUTH_URL")
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("QUERYONE_RELAY_AUTH_URL"));
}
