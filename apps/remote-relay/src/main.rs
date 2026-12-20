//! Starts one self-hosted QueryOne relay for an explicitly configured identity service.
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

#[tokio::main]
async fn main() -> Result<(), StartupError> {
    let auth = required("QUERYONE_RELAY_AUTH_URL")?;
    let public = required("QUERYONE_RELAY_PUBLIC_URL")?;
    let directory = PathBuf::from(required("QUERYONE_RELAY_DATA_DIR")?);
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
    let app = queryone_remote_relay::router(&public, &auth, &directory).await?;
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
