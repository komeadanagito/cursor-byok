//! Verifies cookie-free mobile Bearer auth, Capacitor CORS, persistent sessions, SSE, and 4403.
use std::time::{Duration, UNIX_EPOCH};

use futures_util::StreamExt;
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::time::timeout;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};

use crate::support::{read, send, Server};

#[tokio::test]
async fn mobile_bearer_session_survives_restart_allows_capacitor_origin_and_blocks_foreign_origins()
{
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let machine = relay.login("a", "1").await;

    // Capacitor Android origin passes preflight & login without cookies.
    let preflight = relay
        .http
        .request(
            reqwest::Method::OPTIONS,
            format!("{}/api/mobile/login", relay.url),
        )
        .header("origin", "https://app.queryone.local")
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status(), 204);
    assert_eq!(
        preflight.headers()["access-control-allow-origin"],
        "https://app.queryone.local"
    );

    // Untrusted web origins are still blocked on mobile routes.
    let rejected = relay
        .http
        .post(format!("{}/api/mobile/login", relay.url))
        .header("origin", "https://attacker.example")
        .json(&json!({"email":"a@example.org","password":"queryone-password"}))
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 403);

    // Capacitor iOS origin also succeeds and receives a persistent Bearer token.
    let login_resp = relay
        .http
        .post(format!("{}/api/mobile/login", relay.url))
        .header("origin", "capacitor://localhost")
        .json(&json!({
            "email": "a@example.org",
            "password": "queryone-password",
            "platform": "android",
            "device_name": "Pixel 9"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(login_resp.status(), 200);
    assert!(!login_resp.headers().contains_key("set-cookie"));
    let payload: Value = login_resp.json().await.unwrap();
    let token = payload["token"].as_str().unwrap().to_owned();
    assert_eq!(payload["user"]["email"], "verified-1@example.org");
    assert_eq!(payload["environments"][0]["id"], machine["machine_id"]);
    assert_eq!(payload["devices"][0]["kind"], "mobile");
    assert_eq!(payload["devices"][0]["platform"], "android");
    assert_eq!(payload["devices"][0]["name"], "Pixel 9");

    // Restart relay: persistent mobile token still authenticates cleanly.
    drop(relay);
    let relay = Server::start(&auth, dir.path()).await;
    let restored = relay
        .http
        .get(format!("{}/api/mobile/session", relay.url))
        .header("origin", "https://app.queryone.local")
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(restored.status(), 200);
    let body: Value = restored.json().await.unwrap();
    assert_eq!(body["user"]["email"], "verified-1@example.org");
    assert_eq!(body["devices"][0]["current"], true);

    // Explicit logout revokes the persisted session immediately.
    let out = relay
        .http
        .post(format!("{}/api/mobile/logout", relay.url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(out.status(), 204);
    let after = relay
        .http
        .get(format!("{}/api/mobile/session", relay.url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(after.status(), 401);
}

#[tokio::test]
async fn mobile_push_registration_sse_stream_and_offline_unlink_4403_work_end_to_end() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let machine = relay.login("a", "1").await;
    let env_id = machine["machine_id"].as_str().unwrap().to_owned();

    let login_payload: Value = relay
        .http
        .post(format!("{}/api/mobile/login", relay.url))
        .json(&json!({
            "email": "a@example.org",
            "password": "queryone-password",
            "platform": "android",
            "device_name": "Test Phone"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mobile_token = login_payload["token"].as_str().unwrap().to_owned();

    // Register Android push device preferences (T3-compatible contract).
    let reg = relay
        .http
        .put(format!("{}/api/mobile/push/device", relay.url))
        .bearer_auth(&mobile_token)
        .json(&json!({
            "deviceId": "android-device-001",
            "platform": "android",
            "osVersion": 36,
            "appVersion": "1.0.0",
            "bundleId": "com.queryone.remote",
            "preferences": {
                "liveActivitiesEnabled": true,
                "notificationsEnabled": true,
                "notifyOnApproval": true,
                "notifyOnInput": true,
                "notifyOnCompletion": true,
                "notifyOnFailure": true,
                "hideTitles": false
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg.status(), 200);

    // Let the initial empty registration replay settle before opening the SSE test stream.
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Subscribe to the no-GMS SSE stream before the host publishes activity.
    let mut sse_resp = relay
        .http
        .get(format!("{}/api/mobile/events", relay.url))
        .bearer_auth(&mobile_token)
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), 200);

    let mut host = relay.host(&machine).await;
    let now = UNIX_EPOCH.elapsed().unwrap().as_millis() as i64;
    send(
        &mut host,
        json!({
            "type": "agent_activity",
            "rows": [{
                "phase": "running",
                "updated_at_ms": now,
                "thread_id": "thread-1",
                "project_title": "cursor-byok",
                "thread_title": "Build Android APK",
                "agent": "codex"
            }]
        }),
    )
    .await;

    // First SSE chunk delivers the running live-update payload.
    let first_chunk = timeout(Duration::from_secs(3), sse_resp.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let first_text = String::from_utf8_lossy(&first_chunk);
    assert!(first_text.contains("event: agent_activity"), "{first_text}");
    assert!(first_text.contains("Build Android APK"), "{first_text}");
    assert!(
        first_text.contains("Working\\tBuild Android APK\\tcursor-byok"),
        "{first_text}"
    );

    // Transition to waiting_for_approval emits an alert_id + alert_title over SSE.
    send(
        &mut host,
        json!({
            "type": "agent_activity",
            "rows": [{
                "phase": "waiting_for_approval",
                "updated_at_ms": now + 1000,
                "thread_id": "thread-1",
                "project_title": "cursor-byok",
                "thread_title": "Build Android APK",
                "agent": "codex"
            }]
        }),
    )
    .await;
    let second_chunk = timeout(Duration::from_secs(3), sse_resp.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let second_text = String::from_utf8_lossy(&second_chunk);
    assert!(second_text.contains("alert_id"), "{second_text}");
    assert!(
        second_text.contains("Approval: cursor-byok"),
        "{second_text}"
    );

    // Verify /api/mobile/activity snapshot returns the T3 aggregate state.
    let snap: Value = relay
        .http
        .get(format!("{}/api/mobile/activity", relay.url))
        .bearer_auth(&mobile_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(snap["aggregate"]["activeCount"], 1);
    assert_eq!(
        snap["aggregate"]["activities"][0]["phase"],
        "waiting_for_approval"
    );
    assert_eq!(
        snap["aggregate"]["activities"][0]["deepLink"],
        format!("/m/{env_id}/s/thread-1")
    );

    // Connect a mobile WS without browser Origin and verify it opens cleanly.
    let mut ws_req = format!(
        "{}/mobile/m/{env_id}/ws",
        relay.url.replace("http://", "ws://")
    )
    .into_client_request()
    .unwrap();
    ws_req
        .headers_mut()
        .insert("origin", "https://app.queryone.local".parse().unwrap());
    let (mut mobile_ws, _) = connect_async(ws_req.clone()).await.unwrap();
    assert_eq!(read(&mut host).await["type"], "ws_open");

    // Unlink via mobile API closes mobile_ws with 4403 and future reconnects also get 4403.
    let unlink = relay
        .http
        .post(format!(
            "{}/api/mobile/environments/{env_id}/unlink",
            relay.url
        ))
        .bearer_auth(&mobile_token)
        .json(&json!({"password":"queryone-password"}))
        .send()
        .await
        .unwrap();
    assert_eq!(unlink.status(), 200);
    let Some(Ok(Message::Close(Some(close)))) = timeout(Duration::from_secs(2), mobile_ws.next())
        .await
        .unwrap()
    else {
        panic!("expected 4403 close frame on mobile websocket");
    };
    assert_eq!(u16::from(close.code), 4403);

    let (mut offline_ws, _) = connect_async(ws_req).await.unwrap();
    let Some(Ok(Message::Close(Some(close)))) = timeout(Duration::from_secs(2), offline_ws.next())
        .await
        .unwrap()
    else {
        panic!("expected 4403 close frame on offline unlinked mobile websocket");
    };
    assert_eq!(u16::from(close.code), 4403);
}
