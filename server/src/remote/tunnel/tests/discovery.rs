//! Verifies the bound environment directory and machine-scoped public health probes.
use crate::remote::tunnel::environments;

use super::*;

#[tokio::test]
async fn environment_discovery_uses_only_the_bound_bearer_and_current_account() {
    let remote = remote_control().await;
    let empty = remote.environments().await.unwrap();
    assert!(!empty.supported && empty.environments.is_empty());
    let list = |headers: axum::http::HeaderMap| async move {
        assert_eq!(headers["authorization"], "Bearer private-token");
        let host = headers["host"].to_str().unwrap();
        Json(json!({"environments":[
            {"id":"one","name":"First","online":true,
             "url":format!("http://{host}/m/one"), "token":"private-token",
             "activity":{"running":1,"waiting_for_approval":2,"waiting_for_input":3,"completed":4,"failed":5,
                "debug":"private-token"}},
            {"id":"two","name":"Second","online":false,"url":format!("http://{host}/m/two")}
        ]}))
    };
    let relay = server(Router::new().route("/api/environments", get(list))).await;
    remote
        .inner
        .store
        .bind_web_tunnel(&credentials(relay.clone()), None)
        .await
        .unwrap();
    let entries = serde_json::to_value(remote.environments().await.unwrap()).unwrap();
    assert_eq!(entries["supported"], true);
    assert_eq!(entries["environments"][0]["url"], format!("{relay}/m/one"));
    assert_eq!(entries["environments"][1]["online"], false);
    assert_eq!(
        entries["environments"][0]["activity"],
        json!({
            "running":1,"waiting_for_approval":2,"waiting_for_input":3,"completed":4,"failed":5
        })
    );
    assert_eq!(
        entries["environments"][1]["activity"],
        json!({
            "running":0,"waiting_for_approval":0,"waiting_for_input":0,"completed":0,"failed":0
        })
    );
    assert!(!entries.to_string().contains("private-token"));
    let unsupported = server(Router::new()).await;
    remote
        .inner
        .store
        .bind_web_tunnel(&credentials(unsupported), None)
        .await
        .unwrap();
    assert!(!remote.environments().await.unwrap().supported);
}

#[tokio::test]
async fn discovery_drops_an_old_account_list_after_sign_out() {
    let remote = remote_control().await;
    let started = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    let relay = server(Router::new().route(
        "/api/environments",
        get({
            let started = started.clone();
            let resume = resume.clone();
            move |headers: axum::http::HeaderMap| async move {
                started.notify_one();
                resume.notified().await;
                let host = headers["host"].to_str().unwrap();
                Json(json!({"environments":[
                    {"id":"one","name":"First","online":true,"url":format!("http://{host}/m/one")}
                ]}))
            }
        }),
    ))
    .await;
    remote
        .inner
        .store
        .bind_web_tunnel(&credentials(relay), None)
        .await
        .unwrap();
    let older = tokio::spawn({
        let remote = remote.clone();
        async move { remote.environments().await }
    });
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    remote.web_tunnel_logout().await.unwrap();
    resume.notify_one();
    assert!(older.await.unwrap().is_err());
}

#[tokio::test]
async fn discovery_rejects_foreign_ambiguous_or_unrelated_addresses() {
    for (id, path) in [
        ("one", "/m/two"),
        ("one", "/m/one?token=private-token"),
        ("one", "/m/one#secret"),
        ("one", "/m/../m/one"),
        ("one", "/m/%6fne"),
        ("one", "https://other.example/m/one"),
        ("../one", "/m/../one"),
        ("a/b", "/m/a/b"),
    ] {
        let relay = server(Router::new().route(
            "/api/environments",
            get(move |headers: axum::http::HeaderMap| async move {
                let host = headers["host"].to_str().unwrap();
                let url = if path.starts_with('/') {
                    format!("http://{host}{path}")
                } else {
                    path.to_string()
                };
                Json(json!({"environments":[{"id":id,"name":"First","online":true,"url":url}]}))
            }),
        ))
        .await;
        let result = environments(&credentials(relay)).await;
        let Err(error) = result else {
            panic!("accepted an unsafe machine link for {id}")
        };
        assert!(!error.to_string().contains("private-token"));
    }
}

