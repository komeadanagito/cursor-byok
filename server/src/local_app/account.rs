//! Integrates local Cursor account state.
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::json;
use sqlx::{Connection, Row, SqliteConnection};

use crate::{Error, Result};

const EMAIL: &str = "cursor@ai.com";
const SIGN_UP_TYPE: &str = "Google";
const SUBJECT: &str = "cursor-local-user";
const MEMBERSHIP_TYPE: &str = "ultra";
const SUBSCRIPTION_STATUS: &str = "active";
const APPLICATION_USER_KEY: &str =
    "src.vs.platform.reactivestorage.browser.reactiveStorageServiceImpl.persistentStorage.applicationUser";

pub async fn inject_if_missing() -> Result<()> {
    inject_if_missing_at(&state_db_path()?).await
}

/// Removes the injected local account, leaving a real Cursor login alone.
///
/// Disabling takeover stops the proxy, but Cursor keeps the injected token and
/// then sends it to the real backend, which rejects it: the user appears logged
/// in as `cursor@ai.com` and every request fails. The token is only removed when
/// it is still the one this app injected, so disabling never signs the user out
/// of an account they own.
pub async fn remove_injected() -> Result<()> {
    remove_injected_at(&state_db_path()?).await
}

/// Removes configured manual BYOK model IDs from Cursor's `modelOverrideDisabled`
/// list so models previously auto-disabled by Cursor's unused-model sweep become
/// visible in the picker again without altering official or plugin toggles.
pub async fn clear_disabled_manual_models(model_hashes: &[String]) -> Result<usize> {
    clear_disabled_manual_models_at(&state_db_path()?, model_hashes).await
}

/// Where Cursor keeps its account and names its conversations.
pub(crate) fn state_db_path() -> Result<PathBuf> {
    let home = dirs::home_dir()
        .ok_or_else(|| Error::Config("cannot resolve user home directory".into()))?;
    match std::env::consts::OS {
        "macos" => {
            Ok(home.join("Library/Application Support/Cursor/User/globalStorage/state.vscdb"))
        }
        "windows" => Ok(std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Roaming"))
            .join("Cursor/User/globalStorage/state.vscdb")),
        "linux" => Ok(std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join("Cursor/User/globalStorage/state.vscdb")),
        platform => Err(Error::Config(format!(
            "Cursor account injection is unsupported on {platform}"
        ))),
    }
}

async fn inject_if_missing_at(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB)",
    )
    .execute(&mut connection)
    .await?;

    let token = local_token()?;
    let account = sqlx::query("SELECT CAST(value AS TEXT) AS value FROM ItemTable WHERE key = ?")
        .bind("cursorAuth/accessToken")
        .fetch_optional(&mut connection)
        .await?;
    if account.is_some_and(|row| {
        row.try_get::<String, _>("value")
            .is_ok_and(|value| !value.trim().is_empty() && value != token)
    }) {
        return Ok(());
    }

    let values = [
        ("cursorAuth/accessToken", token.as_str()),
        ("cursorAuth/refreshToken", token.as_str()),
        ("cursorAuth/cachedEmail", EMAIL),
        ("cursorAuth/cachedSignUpType", SIGN_UP_TYPE),
        ("cursorAuth/stripeMembershipAuthId", SUBJECT),
        ("cursorAuth/stripeMembershipType", MEMBERSHIP_TYPE),
        ("cursorAuth/stripeSubscriptionStatus", SUBSCRIPTION_STATUS),
    ];
    let mut transaction = connection.begin().await?;
    for (key, value) in values {
        sqlx::query("INSERT OR REPLACE INTO ItemTable(key, value) VALUES(?, ?)")
            .bind(key)
            .bind(value)
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    tracing::info!(
        email = EMAIL,
        subject = SUBJECT,
        "injected local Cursor account"
    );
    Ok(())
}

