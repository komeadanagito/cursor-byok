//! Restricts relay credentials and advertised machine links to their configured origin.
use url::Url;

use crate::{Error, Result};

// T3 relayUrl.ts and publicConfig.ts permit plaintext only for a local test or development app.
pub(super) fn loopback(url: &Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
}

pub(in crate::remote) fn validate_server_url(input: &str) -> Result<Url> {
    let invalid = || {
        Error::Config("web tunnel server must be an HTTPS origin or loopback HTTP origin without credentials, path, query, or fragment".into())
    };
    let raw = input.trim();
    let mut url = Url::parse(raw).map_err(|_| invalid())?;
    let (_, authority) = raw.split_once("://").ok_or_else(invalid)?;
    if !(url.scheme() == "https" || (url.scheme() == "http" && loopback(&url)))
        || url.host_str().is_none()
        || url.port() == Some(0)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.path().bytes().all(|b| b == b'/')
        || authority.trim_end_matches('/').contains(['/', '\\', '@'])
        || raw.chars().any(char::is_whitespace)
    {
        return Err(invalid());
    }
    url.set_path("/");
    Ok(url)
}

pub(super) fn valid_machine_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

// Compare the wire address before a URL parser can erase dot segments or decode separators.
pub(super) fn matches_machine(origin: &Url, id: &str, link: &str) -> bool {
    valid_machine_id(id) && link == format!("{origin}m/{id}")
}
