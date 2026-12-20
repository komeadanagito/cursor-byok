//! Verifies how one relay socket carries pairing, authenticated files and browser conversations.
use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::StreamExt;
use parking_lot::Mutex;

use crate::remote::{
    tunnel::transport::{dispatch_http, TunnelFrame},
    web,
};

use super::*;

#[tokio::test]
async fn malformed_tunnel_requests_are_rejected_before_dispatch() {
    let router = Router::new().fallback(|| async { "unexpected" });
    for (method, path, body) in [
        ("b ad", "/api/pair", ""),
        ("GET", "/api/file?path=test", "@not-base64"),
        ("GET", "https://relay.example.test/", ""),
        ("GET", "/api/pair", ""),
        ("POST", "/api/file", ""),
        ("GET", "/api/private", ""),
        ("GET", "/api/file/../private", ""),
        ("GET", "/.well-known/queryone/environment?secret=test", ""),
    ] {
        let reply = dispatch_http(
            router.clone(),
            "r1".into(),
            method.into(),
            path.into(),
            vec![],
            body.into(),
            "internal",
        )
        .await;
        assert!(matches!(reply, TunnelFrame::HttpRes { status: 400, .. }));
    }
}

#[tokio::test]
async fn tunnel_forwards_http_and_multiplexes_ws_sessions() {
    let (code_tx, code_rx) = tokio::sync::oneshot::channel::<String>();
    let code_rx = Arc::new(Mutex::new(Some(code_rx)));
    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<(u16, String)>();
    let done_tx = Arc::new(Mutex::new(Some(done_tx)));

    let app = Router::new().route(
        "/tunnel/connect",
        get({
            let done_tx = done_tx.clone();
            move |headers: axum::http::HeaderMap, ws: WebSocketUpgrade| {
                let done_tx = done_tx.clone();
                let code_rx = code_rx.lock().take().unwrap();
                async move {
                    assert_eq!(
                        headers.get("authorization").unwrap().to_str().unwrap(),
                        "Bearer private-token"
                    );
                    let host = headers["host"].to_str().unwrap().to_owned();
                    ws.on_upgrade(move |mut socket| async move {
                        let ready = serde_json::to_string(&TunnelFrame::Ready {
                            machine_id: "m-test".into(),
                            agent_activity: false,
                            url: format!("http://{host}/m/m-test"),
                        })
                        .unwrap();
                        socket
                            .send(axum::extract::ws::Message::Text(ready.into()))
                            .await
                            .unwrap();

                        let body = serde_json::json!({
                            "code": code_rx.await.unwrap(),
                            "name": "test-phone",
                            "device": "dev-1"
                        })
                        .to_string();
                        let req = serde_json::to_string(&TunnelFrame::HttpReq {
                            id: "r1".into(),
                            method: "POST".into(),
                            path: "/api/pair".into(),
                            headers: vec![("content-type".into(), "application/json".into())],
                            body_b64: STANDARD.encode(body.as_bytes()),
                        })
                        .unwrap();
                        socket
                            .send(axum::extract::ws::Message::Text(req.into()))
                            .await
                            .unwrap();

                        let mut pair_status = 0;
                        let mut token = String::new();
                        while let Some(Ok(axum::extract::ws::Message::Text(t))) =
                            socket.next().await
                        {
                            if let Ok(TunnelFrame::HttpRes {
                                status, body_b64, ..
                            }) = serde_json::from_str(&t)
                            {
                                pair_status = status;
                                let raw = STANDARD.decode(body_b64).unwrap();
                                let val: serde_json::Value = serde_json::from_slice(&raw).unwrap();
                                token = val["token"].as_str().unwrap().to_string();
                                break;
                            }
                        }

                        let open = serde_json::to_string(&TunnelFrame::WsOpen { id: "s1".into() })
                            .unwrap();
                        socket
                            .send(axum::extract::ws::Message::Text(open.into()))
                            .await
                            .unwrap();
                        let hello = serde_json::to_string(&TunnelFrame::WsText {
                            id: "s1".into(),
                            data: serde_json::json!({"token": token}).to_string(),
                        })
                        .unwrap();
                        socket
                            .send(axum::extract::ws::Message::Text(hello.into()))
                            .await
                            .unwrap();

                        let mut first_ws = String::new();
                        while let Some(Ok(axum::extract::ws::Message::Text(t))) =
                            socket.next().await
                        {
                            if let Ok(TunnelFrame::WsText { data, .. }) = serde_json::from_str(&t) {
                                first_ws = data;
                                break;
                            }
                        }

                        if let Some(tx) = done_tx.lock().take() {
                            let _ = tx.send((pair_status, first_ws));
                        }
                    })
                }
            }
        }),
    );

    let relay = server(app).await;
    let remote = remote_control().await;
    bind(&remote, relay.clone()).await;
    let ready = wait_phase(&remote, "connected").await;
    assert_eq!(ready["url"], format!("{relay}/m/m-test"));
    let link = remote.pairing_link().await.unwrap().web.link;
    code_tx
        .send(link.split_once('#').unwrap().1.to_owned())
        .unwrap();

    let (pair_status, first_ws) = tokio::time::timeout(Duration::from_secs(5), done_rx)
        .await
        .unwrap()
        .unwrap();
    remote.disable().await.unwrap();
    assert_eq!(pair_status, 200);
    assert!(first_ws.contains("\"type\":\"computer\""), "{first_ws}");
}

#[tokio::test]
async fn file_authorization_is_forwarded_but_inbound_tunnel_secrets_are_not_trusted() {
    let router = Router::new().route(
        "/api/file",
        get(|headers: axum::http::HeaderMap| async move {
            assert_eq!(headers[header::AUTHORIZATION], "Bearer proof");
            assert_eq!(headers[web::TUNNEL_AUTH_HEADER], "internal");
            "ok"
        }),
    );
    let reply = dispatch_http(
        router,
        "r1".into(),
        "GET".into(),
        "/api/file".into(),
        vec![
            ("authorization".into(), "Bearer proof".into()),
            (web::TUNNEL_AUTH_HEADER.into(), "forged".into()),
        ],
        String::new(),
        "internal",
    )
    .await;
    assert!(matches!(reply, TunnelFrame::HttpRes { status: 200, .. }));
}
