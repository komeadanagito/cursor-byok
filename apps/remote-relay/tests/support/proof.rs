//! Signs the original T3 HostEnrollment claims from a disposable Ed25519 key.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::UNIX_EPOCH;
use uuid::Uuid;

use super::{cloud::body, Server};

pub struct Host {
    key: Ed25519KeyPair,
    der: Vec<u8>,
}

impl Host {
    pub fn new() -> Self {
        let key = Ed25519KeyPair::from_seed_unchecked(&rand::random::<[u8; 32]>()).unwrap();
        let mut der = hex::decode("302a300506032b6570032100").unwrap();
        der.extend_from_slice(key.public_key().as_ref());
        Self { key, der }
    }

    pub fn thumbprint(&self) -> String {
        B64.encode(Sha256::digest(&self.der))
    }

    pub fn claims(&self, relay: &Server, extra: Value) -> Value {
        let now = UNIX_EPOCH.elapsed().unwrap().as_secs();
        let id = hex::encode(Sha256::digest(&self.der));
        let public = pem::encode(&pem::Pem::new("PUBLIC KEY", self.der.clone()));
        let mut claims = json!({
            "iss":format!("t3-env:{id}"),"sub":id,"aud":relay.url,
            "jti":Uuid::new_v4().to_string(),"iat":now,"exp":now+300,
            "environmentId":id,"environmentPublicKey":public.trim()
        });
        claims
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        claims
    }

    pub fn sign(&self, claims: &Value) -> String {
        let typ = if claims.get("challenge").is_some() {
            "t3-env-link+jwt"
        } else {
            "t3-env-host-request+jwt"
        };
        let header = B64.encode(json!({"alg":"EdDSA","typ":typ}).to_string());
        let data = B64.encode(claims.to_string());
        let input = format!("{header}.{data}");
        let signature = B64.encode(self.key.sign(input.as_bytes()).as_ref());
        format!("{input}.{signature}")
    }

    pub fn create(&self, relay: &Server, address: &str) -> String {
        self.sign(&self.claims(relay,json!({
            "action":"create","address":address,"managedTunnelsEnabled":true,
            "reported":{"hostName":"我的电脑","platform":"macos","arch":"aarch64","version":"1.0"}
        })))
    }

    pub fn proof(&self, relay: &Server, id: &str, action: &str) -> String {
        self.sign(&self.claims(relay, json!({"action":action,"requestId":id})))
    }

    pub fn link(&self, relay: &Server, id: &str, challenge: &Value) -> String {
        self.sign(&self.claims(
            relay,
            json!({"requestId":id,"challenge":challenge,"clientKey":"a".repeat(64)}),
        ))
    }
}

pub async fn request(relay: &Server, suffix: &str, proof: &str, expected: u16) -> Value {
    body(
        relay
            .http
            .post(format!("{}/v1/host-requests{suffix}", relay.url))
            .json(&json!({"proof":proof}))
            .send()
            .await
            .unwrap(),
        expected,
    )
    .await
}
