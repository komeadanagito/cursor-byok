//! Persists one live request per signing key and consumes approvals with the environment binding.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use sqlx::{Connection, FromRow, SqliteConnection};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

use super::{
    proof::{self, Reported, Verified},
    CONFLICT, INVALID, NOT_FOUND,
};
use crate::{
    environments::{digest, secret, Directory, Hash},
    identity::{host_hash, Principal},
    App, Reject,
};

const LIFETIME: i64 = 7 * 24 * 60 * 60;
const MAX_PENDING: i64 = 10;

#[derive(FromRow)]
pub(super) struct Record {
    request_id: String,
    environment_id: String,
    public_key: String,
    address_hash: Vec<u8>,
    address_hint: String,
    reported_json: String,
    status: String,
    account_hash: Option<Vec<u8>>,
    challenge_hash: Option<Vec<u8>>,
    challenge_until: Option<i64>,
    created_at: i64,
    last_seen_at: i64,
    expires_at: i64,
    decided_at: Option<i64>,
}

const SELECT: &str = "SELECT request_id, environment_id, public_key, address_hash, address_hint,
    reported_json, status, account_hash, challenge_hash, challenge_until, created_at, last_seen_at,
    expires_at, decided_at FROM host_requests WHERE authority_hash=?";

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

fn timestamp(seconds: i64) -> Result<String, Reject> {
    OffsetDateTime::from_unix_timestamp(seconds)
        .map_err(|_| INVALID)?
        .format(&Rfc3339)
        .map_err(|_| INVALID)
}

impl Record {
    fn status(&self) -> &str {
        if matches!(self.status.as_str(), "pending" | "approved") && self.expires_at <= now() {
            "expired"
        } else {
            &self.status
        }
    }

    fn reported(&self) -> Result<Reported, Reject> {
        serde_json::from_str(&self.reported_json).map_err(|_| INVALID)
    }

    fn host_view(&self, challenge: Option<String>) -> Result<Value, Reject> {
        Ok(json!({
            "requestId": self.request_id, "status": self.status(),
            "expiresAt": timestamp(self.expires_at)?, "challenge": challenge,
        }))
    }

    fn account_view(&self) -> Result<Value, Reject> {
        let key = proof::thumbprint(&self.environment_id)?;
        Ok(json!({
            "requestId":self.request_id,"status":self.status(),"environmentId":self.environment_id,
            "environmentPublicKey":self.public_key,"hostKeyThumbprint":key,
            "managedTunnelsEnabled":true,"reported":self.reported()?,"observed":null,
            "createdAt":timestamp(self.created_at)?, "lastSeenAt":timestamp(self.last_seen_at)?,
            "expiresAt":timestamp(self.expires_at)?,"decidedAt":self.decided_at.map(timestamp).transpose()?,
            "code":proof::code(&self.request_id,&key),
        }))
    }
}

pub(crate) async fn prune(db: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM host_requests WHERE expires_at<unixepoch('now','-7 days')")
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "UPDATE host_requests SET status='expired',account_hash=NULL,challenge_hash=NULL,
        challenge_until=NULL WHERE status IN ('pending','approved') AND expires_at<=unixepoch()",
    )
    .execute(&mut *db)
    .await?;
    sqlx::query("DELETE FROM host_request_proofs WHERE expires_at<=unixepoch()")
        .execute(&mut *db)
        .await?;
    Ok(())
}

pub(super) async fn spend(db: &mut SqliteConnection, proof: &Verified) -> Result<(), Reject> {
    // A later error must not make this JWT valid a second time.
    sqlx::query("DELETE FROM host_request_proofs WHERE expires_at<=unixepoch()")
        .execute(&mut *db)
        .await?;
    let inserted = sqlx::query(
        "INSERT INTO host_request_proofs(proof_hash,expires_at)
        SELECT ?,? WHERE ?>unixepoch() ON CONFLICT(proof_hash) DO NOTHING",
    )
    .bind(proof.nonce.as_slice())
    .bind(proof.expires)
    .bind(proof.expires)
    .execute(&mut *db)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(INVALID);
    }
    Ok(())
}

