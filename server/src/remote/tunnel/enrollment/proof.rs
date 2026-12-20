//! Signs short-lived host-request and link proofs with this computer's local Ed25519 identity.
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{remote::computer_name, store::RemoteIdentity, Error, Result};

const HOST_TYPE: &str = "t3-env-host-request+jwt";
const LINK_TYPE: &str = "t3-env-link+jwt";

// T3 shared/hostRequest.ts binds the code to the relay-issued ID and SPKI thumbprint.
pub(in crate::remote::tunnel) fn request_code(request_id: &str, thumbprint: &str) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let hash = Sha256::digest(format!("t3-host-request-code-v1:{request_id}:{thumbprint}"));
    let bits = hash[..5]
        .iter()
        .fold(0_u64, |bits, byte| (bits << 8) | u64::from(*byte));
    let mut code = String::with_capacity(9);
    for index in (0..8).rev() {
        if index == 3 {
            code.push('-');
        }
        code.push(char::from(ALPHABET[((bits >> (index * 5)) & 31) as usize]));
    }
    code
}

pub(super) struct Signer {
    key: Ed25519KeyPair,
    public: String,
    environment_id: String,
    thumbprint: String,
    client_key: String,
}

pub(super) enum Action<'a> {
    Create(&'a str),
    Poll(&'a str),
    Cancel(&'a str),
    Link {
        request_id: &'a str,
        challenge: &'a str,
    },
}

impl Signer {
    pub(super) fn new(identity: &RemoteIdentity) -> Result<Self> {
        let key = Ed25519KeyPair::from_seed_unchecked(&identity.key)
            .map_err(|_| Error::Config("cannot open the web tunnel host signing key".into()))?;
        // ring returns the raw key. The relay hashes RFC 8410 SubjectPublicKeyInfo,
        // including the Ed25519 OID and the unused-bits byte of the BIT STRING.
        let mut der = Vec::from([
            0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
        ]);
        der.extend_from_slice(key.public_key().as_ref());
        let digest = Sha256::digest(&der);
        Ok(Self {
            key,
            public: format!(
                "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----",
                STANDARD.encode(&der)
            ),
            environment_id: hex::encode(digest),
            thumbprint: URL_SAFE_NO_PAD.encode(digest),
            client_key: hex::encode(Sha256::digest(identity.key)),
        })
    }

    pub(super) fn code(&self, request_id: &str) -> String {
        request_code(request_id, &self.thumbprint)
    }

    pub(super) fn proof(&self, origin: &str, action: Action<'_>) -> Result<String> {
        let now = chrono::Utc::now().timestamp();
        let mut claims = json!({
            "iss":format!("t3-env:{}",self.environment_id),
            "sub":self.environment_id,
            "aud":origin,
            "jti":Uuid::new_v4().to_string(),
            "iat":now,
            "exp":now+300,
            "environmentId":self.environment_id,
            "environmentPublicKey":self.public,
        });
        let kind = match action {
            Action::Create(address) => {
                let name = computer_name().trim().chars().take(128).collect::<String>();
                claims["action"] = json!("create");
                claims["address"] = json!(address);
                claims["managedTunnelsEnabled"] = json!(true);
                claims["reported"] = json!({
                    "hostName":if name.is_empty() {"unknown"} else {name.as_str()},
                    "platform":std::env::consts::OS,
                    "arch":std::env::consts::ARCH,
                    "version":env!("CARGO_PKG_VERSION"),
                });
                HOST_TYPE
            }
            Action::Poll(id) | Action::Cancel(id) => {
                claims["action"] = json!(if matches!(action, Action::Poll(_)) {
                    "poll"
                } else {
                    "cancel"
                });
                claims["requestId"] = json!(id);
                HOST_TYPE
            }
            Action::Link {
                request_id,
                challenge,
            } => {
                claims["requestId"] = json!(request_id);
                claims["challenge"] = json!(challenge);
                claims["clientKey"] = json!(self.client_key);
                LINK_TYPE
            }
        };
        let encode =
            |value: &Value| serde_json::to_vec(value).map(|bytes| URL_SAFE_NO_PAD.encode(bytes));
        let header = encode(&json!({"alg":"EdDSA","typ":kind}))?;
        let signed = format!("{header}.{}", encode(&claims)?);
        let signature = self.key.sign(signed.as_bytes());
        Ok(format!(
            "{signed}.{}",
            URL_SAFE_NO_PAD.encode(signature.as_ref())
        ))
    }
}
