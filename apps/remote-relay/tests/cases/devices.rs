//! Browser login sessions are account-owned, independent of host credentials and paired phones.

use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::tempdir;

use crate::support::{
    cloud::{body, login, otp_host, verify, Browser},
    Server,
};

async fn sign_in(relay: &Server, account: &str, agent: &str) -> Browser {
    let pending = Browser::start(relay).await;
    Browser::issued(
        pending
            .post(relay, "login", login(account))
            .header("user-agent", agent)
            .send()
            .await
            .unwrap(),
    )
    .await
}

fn current_id(browser: &Browser) -> &str {
    browser.data["devices"][0]["id"]
        .as_str()
        .expect("each successful login must expose a fresh display id")
}

fn target(browser: &Browser) -> String {
    format!("devices/{}/logout", current_id(browser))
}

#[tokio::test]
async fn only_verified_sessions_of_the_same_account_are_listed_and_no_credential_is_an_id() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let machine = relay.login("a", "1").await;
    let first = sign_in(
        &relay,
        "a",
        "Mozilla/5.0 (Macintosh; Intel Mac OS X) Version/19.1 Safari/605.1 private-model",
    )
    .await;
    let second = sign_in(
        &relay,
        "verified-1",
        "Mozilla/5.0 (Android 14) Chrome/139.0 Mobile Safari/537.36",
    )
    .await;
    let other = sign_in(&relay, "b", "private-unrecognized-browser").await;
    assert_eq!(Browser::start(&relay).await.data["devices"], json!([]));
    let refreshed = first.refresh(&relay).await;
    let rows = refreshed["devices"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], "Safari · macOS");
    assert_eq!(rows[1]["name"], "Chrome · Android");
    assert_eq!(rows[0]["current"], true);
    assert_eq!(rows[1]["current"], false);
    assert_eq!(rows[0]["id"], current_id(&first));
    assert_eq!(rows[1]["id"], current_id(&second));
    assert_ne!(current_id(&first), current_id(&second));
    assert_eq!(second.data["devices"][0]["current"], true);
    assert_eq!(other.data["devices"].as_array().unwrap().len(), 1);
    for (row, browser) in rows.iter().zip([&first, &second]) {
        assert_eq!(row.as_object().unwrap().len(), 5);
        assert_eq!(row["expires_at_ms"], browser.data["expires_at_ms"]);
        assert_eq!(
            row["expires_at_ms"].as_u64().unwrap() - row["issued_at_ms"].as_u64().unwrap(),
            900_000
        );
        let id = current_id(browser);
        assert_eq!(id.len(), 32);
        assert!(id
            .bytes()
            .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase()));
        let token = browser.cookie.split_once('=').unwrap().1;
        let exposed = refreshed["devices"].to_string();
        for hidden in [
            token,
            &browser.csrf,
            &hex::encode(Sha256::digest(token)),
            machine["token"].as_str().unwrap(),
            machine["machine_id"].as_str().unwrap(),
            current_id(&other),
        ] {
            assert!(!exposed.contains(hidden));
        }
    }
}