async fn get(db: &mut SqliteConnection, issuer: Hash, id: &str) -> Result<Record, Reject> {
    sqlx::query_as(&format!("{SELECT} AND request_id=?"))
        .bind(issuer.as_slice())
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or(NOT_FOUND)
}

pub(super) async fn create(
    db: &mut SqliteConnection,
    issuer: Hash,
    proof: &Verified,
    address: &str,
    reported: &Reported,
) -> Result<Value, Reject> {
    prune(db).await?;
    let recipient = proof::address_hash(address);
    let current: Option<Record> = sqlx::query_as(&format!(
        "{SELECT}
        AND environment_id=? AND status IN ('pending','approved')"
    ))
    .bind(issuer.as_slice())
    .bind(&proof.environment_id)
    .fetch_optional(&mut *db)
    .await?;
    if let Some(row) = &current {
        if row.address_hash == recipient {
            sqlx::query("UPDATE host_requests SET last_seen_at=unixepoch() WHERE request_id=?")
                .bind(&row.request_id)
                .execute(&mut *db)
                .await?;
            return row.host_view(None);
        }
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM host_requests
        WHERE authority_hash=? AND address_hash=? AND status='pending' AND expires_at>unixepoch()",
    )
    .bind(issuer.as_slice())
    .bind(recipient.as_slice())
    .fetch_one(&mut *db)
    .await?;
    if count >= MAX_PENDING {
        return Err(Reject::LIMITED);
    }
    let mut tx = db.begin().await?;
    if let Some(row) = current {
        terminate(&mut tx, &row.request_id, "cancelled").await?;
    }
    let id = format!("hr_{}", URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>()));
    let hint = format!(
        "{}***@{}",
        address.chars().next().ok_or(INVALID)?,
        address.split_once('@').ok_or(INVALID)?.1
    );
    sqlx::query(
        "INSERT INTO host_requests(request_id,authority_hash,environment_id,public_key,
            address_hash,address_hint,reported_json,status,created_at,last_seen_at,expires_at)
        VALUES(?,?,?,?,?,?,?,'pending',unixepoch(),unixepoch(),unixepoch()+?)",
    )
    .bind(&id)
    .bind(issuer.as_slice())
    .bind(&proof.environment_id)
    .bind(&proof.public_key)
    .bind(recipient.as_slice())
    .bind(hint)
    .bind(serde_json::to_string(reported).map_err(|_| INVALID)?)
    .bind(LIFETIME)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    get(db, issuer, &id).await?.host_view(None)
}

async fn terminate(db: &mut SqliteConnection, id: &str, status: &str) -> Result<(), Reject> {
    let changed = sqlx::query(
        "UPDATE host_requests SET status=?,decided_at=unixepoch(),
        account_hash=NULL,challenge_hash=NULL,challenge_until=NULL WHERE request_id=?
        AND status IN ('pending','approved') AND expires_at>unixepoch()",
    )
    .bind(status)
    .bind(id)
    .execute(db)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(CONFLICT);
    }
    Ok(())
}