async fn remove_injected_at(path: &Path) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .read_only(true);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    let token = local_token()?;
    let current = sqlx::query("SELECT CAST(value AS TEXT) AS value FROM ItemTable WHERE key = ?")
        .bind("cursorAuth/accessToken")
        .fetch_optional(&mut connection)
        .await?;
    // A real login owns the row now; leave it alone.
    if !current.is_some_and(|row| {
        row.try_get::<String, _>("value")
            .is_ok_and(|value| value == token)
    }) {
        return Ok(());
    }
    drop(connection);

    let mut connection =
        SqliteConnection::connect_with(&sqlx::sqlite::SqliteConnectOptions::new().filename(path))
            .await?;
    let mut transaction = connection.begin().await?;
    for key in [
        "cursorAuth/accessToken",
        "cursorAuth/refreshToken",
        "cursorAuth/cachedEmail",
        "cursorAuth/cachedSignUpType",
        "cursorAuth/stripeMembershipAuthId",
        "cursorAuth/stripeMembershipType",
        "cursorAuth/stripeSubscriptionStatus",
    ] {
        sqlx::query("DELETE FROM ItemTable WHERE key = ?")
            .bind(key)
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    tracing::info!("removed the injected local Cursor account");
    Ok(())
}

async fn clear_disabled_manual_models_at(path: &Path, model_hashes: &[String]) -> Result<usize> {
    if model_hashes.is_empty() || !path.is_file() {
        return Ok(0);
    }
    let targets: std::collections::HashSet<&str> =
        model_hashes.iter().map(String::as_str).collect();
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .read_only(true);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    let current = sqlx::query("SELECT CAST(value AS TEXT) AS value FROM ItemTable WHERE key = ?")
        .bind(APPLICATION_USER_KEY)
        .fetch_optional(&mut connection)
        .await?;
    let Some(raw) = current.and_then(|row| row.try_get::<String, _>("value").ok()) else {
        return Ok(0);
    };
    let Ok(mut root) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Ok(0);
    };
    let Some(disabled) = root
        .get_mut("aiSettings")
        .and_then(|settings| settings.get_mut("modelOverrideDisabled"))
        .and_then(serde_json::Value::as_array_mut)
    else {
        return Ok(0);
    };
    let before = disabled.len();
    disabled.retain(|entry| entry.as_str().is_none_or(|id| !targets.contains(id)));
    let cleared = before - disabled.len();
    if cleared == 0 {
        return Ok(0);
    }
    let updated = serde_json::to_string(&root)?;
    drop(connection);

    let mut connection =
        SqliteConnection::connect_with(&sqlx::sqlite::SqliteConnectOptions::new().filename(path))
            .await?;
    let mut transaction = connection.begin().await?;
    sqlx::query("INSERT OR REPLACE INTO ItemTable(key, value) VALUES(?, ?)")
        .bind(APPLICATION_USER_KEY)
        .bind(&updated)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    tracing::info!(
        cleared,
        "cleared auto-disabled manual BYOK models from Cursor state"
    );
    Ok(cleared)
}

pub(crate) fn is_local_cursor_authorization(authorization: &str) -> bool {
    authorization
        .strip_prefix("Bearer ")
        .is_some_and(is_local_cursor_token)
}

fn is_local_cursor_token(token: &str) -> bool {
    local_token().is_ok_and(|local| local == token)
}

