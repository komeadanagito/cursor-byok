//! Exercises the public HTTP interface against an isolated QueryOne login server.
pub mod cloud;
pub mod process;
pub mod proof;

use std::{net::SocketAddr, path::Path};

use axum::{http::StatusCode, routing::post, Json, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::{SinkExt, StreamExt};
use reqwest::Client;
use serde_json::{json, Value};
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::{timeout, Duration},
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
    MaybeTlsStream, WebSocketStream,
};

pub type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub struct Server {
    pub url: String,
    pub http: Client,
    task: Option<JoinHandle<()>>,
}

impl Server {
    fn serve(listener: TcpListener, app: Router) -> Self {
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        Self {
            url,
            http: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
            task: Some(task),
        }
    }

    pub fn external(url: String, http: Client) -> Self {
        Self {
            url,
            http,
            task: None,
        }
    }

    pub async fn start(auth: &Server, data: &Path) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = queryone_remote_relay::router(&url, &auth.url, data)
            .await
            .unwrap();
        Self::serve(listener, app)
    }

    pub async fn behind_tls_proxy(auth: &Server, data: &Path) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let app = queryone_remote_relay::router("https://relay.example.org", &auth.url, data)
            .await
            .unwrap();
        Self::serve(listener, app)
    }

    pub async fn identity() -> Self {
        let routes = Router::new()
            .route("/api/v1/auth/login", post(|Json(body): Json<Value>| async move {
                assert!(body.get("client_key").is_none());
                assert!(body.get("machine_name").is_none());
                assert!(body.get("user").is_none());
                if body["password"] != "queryone-password" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({"code":401,"message":"queryone-password"})));
                }
                let data = match body["email"].as_str().unwrap() {
                    "a@example.org" | "verified-1@example.org" => identity(1),
                    "b@example.org" | "verified-2@example.org" => identity(2),
                    "two@example.org" | "verified-3@example.org" => json!({"requires_2fa": true, "temp_token":"short-lived-otp", "user_email_masked":"t***@example.org"}),
                    "malformed@example.org" => json!({"user":{"id":1,"email":"a@example.org"}}),
                    _ => panic!("unexpected account")
                };
                (StatusCode::OK, Json(json!({"code":0,"message":"success","data":data})))
            }))
            .route("/api/v1/auth/login/2fa", post(|Json(body): Json<Value>| async move {
                if body == json!({"temp_token":"short-lived-otp","totp_code":"123456"}) {
                    (StatusCode::OK, Json(json!({"code":0,"data":identity(3)})))
                } else {
                    (StatusCode::BAD_REQUEST, Json(json!({"code":400, "message":"invalid TOTP"})))
                }
            }));
        Self::serve(TcpListener::bind("127.0.0.1:0").await.unwrap(), routes)
    }

    pub async fn login(&self, account: &str, key: &str) -> Value {
        let response = self.http.post(format!("{}/auth/device-login", self.url))
            .json(&json!({"email":format!("{account}@example.org"),"password":"queryone-password","client_key":key.repeat(64),"machine_name":format!("Host {key}")}))
            .send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        response.json().await.unwrap()
    }

    pub async fn list(&self, token: &str) -> reqwest::Response {
        self.http
            .get(format!("{}/api/environments", self.url))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
    }

    pub async fn logout(&self, token: &str) -> reqwest::Response {
        self.http
            .post(format!("{}/auth/device-logout", self.url))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
    }

    pub async fn host(&self, auth: &Value) -> Ws {
        let mut request = format!("{}/tunnel/connect", self.url.replace("http://", "ws://"))
            .into_client_request()
            .unwrap();
        request.headers_mut().insert(
            "Authorization",
            format!("Bearer {}", auth["token"].as_str().unwrap())
                .parse()
                .unwrap(),
        );
        request.headers_mut().insert(
            "x-machine-name",
            STANDARD.encode("示例设备").parse().unwrap(),
        );
        let (mut socket, _) = connect_async(request).await.unwrap();
        assert_eq!(
            read(&mut socket).await,
            json!({
                "type": "ready",
                "machine_id": auth["machine_id"],
                "url": self.url.clone() + "/m/" + auth["machine_id"].as_str().unwrap(),
                "agent_activity": true
            })
        );
        socket
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

fn identity(user: i64) -> Value {
    json!({"access_token":"private-access","refresh_token":"private-refresh","token_type":"Bearer","user":{"id":user,"email":format!("verified-{user}@example.org")}})
}

pub async fn read(socket: &mut Ws) -> Value {
    loop {
        let message = timeout(Duration::from_secs(3), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(text) = message {
            return serde_json::from_str(text.as_str()).unwrap();
        }
    }
}

pub async fn send(socket: &mut Ws, message: Value) {
    socket
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
}
