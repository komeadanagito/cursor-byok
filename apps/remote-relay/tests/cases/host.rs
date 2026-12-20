//! Drives real QueryOne host and relay processes through loopback, replacing only the identity service.
use std::{
    env::consts::EXE_SUFFIX,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use futures_util::StreamExt;
use reqwest::{Client, RequestBuilder};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::{connect_async, tungstenite::client::IntoClientRequest};

use crate::support::{
    cloud::{login, verify, Browser},
    process::{free_origin, ready, snapshot_copy, start, Process},
    read, send, Server, Ws,
};

async fn host(home: &Path, api: &str, client: &Client) -> Process {
    let binary = Path::new(env!("CARGO_BIN_EXE_queryone-remote-relay"))
        .with_file_name(format!("cursor-server{EXE_SUFFIX}"));
    assert!(
        binary.is_file(),
        "run cargo build -p cursor-server --bin cursor-server first"
    );
    let mut command = Command::new(binary);
    command
        .current_dir(home)
        .env_clear()
        .env("PATH", home)
        .env("CURSOR_CLI_PATH_ONLY", "1")
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("CODEX_HOME", home.join(".codex"))
        .env("CLAUDE_CONFIG_DIR", home.join(".claude"))
        .env(
            "CURSOR_CONTROL_ADDR",
            api.strip_prefix("http://")
                .unwrap()
                .split('/')
                .next()
                .unwrap(),
        )
        .env("CURSOR_LISTEN_ADDR", "127.0.0.1:0")
        .env(
            "CURSOR_DATABASE_URL",
            format!("sqlite://{}", home.join("host.db").display()),
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    ready(&mut command, api, client).await
}

async fn reply(request: RequestBuilder, expected: u16) -> Value {
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), expected, "{}", response.url().path());
    response.json().await.unwrap()
}

