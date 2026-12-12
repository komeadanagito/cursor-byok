//! Serializes write transactions that mutate Conversation state.
use std::sync::Arc;

use sqlx::{pool::PoolConnection, Connection, Sqlite, Transaction};
use tokio::sync::{Mutex, MutexGuard};

use crate::Result;

use super::Store;

#[derive(Clone, Default)]
pub(crate) struct WriteCoordinator {
    lock: Arc<Mutex<()>>,
}

impl WriteCoordinator {
    pub(crate) async fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().await
    }
}

/// Holds the pooled connection and write lock for one `BEGIN IMMEDIATE` transaction.
///
/// The connection returns to the pool only when the transaction committed cleanly.
/// sqlx keeps its transaction depth set when a `COMMIT` or rollback fails, so a
/// connection that did not finish cleanly is closed instead: reusing it would make
/// every later write fail with `attempted to call begin_with at non-zero transaction
/// depth` until the process restarts.
pub(crate) struct WriteSession<'a> {
    _write: MutexGuard<'a, ()>,
    connection: PoolConnection<Sqlite>,
    committed: bool,
}

impl Store {
    pub(crate) async fn write_session(&self) -> Result<WriteSession<'_>> {
        Ok(WriteSession {
            _write: self.writes.lock().await,
            connection: self.pool.acquire().await?,
            committed: false,
        })
    }
}

impl WriteSession<'_> {
    pub(crate) async fn begin(&mut self) -> Result<Transaction<'_, Sqlite>> {
        Ok(self.connection.begin_with("BEGIN IMMEDIATE").await?)
    }

    /// Runs a statement directly on the session connection, outside any
    /// transaction. VACUUM rewrites the whole file and cannot run inside one.
    pub(crate) async fn execute_direct(&mut self, statement: &str) -> Result<()> {
        use sqlx::Executor;
        self.connection
            .execute(sqlx::raw_sql(statement))
            .await
            .map_err(|error| crate::Error::Store(format!("direct statement failed: {error}")))?;
        Ok(())
    }

    pub(crate) fn committed(&mut self) {
        self.committed = true;
    }
}

impl Drop for WriteSession<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.connection.close_on_drop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ConversationId;

    async fn store() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let database_url = format!("sqlite://{}", directory.path().join("test.db").display());
        let store = Store::connect(&database_url).await.unwrap();
        (directory, store)
    }

    async fn assert_writes_still_work(store: &Store) {
        for _ in 0..4 {
            store
                .ensure_conversation(&ConversationId::new("poison-check"))
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn ten_writers_serialize_before_begin_and_all_commit() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (_dir, store) = store().await;
        let inside = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(tokio::sync::Barrier::new(10));
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..10 {
            let (store, inside, gate) = (store.clone(), inside.clone(), gate.clone());
            tasks.spawn(async move {
                gate.wait().await;
                let mut s=store.write_session().await.unwrap();
                assert_eq!(inside.fetch_add(1,Ordering::SeqCst),0);
                tokio::task::yield_now().await;
                let mut tx=s.begin().await.unwrap();
                sqlx::query("INSERT INTO service_settings VALUES ('writer-count','1',0) ON CONFLICT(setting_key) DO UPDATE SET value_json=value_json+1").execute(&mut *tx).await.unwrap();
                tx.commit().await.unwrap();
                s.committed();
                inside.fetch_sub(1,Ordering::SeqCst);
            });
        }
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while let Some(result) = tasks.join_next().await {
                result.unwrap();
            }
        })
        .await
        .expect("queued writers deadlocked");
        let count: String = sqlx::query_scalar(
            "SELECT value_json FROM service_settings WHERE setting_key='writer-count'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(count, "10");
    }

    #[tokio::test]
    async fn failed_commit_reports_the_error() {
        let (_directory, store) = store().await;
        let mut session = store.write_session().await.unwrap();
        let mut tx = session.begin().await.unwrap();
        // Deferring foreign keys moves the violation from the INSERT to the COMMIT.
        sqlx::query("PRAGMA defer_foreign_keys = ON")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO checkpoint_messages(checkpoint_id, ordinal, conversation_id, message_id)
             VALUES (999999, 0, 'missing-conversation', 'missing-message')",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        assert!(tx.commit().await.is_err());
        drop(session);
        assert_writes_still_work(&store).await;
    }

    #[tokio::test]
    async fn unfinished_transaction_discards_the_connection() {
        let (_directory, store) = store().await;
        {
            let mut session = store.write_session().await.unwrap();
            let tx = session.begin().await.unwrap();
            // Leaving the transaction open keeps sqlx's transaction depth set on the
            // connection. Returning that connection to the pool would make every later
            // write fail with `attempted to call begin_with at non-zero transaction depth`.
            std::mem::forget(tx);
            drop(session);
        }
        assert_writes_still_work(&store).await;
    }
}
