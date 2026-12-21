//! Atomically binds QueryOne accounts to stable environments and tracks live tunnel ownership.
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    Json,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
    Connection, SqliteConnection, SqlitePool,
};
use uuid::Uuid;

use crate::{bearer, tunnel::Tunnel, App, Reject, SetupError};

pub(crate) type Hash = [u8; 32];

pub(crate) fn digest(value: &str) -> Hash {
    Sha256::digest(value.as_bytes()).into()
}

pub(crate) fn secret() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

pub(crate) struct Change {
    id: String,
    replaced: Option<String>,
}

pub(crate) struct Binding {
    pub id: String,
    account: Hash,
    token: Vec<u8>,
}

// The SQL write and the ownership switch share one lock. No network read runs under it.
pub(crate) struct Directory {
    pub(crate) db: SqliteConnection,
    pub(crate) live: HashMap<String, Arc<Tunnel>>,
}

impl Directory {
    pub(crate) async fn open(directory: &Path) -> Result<(Self, SqlitePool), SetupError> {
        tokio::fs::create_dir_all(directory).await?;
        let options = SqliteConnectOptions::new()
            .filename(directory.join("relay.sqlite3"))
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(5));
        let mut db = SqliteConnection::connect_with(&options).await?;
        sqlx::migrate!("./migrations").run(&mut db).await?;
        sqlx::query("DELETE FROM environments WHERE revoked_at < unixepoch('now','-30 days')")
            .execute(&mut db)
            .await?;
        sqlx::query(
            "DELETE FROM removed_host_credentials WHERE removed_at < unixepoch('now','-30 days')",
        )
        .execute(&mut db)
        .await?;
        crate::host_requests::prune(&mut db).await?;
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;
        Ok((
            Self {
                db,
                live: HashMap::new(),
            },
            pool,
        ))
    }

    fn disconnect(&mut self, id: &str) {
        if let Some(old) = self.live.remove(id) {
            old.stop.cancel();
        }
    }

    // EnvironmentLinks.upsert and EnvironmentCredentials.create share a transaction here.
    pub(crate) async fn bind(
        &mut self,
        account: Hash,
        host: Hash,
        name: &str,
        token: Hash,
    ) -> Result<String, Reject> {
        let mut tx = self.db.begin().await?;
        let change = Self::stage(&mut tx, account, host, name, token).await?;
        tx.commit().await?;
        Ok(self.apply(change))
    }

    pub(crate) async fn stage(
        db: &mut SqliteConnection,
        account: Hash,
        host: Hash,
        name: &str,
        token: Hash,
    ) -> Result<Change, Reject> {
        let replaced: Option<String> = sqlx::query_scalar(
            "UPDATE environments SET token_hash=NULL,name=NULL,revoked_at=unixepoch()
             WHERE host_hash=? AND revoked_at IS NULL RETURNING id",
        )
        .bind(host.as_slice())
        .fetch_optional(&mut *db)
        .await?;
        let id: String = sqlx::query_scalar(
            "INSERT INTO environments(id,account_hash,host_hash,name,token_hash) VALUES(?,?,?,?,?)
             ON CONFLICT(account_hash,host_hash) DO UPDATE
             SET name=excluded.name,token_hash=excluded.token_hash,revoked_at=NULL RETURNING id",
        )
        .bind(Uuid::new_v4().simple().to_string())
        .bind(account.as_slice())
        .bind(host.as_slice())
        .bind(name)
        .bind(token.as_slice())
        .fetch_one(&mut *db)
        .await?;
        Ok(Change { id, replaced })
    }

    pub(crate) fn apply(&mut self, change: Change) -> String {
        if let Some(id) = change.replaced {
            self.disconnect(&id);
        }
        change.id
    }

    pub(crate) async fn identify(&mut self, token: Hash) -> Result<String, Reject> {
        sqlx::query_scalar("SELECT id FROM environments WHERE token_hash=?")
            .bind(token.as_slice())
            .fetch_optional(&mut self.db)
            .await?
            .ok_or(Reject::UNAUTHORIZED)
    }

    pub(crate) async fn removed(&mut self, token: Hash) -> Result<bool, Reject> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM removed_host_credentials
                WHERE token_hash=? AND removed_at >= unixepoch('now','-30 days'))",
        )
        .bind(token.as_slice())
        .fetch_one(&mut self.db)
        .await?)
    }

    pub(crate) async fn browser_revoked(&mut self, id: &str) -> Result<bool, Reject> {
        // A new login may reuse an explicitly signed-out ID. Its current binding wins.
        // Remote unlink instead deletes the row and permanently retires that route.
        Ok(sqlx::query_scalar(
            "SELECT coalesce(
                (SELECT revoked_at IS NOT NULL AND revoked_at >= unixepoch('now','-30 days')
                 FROM environments WHERE id=?),
                EXISTS(SELECT 1 FROM removed_host_credentials
                       WHERE machine_hash=? AND removed_at >= unixepoch('now','-30 days'))
             )",
        )
        .bind(id)
        .bind(digest(id).as_slice())
        .fetch_one(&mut self.db)
        .await?)
    }

    pub(crate) async fn owner_of(&mut self, id: &str) -> Result<Option<(Hash, String)>, Reject> {
        let row: Option<(Vec<u8>, String)> = sqlx::query_as(
            "SELECT account_hash, COALESCE(name, id) FROM environments WHERE id=? AND revoked_at IS NULL",
        )
        .bind(id)
        .fetch_optional(&mut self.db)
        .await?;
        Ok(row.and_then(|(bytes, name)| {
            <[u8; 32]>::try_from(bytes.as_slice())
                .ok()
                .map(|account| (account, name))
        }))
    }

    pub(crate) async fn attach(
        &mut self,
        token: Hash,
        name: Option<&str>,
        tunnel: Arc<Tunnel>,
    ) -> Result<(String, Hash, String), Reject> {
        let id = self.identify(token).await?;
        if let Some(name) = name {
            sqlx::query("UPDATE environments SET name=? WHERE id=? AND name<>?")
                .bind(name)
                .bind(&id)
                .bind(name)
                .execute(&mut self.db)
                .await?;
        }
        let (account, resolved_name) = self.owner_of(&id).await?.ok_or(Reject::UNAUTHORIZED)?;
        self.disconnect(&id);
        self.live.insert(id.clone(), tunnel);
        Ok((id, account, resolved_name))
    }

    pub(crate) async fn discover(
        &mut self,
        app: &App,
        account: &[u8],
    ) -> Result<Vec<Value>, Reject> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT id,name FROM environments WHERE account_hash=? AND revoked_at IS NULL
             ORDER BY name COLLATE NOCASE, id",
        )
        .bind(account)
        .fetch_all(&mut self.db)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, name)| {
                let live = self.live.get(&id).filter(|host| !host.stop.is_cancelled());
                json!({
                    "id": id,
                    "name": name,
                    "online": live.is_some(),
                    "activity": live.map(|host| host.activity()).unwrap_or_default(),
                    "url": app.machine_url(&id)
                })
            })
            .collect())
    }

    pub(crate) async fn binding(&mut self, account: Hash, id: String) -> Result<Binding, Reject> {
        let token = sqlx::query_scalar(
            "SELECT token_hash FROM environments WHERE account_hash=? AND id=? AND revoked_at IS NULL",
        )
        .bind(account.as_slice())
        .bind(&id)
        .fetch_optional(&mut self.db)
        .await?
        .ok_or(Reject(StatusCode::NOT_FOUND, "environment link not found"))?;
        Ok(Binding { id, account, token })
    }

    pub(crate) async fn unlink(&mut self, target: Binding) -> Result<(), Reject> {
        // Unlike a token refresh, account-side removal must retire the ID. The host
        // clears old phone authorizations when the next login returns a different ID.
        let mut tx = self.db.begin().await?;
        let changed =
            sqlx::query("DELETE FROM environments WHERE account_hash=? AND id=? AND token_hash=?")
                .bind(target.account.as_slice())
                .bind(&target.id)
                .bind(&target.token)
                .execute(&mut *tx)
                .await?;
        if changed.rows_affected() != 1 {
            return Err(Reject(
                StatusCode::CONFLICT,
                "environment changed during verification",
            ));
        }
        sqlx::query(
            "INSERT INTO removed_host_credentials(token_hash,removed_at,machine_hash)
             VALUES(?,unixepoch(),?)",
        )
        .bind(target.token)
        .bind(digest(&target.id).as_slice())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.revoke_live(&target.id);
        Ok(())
    }

    fn revoke_live(&mut self, id: &str) {
        if let Some(host) = self.live.remove(id) {
            host.revoke();
        }
    }

    async fn revoke(&mut self, token: Hash) -> Result<(), Reject> {
        let id: String = sqlx::query_scalar(
            "UPDATE environments SET token_hash=NULL,name=NULL,revoked_at=unixepoch()
             WHERE token_hash=? RETURNING id",
        )
        .bind(token.as_slice())
        .fetch_optional(&mut self.db)
        .await?
        .ok_or(Reject::UNAUTHORIZED)?;
        self.revoke_live(&id);
        Ok(())
    }
}

pub(crate) async fn list(
    State(app): State<App>,
    headers: HeaderMap,
) -> Result<Json<Value>, Reject> {
    let token = app.identity.credential(bearer(&headers)?);
    let mut registry = app.directory.lock().await;
    let account: Vec<u8> =
        sqlx::query_scalar("SELECT account_hash FROM environments WHERE token_hash=?")
            .bind(token.as_slice())
            .fetch_optional(&mut registry.db)
            .await?
            .ok_or(Reject::UNAUTHORIZED)?;
    let environments = registry.discover(&app, &account).await?;
    Ok(Json(json!({"environments":environments})))
}

pub(crate) async fn logout(
    State(app): State<App>,
    headers: HeaderMap,
) -> Result<StatusCode, Reject> {
    let token = app.identity.credential(bearer(&headers)?);
    app.directory.lock().await.revoke(token).await?;
    Ok(StatusCode::NO_CONTENT)
}
