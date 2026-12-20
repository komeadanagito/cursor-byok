//! Holds expiring pairing links and single-use approvals for this tunnel lifetime.
use std::time::{Duration, Instant};

use serde::Serialize;
use uuid::Uuid;

use super::{hash, secret};

const LIFETIME: Duration = Duration::from_secs(5 * 60);
const MAX_REQUESTS: usize = 10;
const ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

#[derive(Clone, Debug, Serialize)]
pub struct Pairing {
    pub id: String,
    pub expires_at_ms: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Approval {
    pub id: String,
    pub name: String,
    pub code: String,
    pub expires_at_ms: i64,
}

pub(crate) struct Issued {
    pub code: String,
    pub pairing: Pairing,
}

#[derive(Serialize)]
pub(crate) struct Ticket {
    pub claim: String,
    pub code: String,
    pub expires_at_ms: i64,
}

struct Link {
    summary: Pairing,
    digest: [u8; 32],
    expires: Instant,
}

pub(super) struct Request {
    pub approval: Approval,
    pub device: Option<String>,
    pub decision: Option<bool>,
    digest: [u8; 32],
    expires: Instant,
}

#[derive(Default)]
pub(super) struct Grants {
    link: Option<Link>,
    pub requests: Vec<Request>,
    starts: Vec<Instant>,
}

// T3 PairingGrantStore and auth.ts use 32 symbols, so five uniform bits suffice.
fn display_code(digest: &[u8], length: usize) -> String {
    digest
        .iter()
        .take(length)
        .map(|byte| ALPHABET[(byte & 31) as usize] as char)
        .collect()
}

fn deadline() -> i64 {
    chrono::Utc::now().timestamp_millis() + LIFETIME.as_millis() as i64
}

impl Grants {
    pub fn issue(&mut self) -> Issued {
        let code = display_code(&hash(&secret()), 12);
        let pairing = Pairing {
            id: Uuid::new_v4().to_string(),
            expires_at_ms: deadline(),
        };
        self.link = Some(Link {
            summary: pairing.clone(),
            digest: hash(&code),
            expires: Instant::now() + LIFETIME,
        });
        Issued { code, pairing }
    }

    pub fn prune(&mut self) {
        let now = Instant::now();
        if self.link.as_ref().is_some_and(|link| link.expires <= now) {
            self.link = None;
        }
        self.requests.retain(|request| request.expires > now);
        self.starts
            .retain(|time| now.duration_since(*time) < Duration::from_secs(60));
    }

    pub fn pairing(&self) -> Option<Pairing> {
        self.link.as_ref().map(|link| link.summary.clone())
    }

    pub fn accepts(&self, code: &str) -> bool {
        if code.len() > 64 {
            return false;
        }
        let normalized: String = code
            .chars()
            .filter(|ch| !ch.is_ascii_whitespace() && *ch != '-')
            .map(|ch| ch.to_ascii_uppercase())
            .collect();
        self.link
            .as_ref()
            .is_some_and(|link| link.digest == hash(&normalized))
    }

    pub fn revoke(&mut self, id: &str) -> bool {
        if self.link.as_ref().is_some_and(|link| link.summary.id == id) {
            self.link = None;
            return true;
        }
        false
    }

    pub fn request(&mut self, name: String, device: Option<String>) -> Option<Ticket> {
        self.prune();
        if self.requests.len() >= MAX_REQUESTS || self.starts.len() >= 20 {
            return None;
        }
        self.starts.push(Instant::now());
        let claim = secret();
        let digest = hash(&claim);
        // Only the requesting browser gets the claim. The visible code is a comparison hint.
        let mut code = display_code(&digest, 8);
        code.insert(4, '-');
        let expires_at_ms = deadline();
        let approval = Approval {
            id: Uuid::new_v4().to_string(),
            name,
            code: code.clone(),
            expires_at_ms,
        };
        self.requests.push(Request {
            approval,
            device,
            decision: None,
            digest,
            expires: Instant::now() + LIFETIME,
        });
        Some(Ticket {
            claim,
            code,
            expires_at_ms,
        })
    }

    pub fn decide(&mut self, id: &str, allow: bool) -> bool {
        self.prune();
        let Some(request) = self
            .requests
            .iter_mut()
            .find(|request| request.approval.id == id && request.decision.is_none())
        else {
            return false;
        };
        request.decision = Some(allow);
        true
    }

    pub fn claimant(&mut self, claim: &str) -> Option<usize> {
        self.prune();
        let digest = hash(claim);
        self.requests
            .iter()
            .position(|request| request.digest == digest)
    }

    pub fn forget(&mut self, device: Option<&str>) {
        if let Some(id) = device {
            self.requests
                .retain(|request| request.device.as_deref() != Some(id));
        }
    }

    #[cfg(test)]
    pub fn expire(&mut self) {
        if let Some(link) = self.link.as_mut() {
            link.expires = Instant::now();
        }
        for request in &mut self.requests {
            request.expires = Instant::now();
        }
    }
}
