//! Byte accounting and scoped cleanup for database payloads and sibling data directories.

use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use crate::Result;

use super::Store;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct StatisticsStorage {
    pub data_dir: Option<String>,
    pub call_count: i64,
    pub detailed_call_count: i64,
    pub trace_count: i64,
    pub conversation_count: i64,
    pub database_bytes: i64,
    pub free_bytes: i64,
    pub detail_bytes: i64,
    pub conversation_bytes: i64,
    pub summary_bytes: i64,
    pub cache_bytes: i64,
    pub log_bytes: i64,
    pub plugin_bytes: i64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum StatisticsStorageScope {
    #[default]
    Details,
    Cache,
    All,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ClearStorageResult {
    pub storage: StatisticsStorage,
    pub reclaimed_bytes: i64,
}

impl Store {
    pub async fn statistics_storage(&self) -> Result<StatisticsStorage> {
        let (page_count, freelist_count, page_size, file): (i64, i64, i64, String) =
            sqlx::query_as(
                "SELECT page_count, freelist_count, page_size, file
                 FROM pragma_page_count(), pragma_freelist_count(), pragma_page_size(),
                      pragma_database_list()
                 WHERE name = 'main'",
            )
            .fetch_one(&self.pool)
            .await?;

        let (call_count, trace_count, conversation_count): (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM llm_calls),
                    (SELECT COUNT(*) FROM cursor_run_traces),
                    (SELECT COUNT(*) FROM conversations)",
        )
        .fetch_one(&self.pool)
        .await?;

        let (detailed_call_count, request_bytes): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*),
                    COALESCE(SUM(COALESCE(
                        c.request_bytes,
                        (SELECT r.byte_count FROM llm_call_requests r WHERE r.call_id = c.call_id),
                        0
                    )), 0)
             FROM llm_calls c
             WHERE EXISTS (SELECT 1 FROM llm_call_requests r WHERE r.call_id = c.call_id)",
        )
        .fetch_one(&self.pool)
        .await?;

        let response_bytes: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(CASE
                 WHEN c.response_bytes > 0 THEN c.response_bytes
                 ELSE COALESCE(
                     (SELECT SUM(ch.byte_count) FROM llm_call_response_chunks ch WHERE ch.call_id = c.call_id),
                     0
                 )
             END), 0)
             FROM llm_calls c
             WHERE EXISTS (SELECT 1 FROM llm_call_response_chunks ch WHERE ch.call_id = c.call_id)",
        )
        .fetch_one(&self.pool)
        .await?;

        let message_and_round_bytes: i64 = sqlx::query_scalar(
            "SELECT (SELECT COALESCE(SUM(LENGTH(payload_json)), 0) FROM messages)
                  + (SELECT COALESCE(SUM(LENGTH(assistant_json)), 0) FROM tool_rounds)
                  + (SELECT COALESCE(SUM(LENGTH(arguments_json) + COALESCE(LENGTH(result_content), 0)), 0)
                     FROM tool_round_calls)",
        )
        .fetch_one(&self.pool)
        .await?;

        let total_blob_bytes: i64 =
            sqlx::query_scalar("SELECT COALESCE(SUM(LENGTH(data)), 0) FROM blobs")
                .fetch_one(&self.pool)
                .await?;

        let mut trace_only_blob_bytes: i64 = sqlx::query_scalar(
            "WITH trace_ids(blob_id) AS (
                 SELECT DISTINCT blob_id FROM cursor_run_trace_artifacts
                 EXCEPT SELECT parent_blob_id FROM blob_edges
                 EXCEPT SELECT child_blob_id FROM blob_edges
             )
             SELECT COALESCE(SUM(LENGTH(b.data)), 0)
             FROM trace_ids
             JOIN blobs b USING (blob_id)",
        )
        .fetch_one(&self.pool)
        .await?;

        let durable_image_ids = durable_message_image_blob_ids(&self.pool).await?;
        for id in &durable_image_ids {
            let shared_bytes: Option<i64> = sqlx::query_scalar(
                "SELECT LENGTH(b.data)
                 FROM blobs b
                 WHERE b.blob_id = ?
                   AND EXISTS (SELECT 1 FROM cursor_run_trace_artifacts a WHERE a.blob_id = b.blob_id)
                   AND NOT EXISTS (SELECT 1 FROM blob_edges e WHERE e.parent_blob_id = b.blob_id)
                   AND NOT EXISTS (SELECT 1 FROM blob_edges e WHERE e.child_blob_id = b.blob_id)",
            )
            .bind(id.as_slice())
            .fetch_optional(&self.pool)
            .await?;
            if let Some(bytes) = shared_bytes {
                trace_only_blob_bytes = trace_only_blob_bytes.saturating_sub(bytes);
            }
        }

        let logical_db_bytes = page_count.saturating_mul(page_size);
        let free_bytes = freelist_count.saturating_mul(page_size);
        let (data_dir, database_bytes, cache_bytes, log_bytes, plugin_bytes) = if file.is_empty() {
            (None, logical_db_bytes, 0, 0, 0)
        } else {
            tokio::task::spawn_blocking(move || inspect_disk_footprint(&file, logical_db_bytes))
                .await
                .map_err(|error| {
                    crate::Error::Store(format!("storage inspection task failed: {error}"))
                })?
        };

        let free_bytes = free_bytes.min(database_bytes);
        let active_db_bytes = database_bytes.saturating_sub(free_bytes);
        let raw_detail_bytes = request_bytes
            .saturating_add(response_bytes)
            .saturating_add(trace_only_blob_bytes);
        let conversation_blob_bytes = total_blob_bytes.saturating_sub(trace_only_blob_bytes);
        let raw_conversation_bytes =
            message_and_round_bytes.saturating_add(conversation_blob_bytes);

        let detail_bytes = raw_detail_bytes.min(active_db_bytes);
        let conversation_bytes =
            raw_conversation_bytes.min(active_db_bytes.saturating_sub(detail_bytes));
        let summary_bytes = active_db_bytes
            .saturating_sub(detail_bytes)
            .saturating_sub(conversation_bytes);

        Ok(StatisticsStorage {
            data_dir,
            call_count,
            detailed_call_count,
            trace_count,
            conversation_count,
            database_bytes,
            free_bytes,
            detail_bytes,
            conversation_bytes,
            summary_bytes,
            cache_bytes,
            log_bytes,
            plugin_bytes,
        })
    }

    pub async fn clear_statistics_storage(
        &self,
        scope: StatisticsStorageScope,
    ) -> Result<ClearStorageResult> {
        let before = self.statistics_storage().await?;

        match scope {
            StatisticsStorageScope::Details => {
                let mut session = self.write_session().await?;
                let mut transaction = session.begin().await?;
                Self::clear_detail_storage_tx(&mut transaction).await?;
                transaction.commit().await?;
                session.committed();
                drop(session);
                if let Err(error) = self.compact().await {
                    tracing::warn!(%error, "post-cleanup database compaction skipped");
                }
            }
            StatisticsStorageScope::Cache => {
                if let Some(dir) = before.data_dir.clone() {
                    clear_cache_directory(std::path::PathBuf::from(dir).join("cache")).await?;
                }
            }
            StatisticsStorageScope::All => {
                let mut session = self.write_session().await?;
                let mut transaction = session.begin().await?;
                Self::clear_detail_storage_tx(&mut transaction).await?;
                sqlx::query("DELETE FROM llm_calls")
                    .execute(&mut *transaction)
                    .await?;
                sqlx::query("DELETE FROM cursor_run_traces")
                    .execute(&mut *transaction)
                    .await?;
                transaction.commit().await?;
                session.committed();
                drop(session);
                if let Some(dir) = before.data_dir.clone() {
                    clear_cache_directory(std::path::PathBuf::from(dir).join("cache")).await?;
                }
                if let Err(error) = self.compact().await {
                    tracing::warn!(%error, "post-cleanup database compaction skipped");
                }
            }
        }

        let after = self.statistics_storage().await?;
        let before_footprint = before.database_bytes.saturating_add(before.cache_bytes);
        let after_footprint = after.database_bytes.saturating_add(after.cache_bytes);
        let freed_pages = after.free_bytes.saturating_sub(before.free_bytes);
        let reclaimed_bytes = before_footprint
            .saturating_sub(after_footprint)
            .max(freed_pages);

        Ok(ClearStorageResult {
            storage: after,
            reclaimed_bytes,
        })
    }

    async fn clear_detail_storage_tx(transaction: &mut SqliteConnection) -> Result<()> {
        sqlx::query("DELETE FROM llm_call_requests")
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM llm_call_response_chunks")
            .execute(&mut *transaction)
            .await?;
        Self::clear_trace_artifacts_tx(transaction).await
    }

    async fn clear_trace_artifacts_tx(transaction: &mut SqliteConnection) -> Result<()> {
        sqlx::query(
            "CREATE TEMP TABLE IF NOT EXISTS clear_statistics_blob_ids(
                blob_id BLOB PRIMARY KEY
             )",
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query("DELETE FROM clear_statistics_blob_ids")
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "INSERT OR IGNORE INTO clear_statistics_blob_ids(blob_id)
             SELECT blob_id FROM cursor_run_trace_artifacts",
        )
        .execute(&mut *transaction)
        .await?;
        // Read tool image attachments are durable conversation references and must
        // survive trace cleanup even when a trace artifact also cited the same blob.
        let read_images: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT json_extract(payload_json, '$.content.image.blob_id')
             FROM messages WHERE json_type(payload_json, '$.content.image.blob_id') = 'text'",
        )
        .fetch_all(&mut *transaction)
        .await?;
        for encoded in read_images {
            if let Ok(id) = super::BlobId::from_base64(&encoded) {
                sqlx::query("DELETE FROM clear_statistics_blob_ids WHERE blob_id = ?")
                    .bind(id.as_bytes().as_slice())
                    .execute(&mut *transaction)
                    .await?;
            }
        }
        sqlx::query("DELETE FROM cursor_run_trace_artifacts")
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "DELETE FROM blobs
             WHERE blob_id IN (SELECT blob_id FROM clear_statistics_blob_ids)
               AND NOT EXISTS (
                   SELECT 1 FROM cursor_run_trace_artifacts a WHERE a.blob_id = blobs.blob_id
               )
               AND NOT EXISTS (
                   SELECT 1 FROM blob_edges e WHERE e.parent_blob_id = blobs.blob_id
               )
               AND NOT EXISTS (
                   SELECT 1 FROM blob_edges e WHERE e.child_blob_id = blobs.blob_id
               )",
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query("DROP TABLE clear_statistics_blob_ids")
            .execute(&mut *transaction)
            .await?;
        Ok(())
    }
}

