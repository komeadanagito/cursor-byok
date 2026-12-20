//! Starts isolated loopback processes and forces a crash on drop, even on test failure.
use reqwest::{Client, StatusCode};
use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
use std::{
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::{net::TcpListener, time::sleep};

pub fn command(auth: &str, url: &str, path: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_queryone-remote-relay"));
    command
        .env_clear()
        .env("QUERYONE_RELAY_PUBLIC_URL", url)
        .env("QUERYONE_RELAY_AUTH_URL", auth)
        .env("QUERYONE_RELAY_LISTEN", url.trim_start_matches("http://"))
        .env("QUERYONE_RELAY_DATA_DIR", path)
        .stdout(Stdio::null());
    command
}

pub struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub async fn ready(command: &mut Command, endpoint: &str, client: &Client) -> Process {
    let mut child = Process(command.spawn().expect("start test process"));
    for _ in 0..200 {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "process exited before accepting connections at {endpoint}"
        );
        if client
            .get(endpoint)
            .send()
            .await
            .is_ok_and(|r| r.status() == StatusCode::OK)
        {
            return child;
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("process at {endpoint} did not start")
}

pub async fn start(auth: &str, url: &str, path: &Path, client: &Client) -> Process {
    ready(
        &mut command(auth, url, path),
        &format!("{url}/health"),
        client,
    )
    .await
}

pub async fn free_origin() -> String {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    format!("http://{}", socket.local_addr().unwrap())
}

pub async fn snapshot_copy(dir: &Path, name: &str) -> (SqliteConnection, u64) {
    let path = dir.join(format!("{name}.db"));
    let mut db = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(dir.join("relay.sqlite3")),
    )
    .await
    .unwrap();
    sqlx::query("VACUUM INTO ?")
        .bind(path.to_str().unwrap())
        .execute(&mut db)
        .await
        .unwrap();
    let mut copy = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(&path).read_only(true),
    )
    .await
    .unwrap();
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&mut copy)
        .await
        .unwrap();
    assert_eq!(integrity, "ok");
    (copy, std::fs::metadata(path).unwrap().len())
}