async fn connected(client: &Client, api: &str, expected: bool) -> Value {
    for _ in 0..150 {
        let status = reply(client.get(api), 200).await;
        if status["web_tunnel"]["connected"] == expected {
            return status["web_tunnel"].clone();
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("host did not reach connected={expected}");
}

async fn snapshot(dir: &Path, name: &str, expected: (i64, i64, i64, i64, i64)) {
    let (mut copy, bytes) = snapshot_copy(dir, name).await;
    let rows: (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), count(DISTINCT account_hash), count(token_hash), count(revoked_at),
           (SELECT count(*) FROM removed_host_credentials) FROM environments",
    )
    .fetch_one(&mut copy)
    .await
    .unwrap();
    eprintln!("{name}: {bytes} bytes, (rows, accounts, active, revoked, removals) = {rows:?}");
    assert_eq!(rows, expected);
}

async fn phone(root: &str, origin: &str, token: &Value, expected: &str) -> Ws {
    let mut request = format!("{}/ws", root.replace("http://", "ws://"))
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", origin.parse().unwrap());
    let (mut socket, _) = connect_async(request).await.unwrap();
    send(&mut socket, json!({"token":token})).await;
    assert_eq!(read(&mut socket).await["type"], expected);
    socket
}

async fn pair_phone(client: &Client, api: &str, origin: &str, root: &str) -> Value {
    let pair = |data: Value, status| {
        reply(
            client
                .post(format!("{root}/api/pair"))
                .header("origin", origin)
                .json(&data),
            status,
        )
    };
    let request = || pair(json!({"name":"Phone","device":"test","code":""}), 202);
    let cancelled = request().await;
    pair(json!({"claim":cancelled["claim"],"cancel":true}), 410).await;
    for allow in [false, true] {
        let ticket = request().await;
        let claim = json!({"claim":ticket["claim"]});
        assert_eq!(pair(claim.clone(), 202).await["pending"], true);
        let status = reply(client.get(api), 200).await;
        let pending = &status["approvals"][0];
        assert_eq!(pending["code"], ticket["code"]);
        let id = pending["id"].as_str().unwrap();
        reply(
            client
                .post(format!("{api}/approvals/{id}"))
                .json(&json!({"allow":allow})),
            200,
        )
        .await;
        if !allow {
            pair(claim, 403).await;
            continue;
        }
        let approved = pair(claim.clone(), 200).await;
        pair(claim, 410).await;
        let qr = reply(client.post(format!("{api}/pairing")), 200).await;
        let secret = qr["web"]["link"]
            .as_str()
            .unwrap()
            .strip_prefix(&format!("{root}/#"))
            .unwrap();
        let qr_input = json!({"code":secret,"name":"Tablet","device":"second"});
        assert!(pair(qr_input.clone(), 200).await["token"].is_string());
        pair(qr_input, 410).await;
        return approved["token"].clone();
    }
    unreachable!()
}

async fn login_host(client: &Client, api: &str, origin: &str) {
    let step = reply(
        client.post(format!("{api}/web-tunnel/login")).json(&json!({
            "server_url":origin,"email":"two@example.org","password":"queryone-password"
        })),
        200,
    )
    .await;
    assert_eq!(step["requires_2fa"], true);
    assert_ne!(step["temp_token"], "short-lived-otp");
    let result = reply(
        client
            .post(format!("{api}/web-tunnel/login-2fa"))
            .json(&json!({
                "server_url":origin,"temp_token":step["temp_token"],"totp_code":"123456"
            })),
        200,
    )
    .await;
    assert_eq!(result["status"]["web_tunnel"]["bound"], true);
}

async fn unlink_as_owner(relay: &Server, id: &str) {
    let anon = Browser::start(relay).await;
    let challenge = anon.action(relay, "login", login("two"), 202).await;
    let owner = anon.success(relay, "login/2fa", verify(&challenge)).await;
    assert_eq!(owner.data["environments"][0]["id"], id);
    let unlink = format!("environments/{id}/unlink");
    let confirm = owner
        .action(relay, &unlink, json!({"password":"queryone-password"}), 202)
        .await;
    let removed = owner
        .success(relay, &format!("{unlink}/2fa"), verify(&confirm))
        .await;
    assert_eq!(removed.data["environments"], json!([]));
}

#[tokio::test]
#[ignore = "build the sibling cursor-server binary first; see apps/remote-relay/README.md"]
async fn real_host_preserves_approved_devices_and_account_isolation_across_both_process_crashes() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let home = tempdir().unwrap();
    let client = &auth.http;
    let origin = free_origin().await;
    let relay = start(&auth.url, &origin, dir.path(), client).await;
    snapshot(dir.path(), "before", (0, 0, 0, 0, 0)).await;
    let api = format!("{}/__byok-api__/api/remote", free_origin().await);
    let first_host = host(home.path(), &api, client).await;
    assert_eq!(
        reply(client.get(&api), 200).await["web_tunnel"]["bound"],
        false
    );
    login_host(client, &api, &origin).await;
    let enable = || reply(client.put(&api).json(&json!({"enabled":true})), 200);
    enable().await;
    let machine = connected(client, &api, true).await;
    let id = machine["machine_id"].as_str().unwrap();
    let root = machine["url"].as_str().unwrap();
    assert_eq!(root, format!("{origin}/m/{id}"));
    let health = format!("{root}/.well-known/queryone/environment");
    let report = reply(client.post(format!("{api}/web-tunnel/reachability")), 200).await;
    assert_eq!(report["web_tunnel"]["reachability"]["status"], "reachable");
    assert_eq!(reply(client.get(&health), 200).await, json!({"id":id}));

    let other = reply(
        client
            .post(format!("{origin}/auth/device-login"))
            .json(&json!({
                "email":"b@example.org","password":"queryone-password",
                "client_key":"e".repeat(64),"machine_name":"other"
            })),
        200,
    )
    .await;
    let list = reply(client.get(format!("{api}/environments")), 200).await;
    assert_eq!(list["supported"], true);
    assert_eq!(list["environments"].as_array().unwrap().len(), 1);
    assert_eq!(list["environments"][0]["id"], id);
    assert_eq!(list["environments"][0]["online"], true);
    snapshot(dir.path(), "bound", (2, 2, 2, 0, 0)).await;

    let token = pair_phone(client, &api, &origin, root).await;
    let mut first_phone = phone(root, &origin, &token, "computer").await;
    let outside = format!("{root}/api/file?path=%2Fetc%2Fhosts");
    reply(client.get(&outside), 401).await;
    reply(
        client.get(&outside).bearer_auth(token.as_str().unwrap()),
        404,
    )
    .await;
    drop(relay);
    timeout(Duration::from_secs(5), async {
        while let Some(Ok(_)) = first_phone.next().await {}
    })
    .await
    .expect("relay crash must close the browser socket");
    connected(client, &api, false).await;
    let relay = start(&auth.url, &origin, dir.path(), client).await;
    assert_eq!(connected(client, &api, true).await["machine_id"], id);
    let _second_phone = phone(root, &origin, &token, "computer").await;

    drop(first_host);
    timeout(Duration::from_secs(5), async {
        while client.get(&health).send().await.unwrap().status() != 503 {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("dead host must be removed from the relay");
    let _next_host = host(home.path(), &api, client).await;
    if reply(client.get(&api), 200).await["enabled"] != true {
        enable().await;
    }
    assert_eq!(connected(client, &api, true).await["machine_id"], id);
    let mut third_phone = phone(root, &origin, &token, "computer").await;
    let endpoint = Server::external(origin.clone(), client.clone());
    unlink_as_owner(&endpoint, id).await;
    let close = timeout(Duration::from_secs(5), async {
        while let Some(Ok(frame)) = third_phone.next().await {
            if let tokio_tungstenite::tungstenite::Message::Close(Some(close)) = frame {
                return Some(u16::from(close.code));
            }
        }
        None
    })
    .await
    .expect("remote unlink must end the authenticated phone session");
    assert_eq!(close, Some(4403));
    let stopped = connected(client, &api, false).await;
    assert!(stopped["retry_at_ms"].is_null());
    reply(client.get(&health), 503).await;
    snapshot(dir.path(), "unlinked", (1, 1, 1, 0, 1)).await;

    login_host(client, &api, &origin).await;
    let renewed = connected(client, &api, true).await;
    assert_ne!(renewed["machine_id"], id);
    assert_eq!(reply(client.get(&api), 200).await["devices"], json!([]));
    let new_root = renewed["url"].as_str().unwrap();
    let _rejected = phone(new_root, &origin, &token, "unpaired").await;
    let deleted = reply(client.delete(format!("{api}/web-tunnel")), 200).await;
    assert_eq!(deleted["web_tunnel"]["bound"], false);
    reply(client.get(&health), 503).await;
    snapshot(dir.path(), "logged-out", (2, 2, 1, 1, 1)).await;
    drop(relay);
    let _next_relay = start(&auth.url, &origin, dir.path(), client).await;
    snapshot(dir.path(), "restarted", (2, 2, 1, 1, 1)).await;
    let catalog = reply(
        client
            .get(format!("{origin}/api/environments"))
            .bearer_auth(other["token"].as_str().unwrap()),
        200,
    )
    .await;
    assert_eq!(catalog["environments"].as_array().unwrap().len(), 1);
    assert_eq!(catalog["environments"][0]["id"], other["machine_id"]);
}