#[tokio::test]
async fn remote_logout_requires_the_actors_own_csrf_and_cannot_remove_a_different_account_or_self()
{
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let actor = sign_in(&relay, "a", "Chrome/138").await;
    let sibling = sign_in(&relay, "a", "Firefox/138").await;
    let other = sign_in(&relay, "b", "Firefox/138").await;
    let path = target(&sibling);
    let endpoint = format!("{}/api/cloud/{path}", relay.url);
    let request = || {
        relay
            .http
            .post(&endpoint)
            .header("cookie", &actor.cookie)
            .json(&json!({}))
    };
    for req in [
        request().header("x-queryone-csrf", &actor.csrf),
        request().header("origin", &relay.url),
        request()
            .header("origin", &relay.url)
            .header("x-queryone-csrf", &sibling.csrf),
        request()
            .header("origin", "https://other.example.org")
            .header("x-queryone-csrf", &actor.csrf),
        request()
            .header("origin", &relay.url)
            .header("x-queryone-csrf", &actor.csrf)
            .header("sec-fetch-site", "cross-site"),
        request()
            .header("origin", &relay.url)
            .header("x-queryone-csrf", &actor.csrf)
            .header("x-queryone-csrf", &actor.csrf),
    ] {
        body(req.send().await.unwrap(), 403).await;
    }
    Browser::start(&relay)
        .await
        .action(&relay, &path, json!({}), 401)
        .await;
    actor.action(&relay, &target(&actor), json!({}), 409).await;
    let denied = other.action(&relay, &path, json!({}), 404).await;
    let absent = other
        .action(&relay, "devices/unknown/logout", json!({}), 404)
        .await;
    assert_eq!(denied, absent);
    assert_eq!(
        actor.refresh(&relay).await["devices"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(sibling.refresh(&relay).await["user"], actor.data["user"]);
}

#[tokio::test]
async fn one_remote_logout_wins_and_stale_display_ids_cannot_end_a_replacement_login() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let host = relay.login("a", "1").await;
    let actor = sign_in(&relay, "a", "Chrome/138").await;
    let sibling = sign_in(&relay, "a", "Chrome/138").await;
    let path = target(&sibling);
    let remove = || actor.post(&relay, &path, json!({})).send();
    let (first, second) = tokio::join!(remove(), remove());
    let mut codes = [first.unwrap(), second.unwrap()].map(|response| {
        assert!(!response.headers().contains_key("set-cookie"));
        response.status().as_u16()
    });
    codes.sort();
    assert_eq!(codes, [204, 404]);
    let remaining = actor.refresh(&relay).await;
    assert_eq!(remaining["devices"], actor.data["devices"]);
    assert_eq!(remaining["csrf_token"], actor.csrf);
    assert!(sibling.refresh(&relay).await["user"].is_null());
    sibling
        .action(&relay, &target(&actor), json!({}), 403)
        .await;
    let replacement = sign_in(&relay, "a", "Chrome/138").await;
    assert_ne!(current_id(&replacement), current_id(&sibling));
    actor.action(&relay, &path, json!({}), 404).await;
    assert_eq!(
        replacement
            .post(&relay, "logout", json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    assert_eq!(
        actor.refresh(&relay).await["devices"],
        actor.data["devices"]
    );
    assert_eq!(
        relay.list(host["token"].as_str().unwrap()).await.status(),
        200
    );
}

#[tokio::test]
async fn only_completed_two_factor_logins_are_visible_and_remote_logout_cancels_pending_reverification(
) {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let host = otp_host(&relay, "1").await;
    let current = Browser::start(&relay).await;
    let challenge = current.action(&relay, "login", login("two"), 202).await;
    let current = current
        .success(&relay, "login/2fa", verify(&challenge))
        .await;
    let second = Browser::start(&relay).await;
    let challenge = second.action(&relay, "login", login("two"), 202).await;
    assert_eq!(
        current.refresh(&relay).await["devices"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let second = second
        .success(&relay, "login/2fa", verify(&challenge))
        .await;
    assert_eq!(second.data["devices"].as_array().unwrap().len(), 2);
    let path = format!(
        "environments/{}/unlink",
        host["machine_id"].as_str().unwrap()
    );
    let pending = second
        .action(&relay, &path, json!({"password":"queryone-password"}), 202)
        .await;
    let response = current
        .post(&relay, &target(&second), json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 204);
    second
        .action(&relay, &format!("{path}/2fa"), verify(&pending), 403)
        .await;
    assert_eq!(
        relay.list(host["token"].as_str().unwrap()).await.status(),
        200
    );
}

#[tokio::test]
async fn two_browsers_cannot_both_log_each_other_out_using_a_stale_authorization() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let a = sign_in(&relay, "a", "Chrome/138").await;
    let b = sign_in(&relay, "a", "Firefox/138").await;
    let (left, right) = tokio::join!(
        a.post(&relay, &target(&b), json!({})).send(),
        b.post(&relay, &target(&a), json!({})).send(),
    );
    let mut status = [
        left.unwrap().status().as_u16(),
        right.unwrap().status().as_u16(),
    ];
    status.sort();
    assert_eq!(status, [204, 403]);
    let (a, b) = tokio::join!(a.refresh(&relay), b.refresh(&relay));
    assert_ne!(a["user"].is_null(), b["user"].is_null());
    let survivor = if a["user"].is_null() { b } else { a };
    assert_eq!(survivor["devices"].as_array().unwrap().len(), 1);
    assert_eq!(survivor["devices"][0]["current"], true);
}

#[tokio::test]
async fn account_reverification_rotates_the_display_id_and_invalidates_every_old_handle() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let host = relay.login("a", "1").await;
    let owner = sign_in(&relay, "a", "Chrome/138").await;
    let second = sign_in(&relay, "a", "Safari/608").await;
    let path = format!(
        "environments/{}/unlink",
        host["machine_id"].as_str().unwrap()
    );
    let fresh = second
        .success(&relay, &path, json!({"password":"queryone-password"}))
        .await;
    assert_ne!(current_id(&fresh), current_id(&second));
    let snapshot = owner.refresh(&relay).await;
    assert_eq!(snapshot["devices"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["devices"][1]["id"], current_id(&fresh));
    owner.action(&relay, &target(&second), json!({}), 404).await;
    second.action(&relay, &target(&owner), json!({}), 403).await;
    assert_eq!(fresh.refresh(&relay).await["user"], owner.data["user"]);
}
