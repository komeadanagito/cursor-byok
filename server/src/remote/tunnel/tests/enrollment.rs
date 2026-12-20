//! Exercises signed host enrollment, durable single-use approval and cancellation races.
use std::sync::atomic::{AtomicBool, Ordering};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ring::signature::{UnparsedPublicKey, ED25519};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

use super::*;
use crate::{
    remote::tunnel::enrollment::proof::request_code,
    store::{HostRequestStatus, RemoteHostRequest},
};

const ID: &str = "hr_aaaaaaaaaaaaaaaa";
const ADDRESS: &str = "theo@example.test";
const MASKED: &str = "t***@example.test";

#[test]
fn matches_the_t3_host_and_approving_device_verification_code() {
    assert_eq!(request_code(ID, "k1"), "CYPP-M4EE");
    assert_ne!(request_code(ID, "k2"), "CYPP-M4EE");
}

fn claims(headers: &axum::http::HeaderMap, body: &Value, kind: &str) -> Value {
    assert!(!headers.contains_key(header::AUTHORIZATION));
    assert_eq!(body.as_object().unwrap().len(), 1);
    let proof = body["proof"].as_str().unwrap();
    let (signed, signature) = proof.rsplit_once('.').unwrap();
    let (header, payload) = signed.split_once('.').unwrap();
    let decode = |text: &str| {
        serde_json::from_slice::<Value>(&URL_SAFE_NO_PAD.decode(text).unwrap()).unwrap()
    };
    let header = decode(header);
    assert_eq!(header["alg"], "EdDSA");
    assert_eq!(
        header["typ"],
        if kind == "link" {
            "t3-env-link+jwt"
        } else {
            "t3-env-host-request+jwt"
        }
    );
    let claims = decode(payload);
    let public = pem::parse(claims["environmentPublicKey"].as_str().unwrap()).unwrap();
    assert_eq!(public.tag(), "PUBLIC KEY");
    let der = public.contents();
    assert_eq!(der.len(), 44);
    UnparsedPublicKey::new(&ED25519, &der[12..])
        .verify(
            signed.as_bytes(),
            &URL_SAFE_NO_PAD.decode(signature).unwrap(),
        )
        .unwrap();
    let id = hex::encode(Sha256::digest(der));
    assert_eq!(claims["environmentId"], id);
    assert_eq!(claims["sub"], id);
    assert_eq!(claims["iss"], format!("t3-env:{id}"));
    assert_eq!(
        claims["aud"],
        format!("http://{}", headers["host"].to_str().unwrap())
    );
    assert_eq!(
        claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(),
        300
    );
    assert!(uuid::Uuid::parse_str(claims["jti"].as_str().unwrap()).is_ok());
    if kind != "link" {
        assert_eq!(claims["action"], kind);
        assert!(claims.get("clientKey").is_none());
    }
    if kind != "create" {
        assert_eq!(claims["requestId"], ID);
    }
    claims
}

fn view(status: &str) -> Json<Value> {
    let expires = chrono::Utc::now() + chrono::Duration::minutes(10);
    Json(
        json!({"requestId":ID,"status":status,"expiresAt":expires.to_rfc3339(),
        "challenge":(status=="approved").then_some("private-challenge")}),
    )
}

#[derive(Default)]
struct Gate {
    approve: AtomicBool,
    polled: Notify,
    linking: Notify,
    release: Notify,
    cancelled: AtomicBool,
    logged_out: Notify,
}

async fn relay(gate: Arc<Gate>) -> String {
    let poll = {
        let gate = gate.clone();
        move |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
            claims(&headers, &body, "poll");
            gate.polled.notify_one();
            view(if gate.approve.load(Ordering::SeqCst) {
                "approved"
            } else {
                "pending"
            })
        }
    };
    let link = {
        let gate = gate.clone();
        move |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
            let proof = claims(&headers, &body, "link");
            assert_eq!(proof["challenge"], "private-challenge");
            assert_eq!(proof["clientKey"].as_str().unwrap().len(), 64);
            assert!(proof.get("action").is_none());
            gate.linking.notify_one();
            gate.release.notified().await;
            Json(json!({"machine_id":"m-test","email":MASKED,"token":"private-token"}))
        }
    };
    let cancel = {
        let gate = gate.clone();
        move |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
            claims(&headers, &body, "cancel");
            gate.cancelled.store(true, Ordering::SeqCst);
            view("cancelled")
        }
    };
    let create = |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
        let proof = claims(&headers, &body, "create");
        assert_eq!(proof["address"], ADDRESS);
        assert_eq!(proof["managedTunnelsEnabled"], true);
        assert!(!proof["reported"]["hostName"].as_str().unwrap().is_empty());
        view("pending")
    };
    let logout = move |headers: axum::http::HeaderMap| async move {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer private-token");
        gate.logged_out.notify_one();
        StatusCode::NO_CONTENT
    };
    server(
        Router::new()
            .route("/v1/host-requests", post(create))
            .route(&format!("/v1/host-requests/{ID}/poll"), post(poll))
            .route(&format!("/v1/host-requests/{ID}/link"), post(link))
            .route(&format!("/v1/host-requests/{ID}/cancel"), post(cancel))
            .route("/auth/device-logout", post(logout))
            .route("/tunnel/connect", get(super::discovery::ready)),
    )
    .await
}

async fn signal(notify: &Notify) {
    tokio::time::timeout(Duration::from_secs(3), notify.notified())
        .await
        .unwrap();
}