pub(super) fn local_token() -> Result<String> {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({
        "sub": SUBJECT,
        "email": EMAIL,
        "type": "session",
        "iss": "cursor-client",
        "scope": "openid profile email",
        "exp": 4070908800_u64
    }))?);
    Ok(format!("{header}.{payload}.{SUBJECT}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reinjection_repairs_local_membership_cache() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.vscdb");
        inject_if_missing_at(&path).await.unwrap();

        let mut connection = SqliteConnection::connect(&format!("sqlite:{}", path.display()))
            .await
            .unwrap();
        sqlx::query("UPDATE ItemTable SET value = 'free' WHERE key = ?")
            .bind("cursorAuth/stripeMembershipType")
            .execute(&mut connection)
            .await
            .unwrap();
        sqlx::query("DELETE FROM ItemTable WHERE key = ?")
            .bind("cursorAuth/stripeMembershipAuthId")
            .execute(&mut connection)
            .await
            .unwrap();
        drop(connection);

        inject_if_missing_at(&path).await.unwrap();

        let mut connection = SqliteConnection::connect(&format!("sqlite:{}", path.display()))
            .await
            .unwrap();
        let membership_type: String =
            sqlx::query_scalar("SELECT CAST(value AS TEXT) FROM ItemTable WHERE key = ?")
                .bind("cursorAuth/stripeMembershipType")
                .fetch_one(&mut connection)
                .await
                .unwrap();
        let membership_auth_id: String =
            sqlx::query_scalar("SELECT CAST(value AS TEXT) FROM ItemTable WHERE key = ?")
                .bind("cursorAuth/stripeMembershipAuthId")
                .fetch_one(&mut connection)
                .await
                .unwrap();

        assert_eq!(membership_type, MEMBERSHIP_TYPE);
        assert_eq!(membership_auth_id, SUBJECT);
    }

    #[test]
    fn recognizes_only_the_injected_cursor_token() {
        let token = local_token().unwrap();
        assert!(is_local_cursor_token(&token));
        assert!(is_local_cursor_authorization(&format!("Bearer {token}")));
        assert!(!is_local_cursor_authorization(&token));
        assert!(!is_local_cursor_authorization(
            "Bearer official-cursor-token"
        ));
        assert!(!is_local_cursor_token("official-cursor-token"));
        assert!(!is_local_cursor_token(""));
    }

    #[tokio::test]
    async fn disabling_takeover_removes_only_the_injected_account() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.vscdb");
        inject_if_missing_at(&path).await.unwrap();
        remove_injected_at(&path).await.unwrap();

        let mut connection = SqliteConnection::connect(&format!("sqlite:{}", path.display()))
            .await
            .unwrap();
        let remaining: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM ItemTable WHERE key LIKE 'cursorAuth/%'")
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert_eq!(remaining, 0, "the injected login must be gone");

        // A real login is never removed.
        sqlx::query("INSERT INTO ItemTable(key, value) VALUES('cursorAuth/accessToken', 'real')")
            .execute(&mut connection)
            .await
            .unwrap();
        drop(connection);
        remove_injected_at(&path).await.unwrap();
        let mut connection = SqliteConnection::connect(&format!("sqlite:{}", path.display()))
            .await
            .unwrap();
        let token: String =
            sqlx::query_scalar("SELECT CAST(value AS TEXT) FROM ItemTable WHERE key = ?")
                .bind("cursorAuth/accessToken")
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert_eq!(token, "real");
    }

    #[tokio::test]
    async fn clearing_disabled_manual_models_restores_only_configured_models() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.vscdb");
        inject_if_missing_at(&path).await.unwrap();

        let application_user = json!({
            "aiSettings": {
                "modelOverrideEnabled": ["byok-visible"],
                "modelOverrideDisabled": [
                    "byok-hidden-a",
                    "official-claude",
                    "byok-hidden-b",
                    "plugin:codex/gpt"
                ],
                "modelLastUsedAt": { "byok-visible": "2026-12-15T00:00:00.000Z" }
            },
            "availableDefaultModels2": [{ "name": "byok-hidden-a", "defaultOn": true }]
        });
        let mut connection = SqliteConnection::connect(&format!("sqlite:{}", path.display()))
            .await
            .unwrap();
        sqlx::query("INSERT OR REPLACE INTO ItemTable(key, value) VALUES(?, ?)")
            .bind(APPLICATION_USER_KEY)
            .bind(application_user.to_string())
            .execute(&mut connection)
            .await
            .unwrap();
        drop(connection);

        let cleared = clear_disabled_manual_models_at(
            &path,
            &["byok-hidden-a".into(), "byok-hidden-b".into()],
        )
        .await
        .unwrap();
        assert_eq!(cleared, 2);

        let mut connection = SqliteConnection::connect(&format!("sqlite:{}", path.display()))
            .await
            .unwrap();
        let raw: String =
            sqlx::query_scalar("SELECT CAST(value AS TEXT) FROM ItemTable WHERE key = ?")
                .bind(APPLICATION_USER_KEY)
                .fetch_one(&mut connection)
                .await
                .unwrap();
        let stored: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            stored["aiSettings"]["modelOverrideDisabled"],
            json!(["official-claude", "plugin:codex/gpt"])
        );
        assert_eq!(
            stored["aiSettings"]["modelOverrideEnabled"],
            json!(["byok-visible"])
        );
        assert_eq!(
            stored["availableDefaultModels2"][0]["name"],
            json!("byok-hidden-a")
        );

        let missing = directory.path().join("missing.vscdb");
        assert_eq!(
            clear_disabled_manual_models_at(&missing, &["byok-hidden-a".into()])
                .await
                .unwrap(),
            0
        );
    }
}