pub(super) async fn ready(
    ws: WebSocketUpgrade,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    let host = headers["host"].to_str().unwrap().to_owned();
    ws.on_upgrade(move |mut socket| async move {
        let frame =
            json!({"type":"ready","machine_id":"m-test","url":format!("http://{host}/m/m-test")});
        socket
            .send(axum::extract::ws::Message::Text(frame.to_string().into()))
            .await
            .unwrap();
        while socket.recv().await.is_some() {}
    })
}

#[tokio::test]
async fn the_bound_machine_must_answer_a_fresh_token_free_probe() {
    let remote = remote_control().await;
    let relay = server(Router::new().route("/tunnel/connect", get(ready)).route(
        "/m/m-test/.well-known/queryone/environment",
        get(|headers: axum::http::HeaderMap| async move {
            assert!(!headers.contains_key(header::AUTHORIZATION));
            assert!(!headers.contains_key(header::COOKIE));
            Json(json!({"id":"m-test"}))
        }),
    ))
    .await;
    assert!(remote.retry_web_tunnel().await.is_err());
    bind(&remote, relay).await;
    wait_phase(&remote, "connected").await;
    remote.check_web_tunnel().await.unwrap();
    let result = status(&remote).await;
    assert_eq!(result["reachability"]["status"], "reachable");
    assert!(result["reachability"]["checked_at_ms"].is_number());
    remote.web_tunnel_logout().await.unwrap();
    assert_eq!(status(&remote).await["reachability"]["cause"], "not_linked");
    assert!(remote.retry_web_tunnel().await.is_err());
    remote.disable().await.unwrap();
}

#[tokio::test]
async fn environment_probe_rejects_redirects_and_mismatched_machine_descriptors() {
    use axum::response::Redirect;
    for router in [
        Router::new()
            .route(
                "/m/m-test/.well-known/queryone/environment",
                get(|| async { Redirect::temporary("/different") }),
            )
            .route("/different", get(|| async { Json(json!({"id":"m-test"})) })),
        Router::new().route(
            "/m/m-test/.well-known/queryone/environment",
            get(|| async { Json(json!({"id":"other"})) }),
        ),
    ] {
        let remote = remote_control().await;
        let relay = server(router.route("/tunnel/connect", get(ready))).await;
        bind(&remote, relay).await;
        wait_phase(&remote, "connected").await;
        remote.check_web_tunnel().await.unwrap();
        assert_eq!(
            status(&remote).await["reachability"]["cause"],
            "unexpected_response"
        );
        remote.disable().await.unwrap();
    }
}

#[tokio::test]
async fn a_slow_probe_on_the_old_tunnel_cannot_overwrite_a_replacement() {
    let remote = remote_control().await;
    let started = Arc::new(tokio::sync::Notify::new());
    let relay = server(Router::new().route("/tunnel/connect", get(ready)).route(
        "/m/m-test/.well-known/queryone/environment",
        get({
            let started = started.clone();
            move || async move {
                started.notify_one();
                tokio::time::sleep(Duration::from_secs(20)).await;
                StatusCode::BAD_GATEWAY
            }
        }),
    ))
    .await;
    bind(&remote, relay).await;
    wait_phase(&remote, "connected").await;
    let checking = tokio::spawn({
        let remote = remote.clone();
        async move { remote.check_web_tunnel().await }
    });
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    remote.retry_web_tunnel().await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(2), checking)
        .await
        .unwrap()
        .unwrap();
    let replacement = wait_phase(&remote, "connected").await;
    assert!(replacement["reachability"]["checked_at_ms"].is_null());
    assert_eq!(replacement["attempt"], 1);
    remote.disable().await.unwrap();
}
