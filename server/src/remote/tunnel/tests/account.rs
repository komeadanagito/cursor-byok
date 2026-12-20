//! Verifies origin and credential handling across concurrent sign-in, 2FA and sign-out.
use std::sync::atomic::{AtomicBool, Ordering};

use crate::remote::{
    tunnel::{http::parse_login_response, login, validate_server_url},
    DeviceLoginResult,
};

use super::*;

fn login_response() -> Json<Value> {
    Json(json!({"machine_id":"test", "token":"private-token", "email":"demo@example.test"}))
}

async fn challenge() -> Json<Value> {
    Json(json!({
        "requires_2fa":true,
        "temp_token":"private-token",
        "user_email_masked":"d***@example.test"
    }))
}

async fn request_challenge(remote: &RemoteControl, relay: &str) -> String {
    let DeviceLoginResult::Requires2fa { temp_token, .. } = remote
        .web_tunnel_login(relay.into(), "demo@example.test".into(), "fake".into())
        .await
        .unwrap()
    else {
        panic!("missing second factor")
    };
    assert_ne!(temp_token, "private-token");
    temp_token
}

#[test]
fn relay_credentials_only_go_to_secure_origins_or_loopback() {
    for input in [
        "http://relay.example.test",
        "https://user:private@relay.example.test",
        "https://relay.example.test/path",
        "https://relay.example.test/?token=private",
        "https://relay.example.test/#private",
        "http://127.0.0.1.example.test",
        "http://[::2]:3310",
        "ftp://private.example.test",
    ] {
        let Err(error) = validate_server_url(input) else {
            panic!("accepted unsafe origin: {input}");
        };
        assert!(!error.to_string().contains("private"));
    }
    for (input, normalized) in [
        (
            " https://relay.example.test/// ",
            "https://relay.example.test/",
        ),
        (
            "https://relay.example.test:8443/",
            "https://relay.example.test:8443/",
        ),
        ("http://localhost:3443", "http://localhost:3443/"),
        ("http://127.0.0.1", "http://127.0.0.1/"),
        ("http://[::1]:9876", "http://[::1]:9876/"),
    ] {
        assert_eq!(validate_server_url(input).unwrap().as_str(), normalized);
    }
}