async fn durable_message_image_blob_ids(pool: &sqlx::SqlitePool) -> Result<Vec<[u8; 32]>> {
    let encoded: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT json_extract(payload_json, '$.content.image.blob_id')
         FROM messages WHERE json_type(payload_json, '$.content.image.blob_id') = 'text'",
    )
    .fetch_all(pool)
    .await?;
    Ok(encoded
        .into_iter()
        .filter_map(|value| super::BlobId::from_base64(&value).ok())
        .map(|id| *id.as_bytes())
        .collect())
}

fn inspect_disk_footprint(
    db_file: &str,
    logical_db_bytes: i64,
) -> (Option<String>, i64, i64, i64, i64) {
    let db_path = std::path::Path::new(db_file);
    let main_bytes = file_bytes(db_path);
    let wal_bytes = file_bytes(std::path::Path::new(&format!("{db_file}-wal")));
    let shm_bytes = file_bytes(std::path::Path::new(&format!("{db_file}-shm")));
    let physical_db = main_bytes
        .saturating_add(wal_bytes)
        .saturating_add(shm_bytes);
    let database_bytes = if physical_db > 0 {
        physical_db
    } else {
        logical_db_bytes
    };

    let Some(root) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return (None, database_bytes, 0, 0, 0);
    };
    let cache_bytes = directory_bytes(&root.join("cache"));
    let log_bytes = directory_bytes(&root.join("logs"));
    let plugin_bytes = directory_bytes(&root.join("plugins"));
    (
        Some(root.to_string_lossy().into_owned()),
        database_bytes,
        cache_bytes,
        log_bytes,
        plugin_bytes,
    )
}

