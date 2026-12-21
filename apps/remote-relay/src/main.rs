//! Starts one self-hosted QueryOne relay for an explicitly configured identity service.
use queryone_remote_relay::{ApnsOptions, FcmOptions, FcmServiceAccount, RelayPushOptions};
use std::{
    env,
    error::Error,
    fs::{self, OpenOptions},
    net::SocketAddr,
    path::PathBuf,
};
use tokio::net::TcpListener;

type StartupError = Box<dyn Error + Send + Sync>;

fn required(name: &str) -> Result<String, StartupError> {
    env::var(name)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("{name} is required to start the QueryOne relay").into())
}

fn optional(name: &str) -> Option<String> {
    env::var(name).ok().filter(|s| !s.trim().is_empty())
}

fn load_push_options() -> Result<RelayPushOptions, StartupError> {
    let fcm = match optional("QUERYONE_FCM_SERVICE_ACCOUNT_PATH") {
        Some(path) => {
            let raw = fs::read_to_string(&path)
                .map_err(|err| format!("failed to read FCM service account {path}: {err}"))?;
            let account: FcmServiceAccount = serde_json::from_str(&raw)
                .map_err(|err| format!("invalid FCM service account JSON {path}: {err}"))?;
            Some(FcmOptions {
                project_id: account.project_id,
                client_email: account.client_email,
                private_key: account.private_key,
                token_url_override: None,
                send_url_override: None,
            })
        }
        None => None,
    };
    let apns = match optional("QUERYONE_APNS_KEY_PATH") {
        Some(path) => {
            let key_pem = fs::read_to_string(&path)
                .map_err(|err| format!("failed to read APNs key {path}: {err}"))?;
            Some(ApnsOptions {
                key_id: required("QUERYONE_APNS_KEY_ID")?,
                team_id: required("QUERYONE_APNS_TEAM_ID")?,
                default_bundle_id: optional("QUERYONE_APNS_BUNDLE_ID")
                    .unwrap_or_else(|| "com.queryone.remote".to_owned()),
                default_sandbox: matches!(
                    optional("QUERYONE_APNS_SANDBOX").as_deref(),
                    Some("1" | "true" | "TRUE")
                ),
                key_pem,
                host_override: None,
            })
        }
        None => None,
    };
    Ok(RelayPushOptions { fcm, apns })
}

#[tokio::main]
async fn main() -> Result<(), StartupError> {
    let auth = required("QUERYONE_RELAY_AUTH_URL")?;
    let public = required("QUERYONE_RELAY_PUBLIC_URL")?;
    let directory = PathBuf::from(required("QUERYONE_RELAY_DATA_DIR")?);
    let push = load_push_options()?;
    let listen: SocketAddr = env::var("QUERYONE_RELAY_LISTEN")
        .unwrap_or_else(|_| "127.0.0.1:8090".to_owned())
        .parse()
        .map_err(|_| "QUERYONE_RELAY_LISTEN must be an IP address and port")?;
    fs::create_dir_all(&directory)?;
    // Online state is process-local. A second owner would silently split active sockets.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join("relay.lock"))?;
    lock.try_lock()
        .map_err(|cause| format!("relay data directory already in use or unavailable: {cause}"))?;
    let app = queryone_remote_relay::router_with_push(&public, &auth, &directory, push).await?;
    let listener = TcpListener::bind(listen).await?;
    eprintln!("QueryOne relay listening on {}", listener.local_addr()?);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    Ok(())
}
