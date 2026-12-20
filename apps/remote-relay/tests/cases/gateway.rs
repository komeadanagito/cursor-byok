//! Only the paired mobile protocol may traverse a host connection.
use axum::http::StatusCode;
use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::StreamExt;
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::time::{timeout, Duration};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};

use crate::support::{read, send, Server, Ws};

fn ws_request(path: &str, origin: &str) -> tokio_tungstenite::tungstenite::http::Request<()> {
    let mut request = format!("{}/ws", path.replace("http://", "ws://"))
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", origin.parse().unwrap());
    request
}

async fn respond(host: &mut Ws, request: &Value, status: u16, mime: &str, body: &[u8]) {
    send(host,json!({"type":"http_res","id":request["id"],"status":status,
        "headers":[["content-type",mime],["set-cookie","steal=yes"],["location","https://example.org"],["access-control-allow-origin","*"]],
        "body_b64":STANDARD.encode(body)})).await;
}

#[tokio::test]
async fn one_untrusted_host_cannot_replace_the_browser_app_or_serve_scripts_on_the_relay_origin() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let root = bound["url"].as_str().unwrap();
    let mut host = relay.host(&bound).await;
    for (path, mime) in [
        ("", "text/html"),
        ("app.js", "text/javascript"),
        ("style.css", "text/css"),
        ("activity-worker.js", "text/javascript"),
        ("manifest.webmanifest", "application/manifest+json"),
        ("icon-256.png", "image/png"),
        ("icon-512.png", "image/png"),
        ("cursor.svg", "image/svg+xml"),
        ("antigravity.svg", "image/svg+xml"),
    ] {
        let response = relay
            .http
            .get(format!("{root}/{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with(mime));
        assert_eq!(response.headers()["x-content-type-options"], "nosniff");
        assert_eq!(response.headers()["referrer-policy"], "no-referrer");
        let csp = response.headers()["content-security-policy"]
            .to_str()
            .unwrap();
        assert!(csp.contains("frame-ancestors 'none'") && csp.contains("script-src 'self'"));
        assert!(csp.contains("manifest-src 'self'") && csp.contains("worker-src 'self'"));
        let root_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let expected = match path {
            "" => root_dir.join("crates/remote-client/web/index.html"),
            "icon-256.png" => root_dir.join("apps/desktop/src-tauri/icons/linux-256x256.png"),
            "icon-512.png" => root_dir.join("apps/desktop/src-tauri/icons/linux-512x512.png"),
            "cursor.svg" | "antigravity.svg" => root_dir
                .join("apps/desktop/src/shared/assets/icons")
                .join(path),
            _ => root_dir.join("crates/remote-client/web").join(path),
        };
        let bytes = response.bytes().await.unwrap();
        assert_eq!(bytes.as_ref(), std::fs::read(expected).unwrap());
        if path == "manifest.webmanifest" {
            let manifest: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(manifest["display"], "standalone");
            // A shared origin can host many computers. The canonical launch URL
            // must keep the computer path and drop the one-time QR fragment.
            let entry = reqwest::Url::parse(&format!("{root}/manifest.webmanifest")).unwrap();
            for field in ["scope", "start_url"] {
                let path = entry.join(manifest[field].as_str().unwrap()).unwrap();
                assert_eq!(path.as_str(), format!("{root}/"));
            }
            assert!(manifest.get("id").is_none());
        }
    }
    for path in [
        "__byok-api__/api/settings",
        "api/providers",
        "api/file?token=private&path=foo",
        "not-real.js",
        "api%2Fpair",
        "api/file?path=foo&token=private",
    ] {
        let response = relay
            .http
            .get(format!("{root}/{path}"))
            .send()
            .await
            .unwrap();
        assert!(response.status().is_client_error(), "{path}");
    }
    for (header, value) in [
        ("origin", "https://foreign.example.org"),
        ("host", "example.org"),
        ("sec-fetch-site", "cross-site"),
    ] {
        let response = relay
            .http
            .post(format!("{root}/api/pair"))
            .header(header, value)
            .json(&json!({"name":"phone","code":"secret"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    assert!(
        connect_async(ws_request(root, "https://foreign.example.org"))
            .await
            .is_err()
    );
    assert!(timeout(Duration::from_millis(100), host.next())
        .await
        .is_err());
}

#[tokio::test]
async fn approvals_and_file_previews_return_only_their_matched_reply_and_drop_host_controlled_headers(
) {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let root = bound["url"].as_str().unwrap();
    let mut host = relay.host(&bound).await;
    let request = relay
        .http
        .post(format!("{root}/api/pair"))
        .header("origin", &relay.url)
        .header("cookie", "secret=1")
        .header("x-byok-tunnel-auth", "forged")
        .bearer_auth("other")
        .json(&json!({"name":"phone","device":"d1","code":""}));
    let task = tokio::spawn(request.send());
    let pair = read(&mut host).await;
    assert_eq!(pair["path"], "/api/pair");
    assert_eq!(pair["method"], "POST");
    assert_eq!(
        serde_json::from_slice::<Value>(
            &STANDARD.decode(pair["body_b64"].as_str().unwrap()).unwrap()
        )
        .unwrap()["device"],
        "d1"
    );
    let headers = pair["headers"].to_string().to_lowercase();
    for forbidden in ["cookie", "x-byok", "authorization", "secret=1", "forged"] {
        assert!(!headers.contains(forbidden));
    }
    let file_task = tokio::spawn(
        relay
            .http
            .get(format!("{root}/api/file?path=%2Ftmp%2Fhello%20you"))
            .bearer_auth("device-token")
            .send(),
    );
    let file = read(&mut host).await;
    assert!(file["path"]
        .as_str()
        .unwrap()
        .starts_with("/api/file?path="));
    assert!(!file["path"].as_str().unwrap().contains("device-token"));
    assert!(file["headers"].to_string().contains("Bearer device-token"));
    respond(
        &mut host,
        &file,
        200,
        "text/html",
        b"<script>alert(1)</script>",
    )
    .await;
    let file = file_task.await.unwrap().unwrap();
    assert_eq!(file.status(), StatusCode::OK);
    assert_eq!(file.headers()["content-type"], "application/octet-stream");
    assert!(file.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("sandbox"));
    for key in ["set-cookie", "location", "access-control-allow-origin"] {
        assert!(!file.headers().contains_key(key));
    }
    respond(
        &mut host,
        &pair,
        202,
        "application/json",
        br#"{"claim":"hello","pending":true}"#,
    )
    .await;
    let reply = task.await.unwrap().unwrap();
    assert_eq!(reply.status(), StatusCode::ACCEPTED);
    assert_eq!(reply.json::<Value>().await.unwrap()["claim"], "hello");
    for body in [
        json!({"claim":"hello"}),
        json!({"claim":"hello","cancel":true}),
        json!({"code":"from-QR","name":"phone"}),
    ] {
        let request = relay
            .http
            .post(format!("{root}/api/pair"))
            .header("origin", &relay.url)
            .json(&body);
        let reply = tokio::spawn(request.send());
        let call = read(&mut host).await;
        assert_eq!(
            serde_json::from_slice::<Value>(
                &STANDARD.decode(call["body_b64"].as_str().unwrap()).unwrap()
            )
            .unwrap(),
            body
        );
        respond(&mut host, &call, 200, "text/html", br#"{"token":"new"}"#).await;
        let reply = reply.await.unwrap().unwrap();
        assert_eq!(reply.headers()["content-type"], "application/json");
        assert_eq!(reply.json::<Value>().await.unwrap()["token"], "new");
    }
}

#[tokio::test]
async fn reachability_is_a_round_trip_to_the_expected_host_and_disconnect_cancels_pending_requests()
{
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let root = bound["url"].as_str().unwrap();
    let probe = || {
        tokio::spawn(
            relay
                .http
                .get(format!("{root}/.well-known/queryone/environment"))
                .bearer_auth("ignored")
                .send(),
        )
    };
    assert_eq!(
        probe().await.unwrap().unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let mut host = relay.host(&bound).await;
    for id in [bound["machine_id"].as_str().unwrap(), "another"] {
        let pending = probe();
        let call = read(&mut host).await;
        assert_eq!(call["method"], "GET");
        assert_eq!(call["path"], "/.well-known/queryone/environment");
        assert!(!call["headers"].to_string().contains("ignored"));
        respond(
            &mut host,
            &call,
            200,
            "application/json",
            json!({"id":id,"private":"secret"}).to_string().as_bytes(),
        )
        .await;
        let reply = pending.await.unwrap().unwrap();
        if id == "another" {
            assert_eq!(reply.status(), StatusCode::BAD_GATEWAY);
        } else {
            assert_eq!(reply.json::<Value>().await.unwrap(), json!({"id":id}));
        }
    }
    let pending = probe();
    let _call = read(&mut host).await;
    drop(host);
    let reply = timeout(Duration::from_secs(1), pending)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn browsers_are_multiplexed_and_logout_closes_every_open_session_immediately() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let root = bound["url"].as_str().unwrap();
    let mut host = relay.host(&bound).await;
    let (mut one, _) = connect_async(ws_request(root, &relay.url)).await.unwrap();
    let first = read(&mut host).await;
    assert_eq!(first["type"], "ws_open");
    let (mut two, _) = connect_async(ws_request(root, &relay.url)).await.unwrap();
    let second = read(&mut host).await;
    assert_ne!(first["id"], second["id"]);
    send(&mut one, json!({"token":"one"})).await;
    let hello = read(&mut host).await;
    assert_eq!(
        hello,
        json!({"type":"ws_text","id":first["id"],"data":"{\"token\":\"one\"}"})
    );
    send(
        &mut host,
        json!({"type":"ws_text","id":second["id"],"data":"{\"type\":\"overview\"}"}),
    )
    .await;
    assert_eq!(read(&mut two).await, json!({"type":"overview"}));
    assert!(timeout(Duration::from_millis(50), one.next())
        .await
        .is_err());
    drop(one);
    assert_eq!(
        read(&mut host).await,
        json!({"type":"ws_close","id":first["id"]})
    );
    assert!(relay
        .logout(bound["token"].as_str().unwrap())
        .await
        .status()
        .is_success());
    let (reconnecting, _) = connect_async(ws_request(root, &relay.url)).await.unwrap();
    for mut phone in [two, reconnecting] {
        let Some(Ok(Message::Close(Some(closed)))) =
            timeout(Duration::from_secs(2), phone.next()).await.unwrap()
        else {
            panic!("explicit logout must notify online and reconnecting browsers")
        };
        assert_eq!(u16::from(closed.code), 4403);
    }
    assert_eq!(
        relay.list(bound["token"].as_str().unwrap()).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn polling_a_claim_does_not_spend_the_approval_request_budget() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let root = bound["url"].as_str().unwrap();
    let mut host = relay.host(&bound).await;
    let post = |body: Value| {
        tokio::spawn(
            relay
                .http
                .post(format!("{root}/api/pair"))
                .header("origin", &relay.url)
                .json(&body)
                .send(),
        )
    };
    for _ in 0..6 {
        let pending = post(json!({"code":"","name":"phone"}));
        let frame = read(&mut host).await;
        respond(
            &mut host,
            &frame,
            202,
            "application/json",
            br#"{"claim":"x","code":"123","expires_at_ms":999}"#,
        )
        .await;
        assert_eq!(
            pending.await.unwrap().unwrap().status(),
            StatusCode::ACCEPTED
        );
    }
    assert_eq!(
        post(json!({"code":"","name":"phone"}))
            .await
            .unwrap()
            .unwrap()
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    let polling = post(json!({"claim":"x"}));
    let frame = read(&mut host).await;
    respond(&mut host, &frame, 410, "text/html", b"").await;
    assert_eq!(polling.await.unwrap().unwrap().status(), StatusCode::GONE);
}

#[tokio::test]
async fn unpaired_browser_cannot_open_a_socket_without_the_correct_origin() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let root = bound["url"].as_str().unwrap();
    let mut host = relay.host(&bound).await;
    let mut request = ws_request(root, &relay.url);
    request.headers_mut().remove("origin");
    let Err(tokio_tungstenite::tungstenite::Error::Http(response)) = connect_async(request).await
    else {
        panic!("expected HTTP rejection")
    };
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(timeout(Duration::from_millis(50), host.next())
        .await
        .is_err());
}

#[tokio::test]
async fn browser_disconnects_during_host_takeover_or_a_lost_tunnel_preserve_the_grant() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let root = bound["url"].as_str().unwrap();
    let mut host = relay.host(&bound).await;
    let (mut first, _) = connect_async(ws_request(root, &relay.url)).await.unwrap();
    assert_eq!(read(&mut host).await["type"], "ws_open");
    let mut replacement = relay.host(&bound).await;
    let (mut next, _) = connect_async(ws_request(root, &relay.url)).await.unwrap();
    assert_eq!(read(&mut replacement).await["type"], "ws_open");
    drop(replacement);
    for client in [&mut first, &mut next] {
        let Some(Ok(Message::Close(Some(closed)))) = timeout(Duration::from_secs(2), client.next())
            .await
            .unwrap()
        else {
            panic!("a temporary host interruption must allow the phone to reconnect")
        };
        assert_eq!(u16::from(closed.code), 1012);
    }
    let mut recovered = relay.host(&bound).await;
    let (_browser, _) = connect_async(ws_request(root, &relay.url)).await.unwrap();
    assert_eq!(read(&mut recovered).await["type"], "ws_open");
}