fn file_bytes(path: &std::path::Path) -> i64 {
    std::fs::metadata(path)
        .map(|meta| meta.len().min(i64::MAX as u64) as i64)
        .unwrap_or(0)
}

fn directory_bytes(root: &std::path::Path) -> i64 {
    let mut total: i64 = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if file_type.is_file() {
                if let Ok(meta) = entry.metadata() {
                    total = total.saturating_add(meta.len().min(i64::MAX as u64) as i64);
                }
            }
        }
    }
    total
}

async fn clear_cache_directory(cache_dir: std::path::PathBuf) -> Result<()> {
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        if !cache_dir.exists() {
            return Ok(());
        }
        let web_dir_existed = cache_dir.join("web").is_dir();
        if let Ok(entries) = std::fs::read_dir(&cache_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_dir() {
                    let _ = std::fs::remove_dir_all(&path);
                } else {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        if web_dir_existed {
            std::fs::create_dir_all(cache_dir.join("web"))?;
        }
        Ok(())
    })
    .await
    .map_err(|error| crate::Error::Store(format!("cache cleanup task failed: {error}")))??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::store::BlobId;

    async fn seeded_store() -> (tempfile::TempDir, Store, BlobId, BlobId, BlobId) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::create_dir_all(root.join("cache").join("web")).unwrap();
        fs::write(
            root.join("cache").join("web").join("page.txt"),
            vec![b'w'; 4_096],
        )
        .unwrap();
        fs::write(root.join("cache").join("semble.onnx"), vec![b'm'; 2_048]).unwrap();
        fs::create_dir_all(root.join("logs")).unwrap();
        fs::write(root.join("logs").join("cursor-byok.log"), vec![b'l'; 1_024]).unwrap();
        fs::create_dir_all(root.join("plugins").join("runtime")).unwrap();
        fs::write(
            root.join("plugins").join("runtime").join("deno"),
            vec![b'p'; 8_192],
        )
        .unwrap();

        let database_url = format!("sqlite://{}", root.join("cursor-byok.db").display());
        let store = Store::connect(&database_url).await.unwrap();

        let trace_blob = BlobId::from_bytes(&[1u8; 32]).unwrap();
        let wire_blob = BlobId::from_bytes(&[2u8; 32]).unwrap();
        let read_image_blob = BlobId::from_bytes(&[3u8; 32]).unwrap();
        for (id, fill, len) in [
            (&trace_blob, b't', 64 * 1024),
            (&wire_blob, b'e', 8 * 1024),
            (&read_image_blob, b'i', 12 * 1024),
        ] {
            sqlx::query("INSERT INTO blobs(blob_id, data, created_at_ms) VALUES (?, ?, 100)")
                .bind(id.as_bytes().as_slice())
                .bind(vec![fill; len])
                .execute(&store.pool)
                .await
                .unwrap();
        }
        sqlx::query(
            "INSERT INTO blob_edges(parent_blob_id, child_blob_id, field_name) VALUES (?, ?, 'root')",
        )
        .bind(wire_blob.as_bytes().as_slice())
        .bind(wire_blob.as_bytes().as_slice())
        .execute(&store.pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO conversations(conversation_id, current_checkpoint_id, active_run_id, updated_at_ms)
             VALUES ('conv-1', NULL, NULL, 100)",
        )
        .execute(&store.pool)
        .await
        .unwrap();
        let image_payload = serde_json::json!({
            "content": { "image": { "blob_id": read_image_blob.to_base64() } },
            "text": "x".repeat(4096),
        })
        .to_string();
        sqlx::query(
            "INSERT INTO messages(conversation_id, message_id, role, origin, payload_json, created_at_ms)
             VALUES ('conv-1', 'msg-1', 'user', 'cursor', ?, 100)",
        )
        .bind(&image_payload)
        .execute(&store.pool)
        .await
        .unwrap();

        let req_body = "r".repeat(128 * 1024);
        let resp_chunk = vec![b's'; 96 * 1024];
        sqlx::query(
            "INSERT INTO llm_calls(call_id, run_id, conversation_id, provider_call_index,
                provider_type, provider_url, request_type, request_url, model_id,
                display_name, status, created_at_ms, message_count, tool_count,
                request_bytes, response_bytes, stream_event_count, detailed, fast)
             VALUES ('call-detailed', 'run-1', 'conv-1', 0, 'openai', 'https://api.example',
                'chat', 'https://api.example/v1/chat', 'gpt-5', 'GPT-5', 'succeeded',
                100, 2, 0, ?, ?, 1, 1, 0),
                    ('call-summary', 'run-2', 'conv-1', 0, 'openai', 'https://api.example',
                'chat', 'https://api.example/v1/chat', 'gpt-5', 'GPT-5', 'succeeded',
                200, 1, 0, 512, 256, 1, 0, 0)",
        )
        .bind(req_body.len() as i64)
        .bind(resp_chunk.len() as i64)
        .execute(&store.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO llm_call_requests(call_id, headers_json, body_json, byte_count)
             VALUES ('call-detailed', '{}', ?, ?)",
        )
        .bind(&req_body)
        .bind(req_body.len() as i64)
        .execute(&store.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO llm_call_response_chunks(call_id, seq, received_offset_ms, data, byte_count)
             VALUES ('call-detailed', 0, 10, ?, ?)",
        )
        .bind(&resp_chunk)
        .bind(resp_chunk.len() as i64)
        .execute(&store.pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO cursor_run_traces(request_id, conversation_id, route, model_id, status, received_at_ms)
             VALUES ('trace-1', 'conv-1', 'local_byok', 'gpt-5', 'succeeded', 100)",
        )
        .execute(&store.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO cursor_run_trace_artifacts(request_id, seq, artifact_type, source, blob_id, metadata_json, created_at_ms)
             VALUES ('trace-1', 0, 'request', 'cursor_client', ?, '{}', 100),
                    ('trace-1', 1, 'image_ref', 'byok_server', ?, '{}', 100)",
        )
        .bind(trace_blob.as_bytes().as_slice())
        .bind(read_image_blob.as_bytes().as_slice())
        .execute(&store.pool)
        .await
        .unwrap();

        (directory, store, trace_blob, wire_blob, read_image_blob)
    }

    #[tokio::test]
    async fn storage_breakdown_partitions_database_payloads_and_sibling_directories() {
        let (directory, store, _trace_blob, _wire_blob, _image_blob) = seeded_store().await;
        let snapshot = store.statistics_storage().await.unwrap();

        assert_eq!(
            snapshot.data_dir.as_deref(),
            Some(directory.path().to_string_lossy().as_ref())
        );
        assert_eq!(snapshot.call_count, 2);
        assert_eq!(snapshot.detailed_call_count, 1);
        assert_eq!(snapshot.trace_count, 1);
        assert_eq!(snapshot.conversation_count, 1);
        assert_eq!(snapshot.cache_bytes, 4_096 + 2_048);
        assert_eq!(snapshot.log_bytes, 1_024);
        assert_eq!(snapshot.plugin_bytes, 8_192);
        assert!(snapshot.detail_bytes >= (128 + 96 + 64) * 1024);
        assert!(snapshot.conversation_bytes >= (8 + 12 + 4) * 1024);
        assert_eq!(
            snapshot.detail_bytes
                + snapshot.conversation_bytes
                + snapshot.summary_bytes
                + snapshot.free_bytes,
            snapshot.database_bytes,
            "database category segments must sum to exact database_bytes"
        );
    }

    #[tokio::test]
    async fn clearing_details_compacts_payloads_while_preserving_summaries_conversations_and_message_images(
    ) {
        let (directory, store, trace_blob, wire_blob, read_image_blob) = seeded_store().await;
        let disk_len = |root: &std::path::Path| {
            file_bytes(&root.join("cursor-byok.db")) + file_bytes(&root.join("cursor-byok.db-wal"))
        };
        let before_file_len = disk_len(directory.path());

        let cleared = store
            .clear_statistics_storage(StatisticsStorageScope::Details)
            .await
            .unwrap();
        let after_file_len = disk_len(directory.path());

        assert!(cleared.reclaimed_bytes > 200 * 1024);
        assert!(after_file_len < before_file_len);
        assert_eq!(cleared.storage.call_count, 2);
        assert_eq!(cleared.storage.detailed_call_count, 0);
        assert_eq!(cleared.storage.trace_count, 1);
        assert_eq!(cleared.storage.conversation_count, 1);
        assert_eq!(cleared.storage.detail_bytes, 0);
        assert_eq!(cleared.storage.cache_bytes, 4_096 + 2_048);

        let remaining_blobs: Vec<Vec<u8>> =
            sqlx::query_scalar("SELECT blob_id FROM blobs ORDER BY blob_id")
                .fetch_all(&store.pool)
                .await
                .unwrap();
        assert!(!remaining_blobs.contains(&trace_blob.as_bytes().to_vec()));
        assert!(remaining_blobs.contains(&wire_blob.as_bytes().to_vec()));
        assert!(
            remaining_blobs.contains(&read_image_blob.as_bytes().to_vec()),
            "Read tool image blobs referenced by messages must survive trace cleanup"
        );
    }

    #[tokio::test]
    async fn clearing_cache_wipes_cached_files_but_keeps_web_cache_dir_and_database_intact() {
        let (directory, store, _trace_blob, _wire_blob, _image_blob) = seeded_store().await;
        let cleared = store
            .clear_statistics_storage(StatisticsStorageScope::Cache)
            .await
            .unwrap();

        assert_eq!(cleared.reclaimed_bytes, 4_096 + 2_048);
        assert_eq!(cleared.storage.cache_bytes, 0);
        assert_eq!(cleared.storage.detailed_call_count, 1);
        assert!(cleared.storage.detail_bytes >= (128 + 96 + 64) * 1024);
        assert!(
            directory.path().join("cache").join("web").is_dir(),
            "cache/web directory must remain present for in-flight WebCache writes"
        );
    }

    #[tokio::test]
    async fn clearing_all_removes_call_summaries_traces_and_cache_while_preserving_conversations() {
        let (_directory, store, _trace_blob, _wire_blob, read_image_blob) = seeded_store().await;
        let cleared = store
            .clear_statistics_storage(StatisticsStorageScope::All)
            .await
            .unwrap();

        assert!(cleared.reclaimed_bytes > 200 * 1024);
        assert_eq!(cleared.storage.call_count, 0);
        assert_eq!(cleared.storage.detailed_call_count, 0);
        assert_eq!(cleared.storage.trace_count, 0);
        assert_eq!(cleared.storage.detail_bytes, 0);
        assert_eq!(cleared.storage.cache_bytes, 0);
        assert_eq!(cleared.storage.conversation_count, 1);
        assert!(cleared.storage.conversation_bytes >= 12 * 1024);
        let image_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM blobs WHERE blob_id = ?")
            .bind(read_image_blob.as_bytes().as_slice())
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(image_exists, 1);
    }
}
