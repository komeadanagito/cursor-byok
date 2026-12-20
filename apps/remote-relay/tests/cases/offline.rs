//! Distinguishes an explicitly revoked phone route from a temporary interruption or unknown ID.
use std::{path::Path, time::Duration};

use futures_util::StreamExt;
use serde_json::json;
use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
use tempfile::tempdir;
use tokio::time::timeout;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Error, Message},
};

use crate::support::{
    cloud::{login, Browser},
    process::snapshot_copy,
    read, Server, Ws,
};

async fn handshake(relay: &Server, id: &str, origin: Option<&str>) -> Result<Ws, u16> {
    let mut request = format!("{}/m/{id}/ws", relay.url.replace("http://", "ws://"))
        .into_client_request()
        .unwrap();
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert("origin", origin.parse().unwrap());
    }
    match timeout(Duration::from_secs(3), connect_async(request))
        .await
        .unwrap()
    {
        Ok((socket, _)) => Ok(socket),
        Err(Error::Http(reply)) => Err(reply.status().as_u16()),
        Err(_) => panic!("relay dropped the browser handshake"),
    }
}

async fn route(relay: &Server, id: &str) -> Result<Ws, u16> {
    handshake(relay, id, Some(&relay.url)).await
}

async fn closed(mut socket: Ws) {
    let Some(Ok(Message::Close(Some(close)))) = timeout(Duration::from_secs(2), socket.next())
        .await
        .unwrap()
    else {
        panic!("a removed route must return a close frame before any account or machine data")
    };
    assert_eq!(u16::from(close.code), 4403);
    assert_eq!(close.reason, "environment unlinked");
}

async fn owner(relay: &Server) -> Browser {
    Browser::start(relay)
        .await
        .success(relay, "login", login("a"))
        .await
}

async fn unlink(relay: &Server, id: &str) {
    owner(relay)
        .await
        .success(
            relay,
            &format!("environments/{id}/unlink"),
            json!({"password":"queryone-password"}),
        )
        .await;
}

async fn database(path: &Path) -> SqliteConnection {
    let options = SqliteConnectOptions::new()
        .filename(path.join("relay.sqlite3"))
        .create_if_missing(true);
    SqliteConnection::connect_with(&options).await.unwrap()
}

#[tokio::test]
async fn a_phone_offline_during_removal_receives_only_a_terminal_close_even_after_restart_and_rebinding(
) {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let id = bound["machine_id"].as_str().unwrap();
    assert_eq!(route(&relay, id).await.unwrap_err(), 503);
    unlink(&relay, id).await;
    closed(route(&relay, id).await.unwrap()).await;
    drop(relay);

    let relay = Server::start(&auth, dir.path()).await;
    let replacement = relay.login("a", "1").await;
    let current = replacement["machine_id"].as_str().unwrap();
    assert_ne!(current, id);
    assert_eq!(route(&relay, current).await.unwrap_err(), 503);
    closed(route(&relay, id).await.unwrap()).await;
    assert_eq!(handshake(&relay, id, None).await.unwrap_err(), 403);
    assert_eq!(
        handshake(&relay, id, Some("https://elsewhere.invalid"))
            .await
            .unwrap_err(),
        403
    );
    assert_eq!(route(&relay, &"0".repeat(32)).await.unwrap_err(), 503);
    assert_eq!(route(&relay, "invalid").await.unwrap_err(), 404);
    let mut host = relay.host(&replacement).await;
    closed(route(&relay, id).await.unwrap()).await;
    let _phone = route(&relay, current).await.unwrap();
    assert_eq!(read(&mut host).await["type"], "ws_open");
    assert!(timeout(Duration::from_millis(100), host.next())
        .await
        .is_err());
}

#[tokio::test]
async fn host_signout_is_terminal_until_rebinding_but_a_disconnect_never_invalidates_a_phone() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let id = bound["machine_id"].as_str().unwrap();
    let host = relay.host(&bound).await;
    drop(host);
    drop(relay);
    let relay = Server::start(&auth, dir.path()).await;
    assert_eq!(route(&relay, id).await.unwrap_err(), 503);
    assert_eq!(
        relay
            .logout(bound["token"].as_str().unwrap())
            .await
            .status(),
        204
    );
    closed(route(&relay, id).await.unwrap()).await;
    drop(relay);
    let relay = Server::start(&auth, dir.path()).await;
    closed(route(&relay, id).await.unwrap()).await;
    let rebound = relay.login("a", "1").await;
    assert_eq!(rebound["machine_id"], id);
    assert_eq!(route(&relay, id).await.unwrap_err(), 503);
    let mut host = relay.host(&rebound).await;
    let _phone = route(&relay, id).await.unwrap();
    assert_eq!(read(&mut host).await["type"], "ws_open");
}

