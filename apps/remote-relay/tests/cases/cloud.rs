//! Account sessions may discover and unlink their own computers without becoming phone sessions.
use futures_util::StreamExt;
use serde_json::json;
use tempfile::tempdir;
use tokio::time::{timeout, Duration};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};

use crate::support::{read, Server};

use crate::support::cloud::{body, login, otp_host, verify, Browser};

#[tokio::test]
async fn a_tls_terminating_proxy_receives_a_secure_host_only_cookie() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::behind_tls_proxy(&auth, dir.path()).await;
    let response = relay
        .http
        .get(format!("{}/api/cloud/session", relay.url))
        .header("host", "relay.example.org")
        .header("x-forwarded-proto", "http")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let cookie = response.headers()["set-cookie"].to_str().unwrap();
    assert!(
        cookie.starts_with("__Host-") && cookie.contains("Secure") && !cookie.contains("Domain=")
    );
    Browser::issued(response).await;
}

#[tokio::test]
async fn only_a_same_origin_browser_with_the_current_cookie_and_csrf_can_log_in_or_manage_a_session(
) {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let anon = Browser::start(&relay).await;
    let endpoint = format!("{}/api/cloud/login", relay.url);
    for request in [
        relay
            .http
            .post(&endpoint)
            .header("cookie", &anon.cookie)
            .header("x-queryone-csrf", &anon.csrf),
        relay
            .http
            .post(&endpoint)
            .header("origin", &relay.url)
            .header("cookie", &anon.cookie),
        relay
            .http
            .post(&endpoint)
            .header("origin", &relay.url)
            .header("x-queryone-csrf", &anon.csrf),
        relay
            .http
            .post(&endpoint)
            .header("origin", "https://bad.example.org")
            .header("cookie", &anon.cookie)
            .header("x-queryone-csrf", &anon.csrf),
        relay
            .http
            .post(&endpoint)
            .header("origin", &relay.url)
            .header("cookie", &anon.cookie)
            .header("x-queryone-csrf", "forged"),
    ] {
        body(request.json(&login("a")).send().await.unwrap(), 403).await;
    }
    let machine = relay.login("a", "1").await;
    let other = relay.login("b", "2").await;
    let browser = anon.success(&relay, "login", login("a")).await;
    assert_eq!(
        browser.data["user"],
        json!({"email":"verified-1@example.org"})
    );
    assert_eq!(browser.data["environments"].as_array().unwrap().len(), 1);
    assert_eq!(browser.data["environments"][0]["id"], machine["machine_id"]);
    for value in [&machine["token"], &other["machine_id"]] {
        assert!(!browser.data.to_string().contains(value.as_str().unwrap()));
    }
    let _host = relay.host(&machine).await;
    let current = browser.refresh(&relay).await;
    assert_eq!(current["environments"][0]["online"], true);
    assert_eq!(current["csrf_token"], browser.csrf);
    anon.action(&relay, "login", login("a"), 403).await;
    let denied = anon
        .post(&relay, "logout", json!({}))
        .bearer_auth(machine["token"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    body(denied, 403).await;
    let logout = browser
        .post(&relay, "logout", json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(logout.status(), 204);
    assert!(logout.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .contains("Max-Age=0"));
    assert!(browser.refresh(&relay).await["user"].is_null());
    browser.action(&relay, "logout", json!({}), 403).await;
    assert_eq!(
        relay
            .list(machine["token"].as_str().unwrap())
            .await
            .status(),
        200
    );
}

#[tokio::test]
async fn remote_unlink_reauthenticates_the_owner_closes_all_channels_and_retires_the_machine_id() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let a = relay.login("a", "1").await;
    let sibling = relay.login("a", "2").await;
    let other = relay.login("b", "3").await;
    let id = a["machine_id"].as_str().unwrap();
    let path = format!("environments/{id}/unlink");
    let password = json!({"password":"queryone-password"});
    let mut host = relay.host(&a).await;
    let mut req = format!("{}/m/{id}/ws", relay.url.replace("http://", "ws://"))
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("origin", relay.url.parse().unwrap());
    let (mut phone, _) = connect_async(req.clone()).await.unwrap();
    assert_eq!(read(&mut host).await["type"], "ws_open");
    let (mut second, _) = connect_async(req).await.unwrap();
    assert_eq!(read(&mut host).await["type"], "ws_open");
    let anon = Browser::start(&relay).await;
    let machine_only = anon
        .post(&relay, &path, password.clone())
        .bearer_auth(sibling["token"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    body(machine_only, 401).await;
    let stranger = anon.success(&relay, "login", login("b")).await;
    stranger.action(&relay, &path, password.clone(), 404).await;
    let owner = Browser::start(&relay)
        .await
        .success(&relay, "login", login("a"))
        .await;
    owner
        .action(&relay, &path, json!({"password":"incorrect"}), 401)
        .await;
    assert_eq!(
        owner.refresh(&relay).await["environments"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let result = owner.success(&relay, &path, password.clone()).await;
    assert_eq!(result.data["environments"].as_array().unwrap().len(), 1);
    assert_eq!(result.data["environments"][0]["id"], sibling["machine_id"]);
    let Some(Ok(Message::Close(Some(close)))) =
        timeout(Duration::from_secs(2), host.next()).await.unwrap()
    else {
        panic!("missing host close")
    };
    assert_eq!(u16::from(close.code), 4403);
    for client in [&mut phone, &mut second] {
        let Some(Ok(Message::Close(Some(close)))) = timeout(Duration::from_secs(2), client.next())
            .await
            .unwrap()
        else {
            panic!("each browser needs an explicit permanent removal signal")
        };
        assert_eq!(u16::from(close.code), 4403);
    }
    assert_eq!(relay.list(a["token"].as_str().unwrap()).await.status(), 401);
    assert_eq!(
        relay.list(other["token"].as_str().unwrap()).await.status(),
        200
    );
    owner.action(&relay, &path, password.clone(), 403).await;
    result.action(&relay, &path, password, 404).await;
    assert_ne!(relay.login("a", "1").await["machine_id"], a["machine_id"]);
}

#[tokio::test]
async fn otp_is_single_use_scoped_to_the_browser_action_and_exact_host_binding() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let a = otp_host(&relay, "1").await;
    let sibling = otp_host(&relay, "2").await;
    let anon = Browser::start(&relay).await;
    let challenge = anon.action(&relay, "login", login("two"), 202).await;
    assert_eq!(challenge["requires_2fa"], true);
    assert_eq!(challenge["user_email_masked"], "t***@example.org");
    let second = Browser::start(&relay).await;
    second
        .action(&relay, "login/2fa", verify(&challenge), 410)
        .await;
    let mut invalid = verify(&challenge);
    invalid["totp_code"] = json!("111111");
    anon.action(&relay, "login/2fa", invalid, 401).await;
    let owner = anon.success(&relay, "login/2fa", verify(&challenge)).await;
    assert_eq!(owner.data["user"]["email"], "verified-3@example.org");
    anon.action(&relay, "login/2fa", verify(&challenge), 403)
        .await;
    let path = format!("environments/{}/unlink", a["machine_id"].as_str().unwrap());
    let otp = format!("{path}/2fa");
    let pass = json!({"password":"queryone-password"});
    let first = owner.action(&relay, &path, pass.clone(), 202).await;
    let other = format!(
        "environments/{}/unlink/2fa",
        sibling["machine_id"].as_str().unwrap()
    );
    owner.action(&relay, &other, verify(&first), 410).await;
    let replacement = otp_host(&relay, "1").await;
    owner.action(&relay, &otp, verify(&first), 409).await;
    assert_eq!(
        relay
            .list(replacement["token"].as_str().unwrap())
            .await
            .status(),
        200
    );
    let second = owner.action(&relay, &path, pass, 202).await;
    let updated = owner.success(&relay, &otp, verify(&second)).await;
    assert_eq!(updated.data["environments"].as_array().unwrap().len(), 1);
    assert_eq!(updated.data["environments"][0]["id"], sibling["machine_id"]);
    updated.action(&relay, &otp, verify(&second), 410).await;
}

async fn rejected_handshake(relay: &Server, token: &str, expected_revocation: bool) {
    let mut request = format!("{}/tunnel/connect", relay.url.replace("http://", "ws://"))
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let Err(tokio_tungstenite::tungstenite::Error::Http(response)) = connect_async(request).await
    else {
        panic!("unauthorized tunnel was not rejected before upgrade")
    };
    assert_eq!(response.status(), 401);
    assert_eq!(
        response
            .headers()
            .get("x-queryone-tunnel-revoked")
            .map(|value| value.to_str().unwrap()),
        expected_revocation.then_some("1")
    );
}

#[tokio::test]
async fn offline_host_can_distinguish_owner_removal_from_ordinary_auth_failure_after_restart() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let first = relay.login("a", "1").await;
    let bound = relay.login("a", "1").await;
    let other = relay.login("a", "2").await;
    assert_eq!(
        relay
            .logout(other["token"].as_str().unwrap())
            .await
            .status(),
        204
    );
    let owner = Browser::start(&relay)
        .await
        .success(&relay, "login", login("a"))
        .await;
    let path = format!(
        "environments/{}/unlink",
        bound["machine_id"].as_str().unwrap()
    );
    let owner = owner
        .success(&relay, &path, json!({"password":"queryone-password"}))
        .await;
    drop(relay);

    let relay = Server::start(&auth, dir.path()).await;
    for token in [
        "unknown",
        first["token"].as_str().unwrap(),
        other["token"].as_str().unwrap(),
    ] {
        rejected_handshake(&relay, token, false).await;
    }
    rejected_handshake(&relay, bound["token"].as_str().unwrap(), true).await;
    let renewed = relay.login("a", "1").await;
    assert_ne!(renewed["machine_id"], bound["machine_id"]);
    let _host = relay.host(&renewed).await;
    rejected_handshake(&relay, bound["token"].as_str().unwrap(), true).await;
    // Authenticated browser sessions now persist across relay restarts without 15-minute expiry.
    assert_eq!(
        owner.refresh(&relay).await["user"],
        json!({"email":"verified-1@example.org"})
    );
}
