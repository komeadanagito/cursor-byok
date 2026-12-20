//! Proves only an authenticated explicit unlink can erase the current binding and browser grants.
use axum::{
    extract::ws::{CloseFrame, Message},
    response::IntoResponse,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::*;

pub(super) async fn pair(remote: &RemoteControl) -> Arc<CancellationToken> {
    let access = remote
        .inner
        .state
        .lock()
        .await
        .active
        .as_ref()
        .unwrap()
        .access
        .clone();
    let code = access.new_pairing_code().await.code;
    let token = access
        .pair(&code, "Trusted device", None)
        .await
        .unwrap()
        .unwrap();
    access.session(&token).await.unwrap()
}

async fn assert_unlinked(remote: &RemoteControl, relay: &str) {
    let status = wait_phase(remote, "unbound").await;
    assert_eq!(status["server_url"], relay);
    assert_eq!(status["bound"], false);
    assert_eq!(status["machine_id"], "");
    assert!(remote.status().await.unwrap().devices.is_empty());
    assert!(remote.status().await.unwrap().pairing.is_none());
    assert!(remote
        .inner
        .store
        .remote_devices()
        .await
        .unwrap()
        .is_empty());
    remote.close().await;
    remote.restore().await.unwrap();
    assert_eq!(super::status(remote).await["phase"], "unbound");
    assert!(remote.status().await.unwrap().devices.is_empty());
    remote.disable().await.unwrap();
}

async fn link(relay_signal: Arc<Notify>) -> String {
    let connect = move |ws: WebSocketUpgrade, headers: axum::http::HeaderMap| async move {
        let host = headers["host"].to_str().unwrap().to_owned();
        ws.on_upgrade(move|mut socket| async move {
            let frame=json!({"type":"ready","machine_id":"m-test","url":format!("http://{host}/m/m-test")});
            socket.send(Message::Text(frame.to_string().into())).await.unwrap();
            relay_signal.notified().await;
            let _=socket.send(Message::Close(Some(CloseFrame{ code:4403, reason:"removed".into() }))).await;
        })
    };
    server(Router::new().route("/tunnel/connect", get(connect))).await
}

#[tokio::test]
async fn explicit_unlink_closes_paired_sessions_and_erases_durable_grants_before_restart() {
    let remote = remote_control().await;
    let revoke = Arc::new(Notify::new());
    let relay = link(revoke.clone()).await;
    bind(&remote, relay.clone()).await;
    wait_phase(&remote, "connected").await;
    let phone = pair(&remote).await;
    remote.pairing_link().await.unwrap();
    revoke.notify_one();
    assert_unlinked(&remote, &relay).await;
    assert!(phone.is_cancelled());
}

#[tokio::test]
async fn an_offline_removal_requires_a_specific_authenticated_401_response_to_forget_phones() {
    for (status, marker, unlink) in [
        (StatusCode::UNAUTHORIZED, "0", false),
        (StatusCode::FORBIDDEN, "1", false),
        (StatusCode::UNAUTHORIZED, "1", true),
    ] {
        let remote = remote_control().await;
        let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let connect = move |ws: WebSocketUpgrade, headers: axum::http::HeaderMap| async move {
            assert_eq!(headers[header::AUTHORIZATION], "Bearer private-token");
            if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return super::discovery::ready(ws, headers).await;
            }
            (status, [("x-queryone-tunnel-revoked", marker)]).into_response()
        };
        let relay = server(Router::new().route("/tunnel/connect", get(connect))).await;
        bind(&remote, relay.clone()).await;
        wait_phase(&remote, "connected").await;
        let _phone = pair(&remote).await;
        remote.close().await;
        remote.restore().await.unwrap();
        if unlink {
            assert_unlinked(&remote, &relay).await;
        } else {
            wait_phase(&remote, "rejected").await;
            assert_eq!(remote.status().await.unwrap().devices.len(), 1);
            remote.disable().await.unwrap();
        }
    }
}

#[tokio::test]
async fn a_removal_for_the_previous_account_cannot_cancel_a_newer_login_in_flight() {
    let remote = remote_control().await;
    let revoked = Arc::new(Notify::new());
    bind(&remote, link(revoked.clone()).await).await;
    wait_phase(&remote, "connected").await;
    let pending = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let login = {
        let pending = pending.clone();
        let resume = resume.clone();
        move || async move {
            pending.notify_one();
            resume.notified().await;
            Json(json!({"machine_id":"m-test","email":"new@example.test","token":"new-token"}))
        }
    };
    let next = server(
        Router::new()
            .route("/auth/device-login", post(login))
            .route("/tunnel/connect", get(super::discovery::ready)),
    )
    .await;
    let signing_in = tokio::spawn({
        let remote = remote.clone();
        let next = next.clone();
        async move {
            remote
                .web_tunnel_login(next, "new@example.test".into(), "fake".into())
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(3), pending.notified())
        .await
        .unwrap();
    revoked.notify_one();
    wait_phase(&remote, "unbound").await;
    resume.notify_one();
    signing_in.await.unwrap().unwrap();
    let status = wait_phase(&remote, "connected").await;
    assert_eq!(status["email"], "new@example.test");
    assert_eq!(status["server_url"], next);
    remote.disable().await.unwrap();
}