#[tokio::test]
async fn a_failed_unlink_does_not_discard_grants_and_old_revocations_expire_for_both_paths() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let remote = relay.login("a", "1").await;
    let local = relay.login("a", "2").await;
    let id = remote["machine_id"].as_str().unwrap();
    let other = local["machine_id"].as_str().unwrap();
    let mut db = database(dir.path()).await;
    sqlx::query(
        "CREATE TRIGGER reject_removal BEFORE INSERT ON removed_host_credentials
                 BEGIN SELECT RAISE(ABORT,'missing removal record'); END",
    )
    .execute(&mut db)
    .await
    .unwrap();
    owner(&relay)
        .await
        .action(
            &relay,
            &format!("environments/{id}/unlink"),
            json!({"password":"queryone-password"}),
            500,
        )
        .await;
    assert_eq!(route(&relay, id).await.unwrap_err(), 503);
    assert_eq!(
        relay.list(remote["token"].as_str().unwrap()).await.status(),
        200
    );
    sqlx::query("DROP TRIGGER reject_removal")
        .execute(&mut db)
        .await
        .unwrap();
    unlink(&relay, id).await;
    assert_eq!(
        relay
            .logout(local["token"].as_str().unwrap())
            .await
            .status(),
        204
    );
    closed(route(&relay, id).await.unwrap()).await;
    closed(route(&relay, other).await.unwrap()).await;
    sqlx::query("UPDATE removed_host_credentials SET removed_at=unixepoch('now','-31 days')")
        .execute(&mut db)
        .await
        .unwrap();
    sqlx::query("UPDATE environments SET revoked_at=unixepoch('now','-31 days') WHERE revoked_at IS NOT NULL")
        .execute(&mut db).await.unwrap();
    assert_eq!(route(&relay, id).await.unwrap_err(), 503);
    assert_eq!(route(&relay, other).await.unwrap_err(), 503);
    drop(relay);
    let _relay = Server::start(&auth, dir.path()).await;
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM environments),
        (SELECT count(*) FROM removed_host_credentials)",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(counts, (0, 0));
}

#[tokio::test]
async fn probing_different_offline_ids_shares_one_address_budget_and_does_not_block_a_live_host() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let mut host = relay.host(&bound).await;
    for n in 0..60 {
        assert_eq!(route(&relay, &format!("{n:032x}")).await.unwrap_err(), 503);
    }
    assert_eq!(route(&relay, &"f".repeat(32)).await.unwrap_err(), 429);
    let _phone = route(&relay, bound["machine_id"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(read(&mut host).await["type"], "ws_open");
}

async fn count_copy(path: &Path, name: &str, expected: (i64, i64)) {
    let (mut copy, bytes) = snapshot_copy(path, name).await;
    let rows: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM environments),
        (SELECT count(*) FROM removed_host_credentials)",
    )
    .fetch_one(&mut copy)
    .await
    .unwrap();
    eprintln!("{name}: {bytes} bytes, (environments, removals) = {rows:?}");
    assert_eq!(rows, expected);
}

#[tokio::test]
async fn upgrading_preserves_earlier_removals_without_inventing_their_missing_machine_ids() {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let older = tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    for file in [
        "0001_environments.sql",
        "0002_removed_host_credentials.sql",
        "0003_host_requests.sql",
    ] {
        std::fs::copy(source.join(file), older.path().join(file)).unwrap();
    }
    let mut db = database(dir.path()).await;
    sqlx::migrate::Migrator::new(older.path())
        .await
        .unwrap()
        .run(&mut db)
        .await
        .unwrap();
    let id = "a".repeat(32);
    sqlx::query(
        "INSERT INTO removed_host_credentials(token_hash,removed_at) VALUES(?,unixepoch())",
    )
    .bind(id.as_bytes())
    .execute(&mut db)
    .await
    .unwrap();
    count_copy(dir.path(), "prior-schema", (0, 1)).await;
    let relay = Server::start(&auth, dir.path()).await;
    count_copy(dir.path(), "upgraded", (0, 1)).await;
    assert_eq!(route(&relay, &id).await.unwrap_err(), 503);
    let bound = relay.login("a", "2").await;
    let current = bound["machine_id"].as_str().unwrap();
    count_copy(dir.path(), "before-removal", (1, 1)).await;
    unlink(&relay, current).await;
    count_copy(dir.path(), "after-removal", (0, 2)).await;
    closed(route(&relay, current).await.unwrap()).await;
    let hashes: Vec<Option<Vec<u8>>> =
        sqlx::query_scalar("SELECT machine_hash FROM removed_host_credentials")
            .fetch_all(&mut db)
            .await
            .unwrap();
    assert_eq!(hashes.iter().flatten().count(), 1);
    assert!(hashes
        .iter()
        .flatten()
        .all(|hash| hash.len() == 32 && hash != current.as_bytes()));
}

#[tokio::test]
async fn concurrent_upgrades_during_removal_close_without_a_reconnect_gap_or_an_authenticated_message(
) {
    let auth = Server::identity().await;
    let dir = tempdir().unwrap();
    let relay = Server::start(&auth, dir.path()).await;
    let bound = relay.login("a", "1").await;
    let id = bound["machine_id"].as_str().unwrap();
    let _host = relay.host(&bound).await;
    let owner = owner(&relay).await;
    let path = format!("environments/{id}/unlink");
    let removal = owner.success(&relay, &path, json!({"password":"queryone-password"}));
    // Some handshakes obtain the old tunnel and others see its committed removal.
    let phones = futures_util::future::join_all((0..24).map(|_| async {
        closed(route(&relay, id).await.unwrap()).await;
    }));
    let (_, session) = tokio::join!(phones, removal);
    assert_eq!(session.data["environments"], json!([]));
    closed(route(&relay, id).await.unwrap()).await;
}
