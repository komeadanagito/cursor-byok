//! Verifies T3 EdDSA host-request and link JWTs before any state transition.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use spki::{der::Decode, ObjectIdentifier, SubjectPublicKeyInfoRef};
use time::OffsetDateTime;

use super::INVALID;
use crate::{
    environments::{digest, Hash},
    identity::valid_name,
    Reject,
};

const HOST_TYP: &str = "t3-env-host-request+jwt";
const LINK_TYP: &str = "t3-env-link+jwt";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    alg: String,
    typ: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Reported {
    pub host_name: String,
    platform: String,
    arch: String,
    version: String,
}

impl Reported {
    fn valid(&self) -> bool {
        valid_name(&self.host_name)
            && [&self.platform, &self.arch, &self.version]
                .iter()
                .all(|s| valid_name(s))
            && self.platform.chars().count() <= 32
            && self.arch.chars().count() <= 32
            && self.version.chars().count() <= 64
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Claims {
    iss: String,
    sub: String,
    aud: String,
    jti: String,
    iat: i64,
    exp: i64,
    environment_id: String,
    environment_public_key: String,
    action: Option<String>,
    address: Option<String>,
    managed_tunnels_enabled: Option<bool>,
    reported: Option<Reported>,
    request_id: Option<String>,
    challenge: Option<String>,
    client_key: Option<String>,
}

pub(super) enum Operation {
    Create {
        address: String,
        reported: Reported,
    },
    Poll,
    Cancel,
    Link {
        challenge: String,
        client_key: String,
    },
}

pub(super) struct Verified {
    pub environment_id: String,
    pub public_key: String,
    pub nonce: Hash,
    pub expires: i64,
    pub operation: Operation,
}

fn decode<T: DeserializeOwned>(raw: &str) -> Result<T, Reject> {
    let bytes = URL_SAFE_NO_PAD.decode(raw).map_err(|_| INVALID)?;
    serde_json::from_slice(&bytes).map_err(|_| INVALID)
}

pub(super) fn verify(
    jwt: &str,
    origin: &str,
    request: Option<(&str, &str)>,
) -> Result<Verified, Reject> {
    let (signed, signature) = jwt.rsplit_once('.').ok_or(INVALID)?;
    let (raw_header, raw_claims) = signed.split_once('.').ok_or(INVALID)?;
    let header: Header = decode(raw_header)?;
    let claims: Claims = decode(raw_claims)?;
    let expected = if matches!(request, Some((_, "link"))) {
        LINK_TYP
    } else {
        HOST_TYP
    };
    let now = OffsetDateTime::now_utc().unix_timestamp();
    if header.alg != "EdDSA"
        || header.typ != expected
        || claims.aud != origin
        || claims.sub != claims.environment_id
        || claims.iss != format!("t3-env:{}", claims.environment_id)
        || !valid_name(&claims.jti)
        || claims.iat > now + 60
        || claims.iat < now - 300
        || claims.exp <= now
        || claims.exp <= claims.iat
        || claims.exp > claims.iat.saturating_add(300)
    {
        return Err(INVALID);
    }
    let pem =
        pem::parse(claims.environment_public_key.replace("\\n", "\n")).map_err(|_| INVALID)?;
    let key = SubjectPublicKeyInfoRef::from_der(pem.contents()).map_err(|_| INVALID)?;
    if pem.tag() != "PUBLIC KEY"
        || key.algorithm.oid != ObjectIdentifier::new_unwrap("1.3.101.112")
        || key.algorithm.parameters.is_some()
        || claims.environment_id != hex::encode(Sha256::digest(pem.contents()))
    {
        return Err(INVALID);
    }
    let raw = key.subject_public_key.as_bytes().ok_or(INVALID)?;
    let signature = URL_SAFE_NO_PAD.decode(signature).map_err(|_| INVALID)?;
    UnparsedPublicKey::new(&ED25519, raw)
        .verify(signed.as_bytes(), &signature)
        .map_err(|_| INVALID)?;
    if claims.request_id.as_deref() != request.map(|(id, _)| id) {
        return Err(INVALID);
    }
    let operation = match (request, claims.action.as_deref()) {
        (None, Some("create")) if claims.managed_tunnels_enabled == Some(true) => {
            let reported = claims.reported.filter(Reported::valid).ok_or(INVALID)?;
            let address = claims.address.ok_or(INVALID)?.trim().to_lowercase();
            let (local, domain) = address.split_once('@').ok_or(INVALID)?;
            if local.is_empty()
                || !domain.contains('.')
                || domain.contains('@')
                || address.contains(char::is_whitespace)
                || address.contains(char::is_control)
                || address.chars().count() > 320
            {
                return Err(INVALID);
            }
            Operation::Create { address, reported }
        }
        (Some((_, "poll")), Some("poll")) => Operation::Poll,
        (Some((_, "cancel")), Some("cancel")) => Operation::Cancel,
        (Some((_, "link")), None) => Operation::Link {
            challenge: claims.challenge.ok_or(INVALID)?,
            client_key: claims.client_key.ok_or(INVALID)?,
        },
        _ => return Err(INVALID),
    };
    let nonce = digest(&format!(
        "host-request:{}:{}",
        claims.environment_id, claims.jti
    ));
    Ok(Verified {
        environment_id: claims.environment_id,
        public_key: pem::encode(&pem::Pem::new("PUBLIC KEY", pem.contents()))
            .trim()
            .to_owned(),
        nonce,
        expires: claims.exp,
        operation,
    })
}

pub(super) fn address_hash(address: &str) -> Hash {
    digest(&format!(
        "t3-host-request-address-v1:{}",
        address.trim().to_lowercase()
    ))
}

pub(super) fn thumbprint(environment_id: &str) -> Result<String, Reject> {
    let der_hash = hex::decode(environment_id).map_err(|_| INVALID)?;
    Ok(URL_SAFE_NO_PAD.encode(der_hash))
}

// packages/shared/src/hostRequest.ts: first 40 bits in Crockford base32, pinned across clients.
pub(super) fn code(request_id: &str, thumbprint: &str) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let hash = digest(&format!(
        "t3-host-request-code-v1:{request_id}:{thumbprint}"
    ));
    let bits = hash[..5].iter().fold(0u64, |n, b| (n << 8) | u64::from(*b));
    let mut code = String::with_capacity(9);
    for i in (0..8).rev() {
        if i == 3 {
            code.push('-');
        }
        code.push(ALPHABET[((bits >> (i * 5)) & 31) as usize] as char);
    }
    code
}

#[test]
fn comparison_code_matches_the_upstream_cross_client_fixture() {
    assert_eq!(code("hr_aaaaaaaaaaaaaaaa", "k1"), "CYPP-M4EE");
}