async fn create(remote: &RemoteControl, url: &str) -> RemoteHostRequest {
    let request = remote
        .create_host_request(url.into(), ADDRESS.into())
        .await
        .unwrap();
    assert_eq!(request.status, HostRequestStatus::Pending);
    assert_eq!(request.email, MASKED);
    assert_eq!(request.code.len(), 9);
    assert!(request.code.contains('-'));
    assert_eq!(request.server_url, url);
    let stored = sqlx::query_scalar::<_, String>(
        "SELECT value_json FROM service_settings WHERE setting_key='remote_host_request'",
    )
    .fetch_one(remote.inner.store.pool())
    .await
    .unwrap();
    for value in [stored, serde_json::to_string(&request).unwrap()] {
        for sensitive in [
            "private-challenge",
            "private-token",
            "clientKey",
            "proof",
            ADDRESS,
        ] {
            assert!(!value.contains(sensitive));
        }
    }
    request
}

#[tokio::test]
async fn restart_resumes_host_enrollment_and_installs_a_single_approved_binding() {
    let remote = remote_control().await;
    let gate = Arc::new(Gate::default());
    let address = relay(gate.clone()).await;
    let request = create(&remote, &address).await;
    signal(&gate.polled).await;
    let store = remote.inner.store.clone();
    drop(remote);
    gate.approve.store(true, Ordering::SeqCst);
    let restored = with_store(store);
    restored.restore().await.unwrap();
    signal(&gate.linking).await;
    assert_eq!(
        restored.host_request().await.unwrap().unwrap().status,
        HostRequestStatus::Approved
    );
    gate.release.notify_one();
    wait_phase(&restored, "disabled").await;
    let linked = restored.host_request().await.unwrap().unwrap();
    assert_eq!(linked.code, request.code);
    assert_eq!(linked.status, HostRequestStatus::Linked);
    assert!(restored
        .create_host_request(address, ADDRESS.into())
        .await
        .is_err());
    restored.enable().await.unwrap();
    wait_phase(&restored, "connected").await;
    restored.web_tunnel_logout().await.unwrap();
    assert!(restored.host_request().await.unwrap().is_none());
}

#[tokio::test]
async fn cancellation_wins_over_an_inflight_approval_and_only_targets_the_displayed_request() {
    let remote = remote_control().await;
    let gate = Arc::new(Gate::default());
    gate.approve.store(true, Ordering::SeqCst);
    let address = relay(gate.clone()).await;
    create(&remote, &address).await;
    signal(&gate.linking).await;
    assert!(remote.cancel_host_request("hr_other").await.is_err());
    let cancelled = remote.cancel_host_request(ID).await.unwrap().unwrap();
    assert_eq!(cancelled.status, HostRequestStatus::Cancelled);
    assert!(gate.cancelled.load(Ordering::SeqCst));
    gate.release.notify_one();
    signal(&gate.logged_out).await;
    assert!(!remote.status().await.unwrap().web_tunnel.bound);
    assert_eq!(remote.host_request().await.unwrap(), Some(cancelled));
}

#[tokio::test]
async fn expired_or_already_spent_approval_cannot_link_an_unbound_machine() {
    let remote = remote_control().await;
    let address = server(
        Router::new()
            .route("/v1/host-requests", post(|| async { view("pending") }))
            .route(
                &format!("/v1/host-requests/{ID}/poll"),
                post(|| async { view("linked") }),
            ),
    )
    .await;
    let mut request = create(&remote, &address).await;
    for _ in 0..100 {
        if remote.host_request().await.unwrap().unwrap().status == HostRequestStatus::Failed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        remote.host_request().await.unwrap().unwrap().status,
        HostRequestStatus::Failed
    );
    request.expires_at_ms = 1;
    remote.inner.store.set_host_request(&request).await.unwrap();
    let restored = with_store(remote.inner.store.clone());
    restored.restore().await.unwrap();
    assert_eq!(
        restored.host_request().await.unwrap().unwrap().status,
        HostRequestStatus::Expired
    );
    assert_eq!(status(&restored).await["phase"], "unbound");
}

#[tokio::test]
async fn failed_enrollment_commit_leaves_the_request_and_binding_unchanged() {
    let remote = remote_control().await;
    let store = &remote.inner.store;
    let request = RemoteHostRequest {
        request_id: ID.into(),
        code: "CYPP-M4EE".into(),
        server_url: "https://relay.test".into(),
        email: MASKED.into(),
        status: HostRequestStatus::Approved,
        expires_at_ms: chrono::Utc::now().timestamp_millis() + 60000,
    };
    store.set_host_request(&request).await.unwrap();
    let settings = credentials(request.server_url.clone());
    sqlx::query("CREATE TRIGGER reject_activation BEFORE UPDATE ON service_settings WHEN OLD.setting_key='remote_host_request' BEGIN SELECT RAISE(ABORT, 'read only'); END")
        .execute(store.pool()).await.unwrap();
    assert!(store
        .bind_web_tunnel(&settings, Some(&request))
        .await
        .is_err());
    assert!(!store.web_tunnel_settings().await.unwrap().is_bound());
    assert_eq!(store.host_request().await.unwrap().as_ref(), Some(&request));
    sqlx::query("DROP TRIGGER reject_activation")
        .execute(store.pool())
        .await
        .unwrap();
    store
        .bind_web_tunnel(&settings, Some(&request))
        .await
        .unwrap();
    assert_eq!(
        store.host_request().await.unwrap().unwrap().status,
        HostRequestStatus::Linked
    );
    assert!(store
        .bind_web_tunnel(&settings, Some(&request))
        .await
        .is_err());
}
