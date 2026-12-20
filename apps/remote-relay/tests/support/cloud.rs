//! Drives the browser account API with explicit cookie and CSRF rotation.
use reqwest::{RequestBuilder, Response};
use serde_json::{json, Value};

use super::Server;

pub struct Browser {
    pub cookie: String,
    pub csrf: String,
    pub data: Value,
}

pub async fn body(response: Response, code: u16) -> Value {
    assert_eq!(response.status(), code, "{}", response.url().path());
    assert_eq!(response.headers()["cache-control"], "no-store");
    let value = response.json::<Value>().await.unwrap();
    for secret in ["private-", "queryone-password", "short-lived-otp"] {
        assert!(!value.to_string().contains(secret));
    }
    if code >= 400 {
        assert!(value["error"].is_string());
    }
    value
}

impl Browser {
    pub async fn start(relay: &Server) -> Self {
        let response = relay
            .http
            .get(format!("{}/api/cloud/session", relay.url))
            .send()
            .await
            .unwrap();
        let session = Self::issued(response).await;
        assert!(session.data["user"].is_null());
        assert_eq!(session.data["environments"], json!([]));
        session
    }

    pub async fn issued(response: Response) -> Self {
        assert_eq!(response.status(), 200);
        let raw = response.headers()["set-cookie"].to_str().unwrap();
        for flag in ["HttpOnly", "SameSite=Strict", "Path=/", "Max-Age=900"] {
            assert!(raw.contains(flag));
        }
        let cookie = raw.split(';').next().unwrap().to_owned();
        let data = body(response, 200).await;
        assert!(!data.to_string().contains(cookie.split_once('=').unwrap().1));
        assert!(data["expires_at_ms"].as_i64().unwrap() > 0);
        let csrf = data["csrf_token"].as_str().unwrap().to_owned();
        assert!(csrf.len() >= 32);
        Self { cookie, csrf, data }
    }

    pub fn post(&self, relay: &Server, path: &str, data: Value) -> RequestBuilder {
        relay
            .http
            .post(format!("{}/api/cloud/{path}", relay.url))
            .header("origin", &relay.url)
            .header("cookie", &self.cookie)
            .header("x-queryone-csrf", &self.csrf)
            .json(&data)
    }

    pub async fn action(&self, relay: &Server, path: &str, data: Value, expected: u16) -> Value {
        body(self.post(relay, path, data).send().await.unwrap(), expected).await
    }

    pub async fn success(&self, relay: &Server, path: &str, data: Value) -> Self {
        let session = Self::issued(self.post(relay, path, data).send().await.unwrap()).await;
        assert_ne!(session.cookie, self.cookie);
        assert_ne!(session.csrf, self.csrf);
        session
    }

    pub async fn refresh(&self, relay: &Server) -> Value {
        let response = relay
            .http
            .get(format!("{}/api/cloud/session", relay.url))
            .header("cookie", &self.cookie)
            .send()
            .await
            .unwrap();
        body(response, 200).await
    }
}

pub fn login(account: &str) -> Value {
    json!({"email":format!("{account}@example.org"),"password":"queryone-password"})
}

pub fn verify(challenge: &Value) -> Value {
    json!({"temp_token":challenge["temp_token"],"totp_code":"123456"})
}

pub async fn otp_host(relay: &Server, key: &str) -> Value {
    let challenge = relay.login("two", key).await;
    let mut payload = verify(&challenge);
    payload["client_key"] = json!(key.repeat(64));
    payload["machine_name"] = json!("Verified Host");
    body(
        relay
            .http
            .post(format!("{}/auth/device-login/2fa", relay.url))
            .json(&payload)
            .send()
            .await
            .unwrap(),
        200,
    )
    .await
}