#[tokio::test]
async fn sign_in_cannot_bind_incomplete_credentials_or_echo_secrets() {
    use axum::http::Response;
    for (status, body) in [
        (401, r#"{"error":"private-token"}"#),
        (200, r#"{"machine_id":"","token":"private-token"}"#),
        (200, r#"{"machine_id":"demo","token":" "}"#),
        (200, r#"{"machine_id":"..","token":"private-token"}"#),
        (200, r#"{"requires_2fa":true}"#),
    ] {
        let response = Response::builder()
            .status(status)
            .body(body.to_string())
            .unwrap();
        let Err(error) = parse_login_response(response.into()).await else {
            panic!("accepted incomplete login");
        };
        assert!(!error.to_string().contains("private-token"));
    }
}

#[tokio::test]
async fn unsafe_stored_origins_are_neither_contacted_nor_exposed_to_management() {
    let remote = remote_control().await;
    bind(&remote, "https://name:private-token@relay.invalid".into()).await;
    let failed = wait_phase(&remote, "failed").await;
    assert_eq!(failed["server_url"], "");
    remote.disable().await.unwrap();
}

#[tokio::test]
async fn login_never_follows_a_redirect_with_the_password() {
    use axum::response::Redirect;
    let relay = server(
        Router::new()
            .route(
                "/auth/device-login",
                post(|| async { Redirect::temporary("/unexpected") }),
            )
            .route("/unexpected", post(|| async { login_response() })),
    )
    .await;
    assert!(login(&relay, "demo@example.test", "fake", "key", "test")
        .await
        .is_err());
}

#[tokio::test]
async fn the_second_factor_is_confined_to_the_server_that_requested_it_and_expires_after_use() {
    let remote = remote_control().await;
    let relay = server(
        Router::new()
            .route("/auth/device-login", post(challenge))
            .route(
                "/auth/device-login/2fa",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(body["temp_token"], "private-token");
                    if body["totp_code"] != "123456" {
                        return Err(StatusCode::UNAUTHORIZED);
                    }
                    Ok(login_response())
                }),
            ),
    )
    .await;
    let temp_token = request_challenge(&remote, &relay).await;
    let other = server(Router::new()).await;
    let Err(error) = remote
        .web_tunnel_login_2fa(other, temp_token.clone(), "123456".into())
        .await
    else {
        panic!("accepted wrong origin")
    };
    assert!(error.to_string().contains("challenge"));
    assert!(remote
        .web_tunnel_login_2fa(relay.clone(), temp_token.clone(), "654321".into())
        .await
        .is_err());
    remote
        .web_tunnel_login_2fa(relay.clone(), temp_token.clone(), "123456".into())
        .await
        .unwrap();
    assert!(remote
        .web_tunnel_login_2fa(relay, temp_token, "123456".into())
        .await
        .is_err());
    assert_eq!(status(&remote).await["bound"], true);
}

#[tokio::test]
async fn a_second_verifier_cannot_consume_the_same_challenge_while_the_first_is_running() {
    let remote = remote_control().await;
    let pending = Arc::new(tokio::sync::Notify::new());
    let complete = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(AtomicBool::new(false));
    let relay = server(
        Router::new()
            .route("/auth/device-login", post(challenge))
            .route(
                "/auth/device-login/2fa",
                post({
                    let pending = pending.clone();
                    let complete = complete.clone();
                    let started = started.clone();
                    move || async move {
                        if started.swap(true, Ordering::SeqCst) {
                            return Err(StatusCode::UNAUTHORIZED);
                        }
                        pending.notify_one();
                        complete.notified().await;
                        Ok(login_response())
                    }
                }),
            ),
    )
    .await;
    let temp_token = request_challenge(&remote, &relay).await;
    let attempt = tokio::spawn({
        let remote = remote.clone();
        let handle = temp_token.clone();
        let relay = relay.clone();
        async move {
            remote
                .web_tunnel_login_2fa(relay, handle, "123456".into())
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(3), pending.notified())
        .await
        .unwrap();
    let duplicate = remote
        .web_tunnel_login_2fa(relay, temp_token, "123456".into())
        .await;
    complete.notify_one();
    assert!(duplicate.is_err());
    assert!(matches!(
        attempt.await.unwrap(),
        Ok(DeviceLoginResult::Bound)
    ));
    assert_eq!(status(&remote).await["bound"], true);
}

#[tokio::test]
async fn logging_out_invalidates_any_older_sign_in_still_awaiting_the_network() {
    let remote = remote_control().await;
    let started = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    let revoked = Arc::new(AtomicBool::new(false));
    let relay = server(
        Router::new()
            .route(
                "/auth/device-login",
                post({
                    let started = started.clone();
                    let resume = resume.clone();
                    move || async move {
                        started.notify_one();
                        resume.notified().await;
                        login_response()
                    }
                }),
            )
            .route(
                "/auth/device-logout",
                post({
                    let revoked = revoked.clone();
                    move |headers: axum::http::HeaderMap| async move {
                        assert_eq!(headers[header::AUTHORIZATION], "Bearer private-token");
                        revoked.store(true, Ordering::SeqCst);
                        StatusCode::NO_CONTENT
                    }
                }),
            ),
    )
    .await;
    let older = tokio::spawn({
        let remote = remote.clone();
        async move {
            remote
                .web_tunnel_login(relay, "demo@example.test".into(), "fake".into())
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    remote.web_tunnel_logout().await.unwrap();
    resume.notify_one();
    assert!(older.await.unwrap().is_err());
    assert_eq!(status(&remote).await["bound"], false);
    assert!(revoked.load(Ordering::SeqCst));
}