pub(super) async fn host_action(
    app: &App,
    directory: &mut Directory,
    id: &str,
    proof: Verified,
) -> Result<Value, Reject> {
    let db = &mut directory.db;
    let issuer = app.identity.issuer();
    let row = get(db, issuer, id).await?;
    if row.environment_id != proof.environment_id {
        return Err(INVALID);
    }
    match proof.operation {
        proof::Operation::Poll => {
            let challenge = (row.status() == "approved").then(secret);
            let hash = challenge.as_deref().map(digest);
            sqlx::query("UPDATE host_requests SET last_seen_at=unixepoch(),challenge_hash=?,challenge_until=?
                WHERE request_id=?")
                .bind(hash.as_ref().map(|value|value.as_slice())).bind(hash.map(|_|now()+300))
                .bind(id).execute(db).await?;
            row.host_view(challenge)
        }
        proof::Operation::Cancel => {
            if matches!(row.status(), "pending" | "approved") {
                terminate(db, id, "cancelled").await?;
            }
            get(db, issuer, id).await?.host_view(None)
        }
        proof::Operation::Link {
            challenge,
            client_key,
        } => link(app, directory, row, &challenge, &client_key).await,
        proof::Operation::Create { .. } => Err(INVALID),
    }
}

async fn link(
    app: &App,
    directory: &mut Directory,
    row: Record,
    challenge: &str,
    key: &str,
) -> Result<Value, Reject> {
    if row.status() != "approved" {
        return Err(CONFLICT);
    }
    let account: Hash = row
        .account_hash
        .as_deref()
        .ok_or(CONFLICT)?
        .try_into()
        .map_err(|_| INVALID)?;
    if row.challenge_hash.as_deref() != Some(digest(challenge).as_slice())
        || row.challenge_until.is_none_or(|until| until <= now())
    {
        return Err(INVALID);
    }
    let name = row.reported()?.host_name;
    let host = host_hash(key, &name)?;
    let token = secret();
    let mut tx = directory.db.begin().await?;
    let spent = sqlx::query(
        "UPDATE host_requests SET status='linked',
        account_hash=NULL,challenge_hash=NULL,challenge_until=NULL
        WHERE request_id=? AND status='approved' AND account_hash=? AND challenge_hash=?
        AND challenge_until>unixepoch() AND expires_at>unixepoch()",
    )
    .bind(&row.request_id)
    .bind(account.as_slice())
    .bind(digest(challenge).as_slice())
    .execute(&mut *tx)
    .await?;
    if spent.rows_affected() != 1 {
        return Err(CONFLICT);
    }
    let change = Directory::stage(
        &mut tx,
        account,
        host,
        &name,
        app.identity.credential(&token),
    )
    .await?;
    tx.commit().await?;
    let id = directory.apply(change);
    Ok(json!({"machine_id":id,"token":token,"email":row.address_hint,"url":app.machine_url(&id)}))
}

pub(crate) async fn list(
    db: &mut SqliteConnection,
    issuer: Hash,
    user: &Principal,
) -> Result<Value, Reject> {
    let records:Vec<Record>=sqlx::query_as(&format!("{SELECT} AND address_hash=?
        AND status IN ('pending','approved') AND expires_at>unixepoch() ORDER BY created_at DESC,request_id"))
        .bind(issuer.as_slice()).bind(proof::address_hash(&user.email).as_slice())
        .fetch_all(db).await?;
    let entries = records
        .iter()
        .map(Record::account_view)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({"requests":entries}))
}

pub(crate) async fn decide(
    db: &mut SqliteConnection,
    issuer: Hash,
    user: &Principal,
    id: &str,
    approval_key: Option<&str>,
) -> Result<Value, Reject> {
    let row = get(db, issuer, id).await?;
    if row.address_hash != proof::address_hash(&user.email) {
        return Err(NOT_FOUND);
    }
    if let Some(key) = approval_key {
        if key != proof::thumbprint(&row.environment_id)? {
            return Err(INVALID);
        }
        let changed = sqlx::query(
            "UPDATE host_requests SET status='approved',account_hash=?,
            decided_at=unixepoch(),expires_at=unixepoch()+?
            WHERE request_id=? AND status='pending' AND expires_at>unixepoch()",
        )
        .bind(user.account.as_slice())
        .bind(LIFETIME)
        .bind(id)
        .execute(&mut *db)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(CONFLICT);
        }
    } else {
        terminate(db, id, "rejected").await?;
    }
    get(db, issuer, id).await?.account_view()
}
