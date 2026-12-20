//! Verifies that rejected, interrupted and superseded tunnels have distinct recovery paths.
use crate::remote::tunnel::retry;

use super::*;

#[tokio::test]
async fn unauthorized_tunnel_reports_error_and_stops() {
    let remote = remote_control().await;
    let relay = server(Router::new().route(
        "/tunnel/connect",
        get(|| async { StatusCode::UNAUTHORIZED }),
    ))
    .await;
    bind(&remote, relay).await;
    wait_phase(&remote, "rejected").await;
    assert!(remote
        .status()
        .await
        .unwrap()
        .error
        .unwrap()
        .contains("rejected"));
    remote.disable().await.unwrap();
}

#[tokio::test]
async fn rejected_credentials_stop_automatic_retries_without_exposing_the_server_body() {
    let remote = remote_control().await;
    assert_eq!(status(&remote).await["phase"], "unbound");
    let relay = server(Router::new().route(
        "/tunnel/connect",
        get(|| async { (StatusCode::FORBIDDEN, "private-token") }),
    ))
    .await;
    remote
        .inner
        .store
        .bind_web_tunnel(&credentials(relay), None)
        .await
        .unwrap();
    assert_eq!(status(&remote).await["phase"], "disabled");
    remote.enable().await.unwrap();
    let rejected = wait_phase(&remote, "rejected").await;
    assert_eq!(rejected["attempt"], 1);
    assert!(rejected["retry_at_ms"].is_null());
    assert_eq!(rejected["reachability"]["cause"], "unauthorized");
    assert!(rejected["url"].is_null());
    remote.disable().await.unwrap();
    assert_eq!(status(&remote).await["phase"], "disabled");
}

#[tokio::test]
async fn retry_after_is_honored_and_a_replaced_tunnel_never_reports_again() {
    let remote = remote_control().await;
    let relay = server(Router::new().route(
        "/tunnel/connect",
        get(|| async {
            (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "120")],
            )
        }),
    ))
    .await;
    let before = chrono::Utc::now().timestamp_millis();
    bind(&remote, relay).await;
    let queued = wait_phase(&remote, "retrying").await;
    assert!(queued["retry_at_ms"].as_i64().unwrap() >= before + 120_000);
    assert_eq!(queued["attempt"], 1);
    assert_eq!(queued["connected"], false);
    remote.web_tunnel_logout().await.unwrap();
    assert_eq!(status(&remote).await["phase"], "unbound");
}

#[tokio::test]
async fn an_unrelated_machine_or_origin_can_never_be_advertised_as_the_bound_environment() {
    for (machine, url) in [
        ("m-test", "https://other.example/m/m-test"),
        ("other", "https://other.example/m/other"),
        (
            "m-test",
            "https://other.example/m/m-test?token=private-token",
        ),
    ] {
        let remote = remote_control().await;
        let relay = server(Router::new().route(
            "/tunnel/connect",
            get(move |ws: WebSocketUpgrade| async move {
                ws.on_upgrade(move |mut socket| async move {
                    let frame = json!({"type":"ready","machine_id":machine,"url":url});
                    socket
                        .send(axum::extract::ws::Message::Text(frame.to_string().into()))
                        .await
                        .unwrap();
                    let _ = socket.recv().await;
                })
            }),
        ))
        .await;
        bind(&remote, relay).await;
        let refused = wait_phase(&remote, "failed").await;
        assert!(refused["url"].is_null());
        assert_eq!(refused["reachability"]["cause"], "unexpected_response");
        remote.disable().await.unwrap();
    }
}

#[tokio::test]
async fn a_superseded_session_discards_pending_pairing_but_preserves_trusted_phones() {
    use axum::extract::ws::{CloseFrame, Message};
    let remote = remote_control().await;
    let close = Arc::new(tokio::sync::Notify::new());
    let disconnect = close.clone();
    let connect = move |ws: WebSocketUpgrade, headers: axum::http::HeaderMap| async move {
        let host = headers["host"].to_str().unwrap().to_owned();
        ws.on_upgrade(move |mut socket| async move {
            let frame = json!({
                "type":"ready", "machine_id":"m-test", "url":format!("http://{host}/m/m-test")
            });
            socket
                .send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
            disconnect.notified().await;
            let revoked = CloseFrame {
                code: 4001,
                reason: "private-token".into(),
            };
            let _ = socket.send(Message::Close(Some(revoked))).await;
        })
    };
    let relay = server(Router::new().route("/tunnel/connect", get(connect))).await;
    bind(&remote, relay).await;
    wait_phase(&remote, "connected").await;
    let _phone = super::unlink::pair(&remote).await;
    remote.pairing_link().await.unwrap();
    assert!(remote.status().await.unwrap().pairing.is_some());
    close.notify_one();
    let rejected = wait_phase(&remote, "rejected").await;
    assert!(rejected["retry_at_ms"].is_null());
    assert_eq!(remote.status().await.unwrap().devices.len(), 1);
    assert!(remote.status().await.unwrap().pairing.is_none());
    remote.retry_web_tunnel().await.unwrap();
    assert_eq!(wait_phase(&remote, "connected").await["attempt"], 1);
    assert!(remote.status().await.unwrap().pairing.is_none());
    remote.disable().await.unwrap();
}

#[test]
fn relay_retry_delays_include_jitter_and_never_precede_retry_after() {
    let now = chrono::DateTime::parse_from_rfc2822("Sun, 06 Nov 1994 08:49:37 GMT")
        .unwrap()
        .timestamp_millis();
    for (raw, seconds) in [
        ("0", None),
        ("invalid", None),
        ("-10", None),
        ("30", Some(30)),
        (" 1800 ", Some(900)),
        ("18446744073709551615", Some(900)),
        ("Sun, 06 Nov 1994 08:49:29 GMT", None),
        ("Sun, 06 Nov 1994 08:49:47 GMT", Some(10)),
    ] {
        assert_eq!(
            retry::parse_retry_after(raw, now),
            seconds.map(Duration::from_secs)
        );
    }
    assert_eq!(retry::delay(1, 0., None), Duration::from_secs(1));
    assert_eq!(retry::delay(1, 1., None), Duration::from_secs(2));
    assert_eq!(retry::delay(2, 0.5, None), Duration::from_secs(3));
    assert_eq!(retry::delay(10000, 1., None), Duration::from_secs(300));
    assert_eq!(
        retry::delay(8, 0., Some(Duration::from_secs(400))),
        Duration::from_secs(400)
    );
}

#[test]
fn only_a_registered_connection_that_stayed_alive_resets_backoff() {
    assert_eq!(retry::next_attempt(5, None), 6);
    assert_eq!(retry::next_attempt(5, Some(Duration::from_secs(29))), 6);
    assert_eq!(retry::next_attempt(5, Some(Duration::from_secs(30))), 1);
}
