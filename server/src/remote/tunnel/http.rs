//! Exchanges QueryOne account credentials and lists the machines the relay actually advertised.
use std::{collections::HashSet, time::Duration};

use reqwest::{Client, Response, StatusCode};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use url::Url;

use super::{
    origin::{loopback, matches_machine, valid_machine_id, validate_server_url},
    retry::Failure,
};
use crate::{store::WebTunnelSettings, Error, Result};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RELAY_RESPONSE: usize = 1024 * 1024;

// The management endpoint returns only a binding summary, never the machine bearer.
pub(in crate::remote) enum Login {
    Bound {
        machine_id: String,
        token: String,
        email: String,
    },
    Requires2fa {
        temp_token: String,
        user_email_masked: String,
    },
}

#[derive(Debug, Serialize, Default)]
pub struct Environments {
    pub supported: bool,
    pub environments: Vec<Environment>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Environment {
    pub id: String,
    pub name: String,
    pub online: bool,
    pub url: String,
    #[serde(default)]
    pub activity: ActivityCounts,
}

#[derive(Debug, Deserialize, Serialize, Default)]
pub struct ActivityCounts {
    running: u32,
    waiting_for_approval: u32,
    waiting_for_input: u32,
    completed: u32,
    failed: u32,
}

pub(super) fn client(origin: &Url) -> Result<Client> {
    let mut builder = Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none());
    if loopback(origin) {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|_| Error::Config("cannot create web tunnel HTTP client".into()))
}

pub(super) fn request_error(error: reqwest::Error) -> Error {
    let message = if error.is_timeout() {
        "web tunnel relay did not respond in time"
    } else if error.is_connect() {
        "cannot connect to web tunnel relay"
    } else {
        "web tunnel relay request failed"
    };
    Error::Provider(message.into())
}

pub(super) async fn json<T: DeserializeOwned>(mut response: Response) -> Result<T> {
    if !response.status().is_success() {
        let error = Failure::http(response.status(), response.headers());
        return Err(Error::Provider(error.message.into()));
    }
    let mut body = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(request_error)? {
        if bytes.len() > MAX_RELAY_RESPONSE - body.len() {
            return Err(Error::Provider(
                "web tunnel relay response exceeds 1 MiB".into(),
            ));
        }
        body.extend_from_slice(&bytes);
    }
    serde_json::from_slice(&body)
        .map_err(|_| Error::Provider("invalid web tunnel relay response".into()))
}

pub(super) fn credential_is_valid(token: &str) -> bool {
    !token.is_empty() && token.len() <= 8192 && token.bytes().all(|byte| byte.is_ascii_graphic())
}

pub(in crate::remote) async fn login(
    server_url: &str,
    email: &str,
    password: &str,
    client_key: &str,
    machine_name: &str,
) -> Result<Login> {
    let base = validate_server_url(server_url)?;
    let response = client(&base)?
        .post(format!("{base}auth/device-login"))
        .json(&serde_json::json!({
            "email": email.trim(),
            "password": password,
            "client_key": client_key,
            "machine_name": machine_name,
        }))
        .send()
        .await
        .map_err(request_error)?;
    parse_login_response(response).await
}

pub(in crate::remote) async fn login_2fa(
    server_url: &str,
    temp_token: &str,
    totp_code: &str,
    client_key: &str,
    machine_name: &str,
) -> Result<Login> {
    let base = validate_server_url(server_url)?;
    let response = client(&base)?
        .post(format!("{base}auth/device-login/2fa"))
        .json(&serde_json::json!({
            "temp_token": temp_token.trim(),
            "totp_code": totp_code.trim(),
            "client_key": client_key,
            "machine_name": machine_name,
        }))
        .send()
        .await
        .map_err(request_error)?;
    parse_login_response(response).await
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LoginResponse {
    requires_2fa: bool,
    temp_token: String,
    user_email_masked: String,
    email: String,
    machine_id: String,
    token: String,
}

pub(super) async fn parse_login_response(resp: Response) -> Result<Login> {
    let value: LoginResponse = json(resp).await?;
    if value.requires_2fa {
        if !credential_is_valid(&value.temp_token) {
            return Err(Error::Provider(
                "web tunnel verification requires a temporary token".into(),
            ));
        }
        return Ok(Login::Requires2fa {
            temp_token: value.temp_token,
            user_email_masked: value.user_email_masked,
        });
    }
    if !valid_machine_id(&value.machine_id)
        || !credential_is_valid(&value.token)
        || value.email.trim().is_empty()
    {
        return Err(Error::Provider(
            "web tunnel login requires a machine ID, bearer and email".into(),
        ));
    }
    Ok(Login::Bound {
        machine_id: value.machine_id,
        token: value.token,
        email: value.email,
    })
}

pub(in crate::remote) async fn logout(server_url: &str, token: &str) {
    let Ok(base) = validate_server_url(server_url) else {
        return;
    };
    let Ok(client) = client(&base) else { return };
    let _ = client
        .post(format!("{base}auth/device-logout"))
        .timeout(Duration::from_secs(5))
        .bearer_auth(token)
        .send()
        .await;
}

pub(in crate::remote) async fn environments(settings: &WebTunnelSettings) -> Result<Environments> {
    #[derive(Deserialize)]
    struct Directory {
        environments: Vec<Environment>,
    }
    if !settings.is_bound() {
        return Ok(Environments::default());
    }
    let base = validate_server_url(&settings.server_url)?;
    let response = client(&base)?
        .get(format!("{base}api/environments"))
        .bearer_auth(&settings.token)
        .send()
        .await
        .map_err(request_error)?;
    if matches!(
        response.status(),
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
    ) {
        return Ok(Environments::default());
    }
    let Directory { environments } = json(response).await?;
    // As in T3 relay/discovery.ts, a machine ID and its endpoint must describe the same machine.
    let mut ids = HashSet::with_capacity(environments.len());
    for environment in &environments {
        if !ids.insert(&environment.id)
            || !matches_machine(&base, &environment.id, &environment.url)
            || environment.name.trim().is_empty()
            || environment.name.chars().count() > 128
            || environment.name.chars().any(char::is_control)
        {
            return Err(Error::Provider(
                "invalid web tunnel environment descriptor".into(),
            ));
        }
    }
    Ok(Environments {
        supported: true,
        environments,
    })
}
