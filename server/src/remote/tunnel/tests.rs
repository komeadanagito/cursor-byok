//! Runs each tunnel scenario with a private in-memory store and loopback relay.
mod account;
mod activity;
mod discovery;
mod enrollment;
mod lifecycle;
mod multiplex;
mod unlink;

use std::{sync::Arc, time::Duration};

use axum::{
    extract::WebSocketUpgrade,
    http::{header, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;

use crate::{
    cursor::{conversation::UpstreamRetries, transport::MessageModes},
    remote::{relay::Relay, sessions::Sessions, ssh::SshChats, RemoteControl},
    store::{Store, WebTunnelSettings},
};

async fn remote_control() -> RemoteControl {
    with_store(Store::connect("sqlite::memory:").await.unwrap())
}

fn with_store(store: Store) -> RemoteControl {
    let relay = Relay::default();
    let sessions = Sessions::new(
        relay.clone(),
        MessageModes::default(),
        SshChats::new(store.clone(), None),
        UpstreamRetries::default(),
    );
    RemoteControl::build(store, None, relay, sessions)
}

async fn server(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

fn credentials(server_url: String) -> WebTunnelSettings {
    WebTunnelSettings {
        server_url,
        token: "private-token".into(),
        machine_id: "m-test".into(),
        email: "demo@example.test".into(),
    }
}

async fn bind(remote: &RemoteControl, server_url: String) {
    remote
        .inner
        .store
        .bind_web_tunnel(&credentials(server_url), None)
        .await
        .unwrap();
    remote.enable().await.unwrap();
}

async fn status(remote: &RemoteControl) -> Value {
    let status = serde_json::to_value(remote.status().await.unwrap()).unwrap();
    assert!(!status.to_string().contains("private-token"));
    status["web_tunnel"].clone()
}

async fn wait_phase(remote: &RemoteControl, phase: &str) -> Value {
    for _ in 0..100 {
        let state = status(remote).await;
        if state["phase"] == phase {
            return state;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("expected {phase}, received {}", status(remote).await);
}
