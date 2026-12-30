use super::{db_err, parse_opt_ts, parse_ts};
use crate::DbPool;
use chrono::Utc;
use neohub_types::{format_ts_utc, Blob, BlobChunk, BlobState, NeoHubError, Result};
use sqlx::Row;
use std::str::FromStr;

pub struct BlobStore<'a>(pub &'a DbPool);

impl<'a> BlobStore<'a> {
    pub async fn get(&self, sha256: &str) -> Result<Option<Blob>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    "SELECT sha256, size_bytes, storage_state, chunk_size_bytes, total_chunks, completed_chunks, ref_count, pin_count, content_media_type, owner_instance_id, lease_expires_at, last_accessed_at, created_at, updated_at FROM blobs WHERE sha256 = $1",
                )
                .bind(sha256)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_pg_blob).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    "SELECT sha256, size_bytes, storage_state, chunk_size_bytes, total_chunks, completed_chunks, ref_count, pin_count, content_media_type, owner_instance_id, lease_expires_at, last_accessed_at, created_at, updated_at FROM blobs WHERE sha256 = ?1",
                )
                .bind(sha256)
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_blob).transpose()
            }
        }
    }

    pub async fn upsert_downloading(
        &self,
        sha256: &str,
        size_bytes: i64,
        chunk_size_bytes: i32,
        total_chunks: i32,
        owner_instance_id: Option<&str>,
    ) -> Result<Blob> {
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO blobs (sha256, size_bytes, storage_state, chunk_size_bytes, total_chunks, completed_chunks, owner_instance_id, last_accessed_at, created_at, updated_at)
                    VALUES ($1, $2, 'downloading', $3, $4, 0, $5, $6, $6, $6)
                    ON CONFLICT (sha256) DO UPDATE SET
                        size_bytes = GREATEST(blobs.size_bytes, EXCLUDED.size_bytes),
                        storage_state = CASE WHEN blobs.storage_state = 'ready' THEN 'ready' ELSE 'downloading' END,
                        chunk_size_bytes = CASE WHEN blobs.storage_state = 'ready' THEN blobs.chunk_size_bytes ELSE EXCLUDED.chunk_size_bytes END,
                        total_chunks = CASE WHEN blobs.storage_state = 'ready' THEN blobs.total_chunks ELSE EXCLUDED.total_chunks END,
                        owner_instance_id = EXCLUDED.owner_instance_id,
                        updated_at = EXCLUDED.updated_at
                    RETURNING sha256, size_bytes, storage_state, chunk_size_bytes, total_chunks, completed_chunks, ref_count, pin_count, content_media_type, owner_instance_id, lease_expires_at, last_accessed_at, created_at, updated_at
                    "#,
                )
                .bind(sha256)
                .bind(size_bytes)
                .bind(chunk_size_bytes)
                .bind(total_chunks.max(1))
                .bind(owner_instance_id)
                .bind(now)
                .fetch_one(pg)
                .await
                .map_err(db_err)?;
                map_pg_blob(&row)
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO blobs (sha256, size_bytes, storage_state, chunk_size_bytes, total_chunks, completed_chunks, owner_instance_id, last_accessed_at, created_at, updated_at)
                    VALUES (?1, ?2, 'downloading', ?3, ?4, 0, ?5, ?6, ?6, ?6)
                    ON CONFLICT (sha256) DO UPDATE SET
                        size_bytes = MAX(blobs.size_bytes, excluded.size_bytes),
                        storage_state = CASE WHEN blobs.storage_state = 'ready' THEN 'ready' ELSE 'downloading' END,
                        chunk_size_bytes = CASE WHEN blobs.storage_state = 'ready' THEN blobs.chunk_size_bytes ELSE excluded.chunk_size_bytes END,
                        total_chunks = CASE WHEN blobs.storage_state = 'ready' THEN blobs.total_chunks ELSE excluded.total_chunks END,
                        owner_instance_id = excluded.owner_instance_id,
                        updated_at = excluded.updated_at
                    RETURNING sha256, size_bytes, storage_state, chunk_size_bytes, total_chunks, completed_chunks, ref_count, pin_count, content_media_type, owner_instance_id, lease_expires_at, last_accessed_at, created_at, updated_at
                    "#,
                )
                .bind(sha256)
                .bind(size_bytes)
                .bind(chunk_size_bytes)
                .bind(total_chunks.max(1))
                .bind(owner_instance_id)
                .bind(&now_s)
                .fetch_one(&sq.writer)
                .await
                .map_err(db_err)?;
                map_sqlite_blob(&row)
            }
        }
    }

    pub async fn ensure_placeholder(&self, sha256: &str, size_bytes: i64) -> Result<()> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    r#"
                    INSERT INTO blobs (sha256, size_bytes, storage_state, total_chunks, completed_chunks, last_accessed_at, created_at, updated_at)
                    VALUES ($1, $2, 'evicted', 1, 0, $3, $3, $3)
                    ON CONFLICT (sha256) DO NOTHING
                    "#,
                )
                .bind(sha256)
                .bind(size_bytes.max(0))
                .bind(now)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    r#"
                    INSERT OR IGNORE INTO blobs (sha256, size_bytes, storage_state, total_chunks, completed_chunks, last_accessed_at, created_at, updated_at)
                    VALUES (?1, ?2, 'evicted', 1, 0, ?3, ?3, ?3)
                    "#,
                )
                .bind(sha256)
                .bind(size_bytes.max(0))
                .bind(format_ts_utc(now))
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn mark_ready(
        &self,
        sha256: &str,
        size_bytes: i64,
        content_media_type: Option<&str>,
    ) -> Result<()> {
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        match self.0 {
            DbPool::Postgres(pg) => {
                let mut tx = pg.begin().await.map_err(db_err)?;
                sqlx::query(
                    r#"
                    INSERT INTO blobs (sha256, size_bytes, storage_state, total_chunks, completed_chunks, content_media_type, last_accessed_at, created_at, updated_at)
                    VALUES ($1, $2, 'ready', 1, 1, $3, $4, $4, $4)
                    ON CONFLICT (sha256) DO UPDATE SET
                        size_bytes = EXCLUDED.size_bytes,
                        storage_state = 'ready',
                        completed_chunks = blobs.total_chunks,
                        content_media_type = COALESCE(EXCLUDED.content_media_type, blobs.content_media_type),
                        owner_instance_id = NULL,
                        lease_expires_at = NULL,
                        last_accessed_at = EXCLUDED.last_accessed_at,
                        updated_at = EXCLUDED.updated_at
                    "#,
                )
                .bind(sha256)
                .bind(size_bytes)
                .bind(content_media_type)
                .bind(now)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
                sqlx::query("DELETE FROM blob_chunks WHERE blob_sha256 = $1")
                    .bind(sha256)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                tx.commit().await.map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                let mut tx = sq.writer.begin().await.map_err(db_err)?;
                sqlx::query(
                    r#"
                    INSERT INTO blobs (sha256, size_bytes, storage_state, total_chunks, completed_chunks, content_media_type, last_accessed_at, created_at, updated_at)
                    VALUES (?1, ?2, 'ready', 1, 1, ?3, ?4, ?4, ?4)
                    ON CONFLICT (sha256) DO UPDATE SET
                        size_bytes = excluded.size_bytes,
                        storage_state = 'ready',
                        completed_chunks = blobs.total_chunks,
                        content_media_type = COALESCE(excluded.content_media_type, blobs.content_media_type),
                        owner_instance_id = NULL,
                        lease_expires_at = NULL,
                        last_accessed_at = excluded.last_accessed_at,
                        updated_at = excluded.updated_at
                    "#,
                )
                .bind(sha256)
                .bind(size_bytes)
                .bind(content_media_type)
                .bind(&now_s)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
                sqlx::query("DELETE FROM blob_chunks WHERE blob_sha256 = ?1")
                    .bind(sha256)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                tx.commit().await.map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn mark_state(&self, sha256: &str, state: BlobState) -> Result<()> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    "UPDATE blobs SET storage_state = $1, updated_at = $2 WHERE sha256 = $3",
                )
                .bind(state.as_str())
                .bind(now)
                .bind(sha256)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    "UPDATE blobs SET storage_state = ?1, updated_at = ?2 WHERE sha256 = ?3",
                )
                .bind(state.as_str())
                .bind(format_ts_utc(now))
                .bind(sha256)
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn upsert_chunk(
        &self,
        blob_sha256: &str,
        chunk_index: i32,
        offset_bytes: i64,
        length_bytes: i32,
        blake3_hex: Option<&str>,
    ) -> Result<()> {
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    r#"
                    INSERT INTO blob_chunks (blob_sha256, chunk_index, offset_bytes, length_bytes, blake3_hex, completed_at)
                    VALUES ($1, $2, $3, $4, $5, $6)
                    ON CONFLICT (blob_sha256, chunk_index) DO UPDATE SET
                        blake3_hex = EXCLUDED.blake3_hex,
                        completed_at = EXCLUDED.completed_at
                    "#,
                )
                .bind(blob_sha256)
                .bind(chunk_index)
                .bind(offset_bytes)
                .bind(length_bytes)
                .bind(blake3_hex)
                .bind(now)
                .execute(pg)
                .await
                .map_err(db_err)?;
                sqlx::query(
                    "UPDATE blobs SET completed_chunks = (SELECT COUNT(*) FROM blob_chunks WHERE blob_sha256 = $1), updated_at = $2 WHERE sha256 = $1",
                )
                .bind(blob_sha256)
                .bind(now)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    r#"
                    INSERT INTO blob_chunks (blob_sha256, chunk_index, offset_bytes, length_bytes, blake3_hex, completed_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                    ON CONFLICT (blob_sha256, chunk_index) DO UPDATE SET
                        blake3_hex = excluded.blake3_hex,
                        completed_at = excluded.completed_at
                    "#,
                )
                .bind(blob_sha256)
                .bind(chunk_index)
                .bind(offset_bytes)
                .bind(length_bytes)
                .bind(blake3_hex)
                .bind(&now_s)
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
                sqlx::query(
                    "UPDATE blobs SET completed_chunks = (SELECT COUNT(*) FROM blob_chunks WHERE blob_sha256 = ?1), updated_at = ?2 WHERE sha256 = ?1",
                )
                .bind(blob_sha256)
                .bind(&now_s)
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn list_chunks(&self, blob_sha256: &str) -> Result<Vec<BlobChunk>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    "SELECT blob_sha256, chunk_index, offset_bytes, length_bytes, blake3_hex, completed_at FROM blob_chunks WHERE blob_sha256 = $1 ORDER BY chunk_index ASC",
                )
                .bind(blob_sha256)
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                Ok(rows
                    .iter()
                    .map(|r| BlobChunk {
                        blob_sha256: r.get("blob_sha256"),
                        chunk_index: r.get("chunk_index"),
                        offset_bytes: r.get("offset_bytes"),
                        length_bytes: r.get("length_bytes"),
                        blake3_hex: r.get("blake3_hex"),
                        completed_at: r.get("completed_at"),
                    })
                    .collect())
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    "SELECT blob_sha256, chunk_index, offset_bytes, length_bytes, blake3_hex, completed_at FROM blob_chunks WHERE blob_sha256 = ?1 ORDER BY chunk_index ASC",
                )
                .bind(blob_sha256)
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter()
                    .map(|r| {
                        let ts_s: String = r.get("completed_at");
                        Ok(BlobChunk {
                            blob_sha256: r.get("blob_sha256"),
                            chunk_index: r.get("chunk_index"),
                            offset_bytes: r.get("offset_bytes"),
                            length_bytes: r.get("length_bytes"),
                            blake3_hex: r.get("blake3_hex"),
                            completed_at: parse_ts(&ts_s)?,
                        })
                    })
                    .collect()
            }
        }
    }

    pub async fn clear_chunks(&self, blob_sha256: &str) -> Result<()> {
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query("DELETE FROM blob_chunks WHERE blob_sha256 = $1")
                    .bind(blob_sha256)
                    .execute(pg)
                    .await
                    .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query("DELETE FROM blob_chunks WHERE blob_sha256 = ?1")
                    .bind(blob_sha256)
                    .execute(&sq.writer)
                    .await
                    .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn list_gc_candidates(&self, limit: i64) -> Result<Vec<Blob>> {
        // Only ready, unpinned blobs that are NOT referenced exclusively by hosted repositories.
        let sql_pg = r#"
            SELECT b.sha256, b.size_bytes, b.storage_state, b.chunk_size_bytes, b.total_chunks,
                   b.completed_chunks, b.ref_count, b.pin_count, b.content_media_type,
                   b.owner_instance_id, b.lease_expires_at, b.last_accessed_at, b.created_at, b.updated_at
            FROM blobs b
            WHERE b.storage_state = 'ready'
              AND b.pin_count = 0
              AND NOT EXISTS (
                  SELECT 1 FROM tree_entries te
                  JOIN revisions rev ON rev.id = te.revision_id
                  JOIN repositories r ON r.id = rev.repository_id
                  WHERE te.blob_sha256 = b.sha256 AND r.sync_mode = 'hosted'
              )
            ORDER BY b.last_accessed_at ASC
            LIMIT $1
        "#;
        let sql_sq = sql_pg.replace("$1", "?1");
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(sql_pg)
                    .bind(limit)
                    .fetch_all(pg)
                    .await
                    .map_err(db_err)?;
                rows.iter().map(map_pg_blob).collect()
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(&sql_sq)
                    .bind(limit)
                    .fetch_all(&sq.reader)
                    .await
                    .map_err(db_err)?;
                rows.iter().map(map_sqlite_blob).collect()
            }
        }
    }

    pub async fn storage_totals(&self) -> Result<(u64, u64, u64, u64)> {
        // Returns (ready_count, ready_bytes, staging_bytes, pinned_bytes)
        let sql = r#"
            SELECT
                COUNT(CASE WHEN storage_state = 'ready' THEN 1 END),
                COALESCE(SUM(CASE WHEN storage_state = 'ready' THEN size_bytes ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN storage_state = 'downloading' THEN size_bytes ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN storage_state = 'ready' AND pin_count > 0 THEN size_bytes ELSE 0 END), 0)
            FROM blobs
        "#;
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(sql).fetch_one(pg).await.map_err(db_err)?;
                let c: i64 = row.get(0);
                let r: i64 = row.get(1);
                let s: i64 = row.get(2);
                let p: i64 = row.get(3);
                Ok((
                    c.max(0) as u64,
                    r.max(0) as u64,
                    s.max(0) as u64,
                    p.max(0) as u64,
                ))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(sql)
                    .fetch_one(&sq.reader)
                    .await
                    .map_err(db_err)?;
                let c: i64 = row.get(0);
                let r: i64 = row.get(1);
                let s: i64 = row.get(2);
                let p: i64 = row.get(3);
                Ok((
                    c.max(0) as u64,
                    r.max(0) as u64,
                    s.max(0) as u64,
                    p.max(0) as u64,
                ))
            }
        }
    }

    pub async fn batch_touch_access(&self, sha256s: &[String]) -> Result<()> {
        if sha256s.is_empty() {
            return Ok(());
        }
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        match self.0 {
            DbPool::Postgres(pg) => {
                let mut tx = pg.begin().await.map_err(db_err)?;
                for sha in sha256s {
                    sqlx::query(
                        "UPDATE blobs SET last_accessed_at = $1, updated_at = $1 WHERE sha256 = $2",
                    )
                    .bind(now)
                    .bind(sha)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                }
                tx.commit().await.map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                let mut tx = sq.writer.begin().await.map_err(db_err)?;
                for sha in sha256s {
                    sqlx::query(
                        "UPDATE blobs SET last_accessed_at = ?1, updated_at = ?1 WHERE sha256 = ?2",
                    )
                    .bind(&now_s)
                    .bind(sha)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                }
                tx.commit().await.map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn set_last_accessed(&self, sha256: &str, ts: chrono::DateTime<Utc>) -> Result<()> {
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query("UPDATE blobs SET last_accessed_at = $1 WHERE sha256 = $2")
                    .bind(ts)
                    .bind(sha256)
                    .execute(pg)
                    .await
                    .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query("UPDATE blobs SET last_accessed_at = ?1 WHERE sha256 = ?2")
                    .bind(format_ts_utc(ts))
                    .bind(sha256)
                    .execute(&sq.writer)
                    .await
                    .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn adjust_ref_and_pin(
        &self,
        sha256: &str,
        ref_delta: i64,
        pin_delta: i64,
    ) -> Result<()> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    "UPDATE blobs SET ref_count = GREATEST(0, ref_count + $1), pin_count = GREATEST(0, pin_count + $2), updated_at = $3 WHERE sha256 = $4",
                )
                .bind(ref_delta)
                .bind(pin_delta)
                .bind(now)
                .bind(sha256)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    "UPDATE blobs SET ref_count = MAX(0, ref_count + ?1), pin_count = MAX(0, pin_count + ?2), updated_at = ?3 WHERE sha256 = ?4",
                )
                .bind(ref_delta)
                .bind(pin_delta)
                .bind(format_ts_utc(now))
                .bind(sha256)
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }
}

fn map_pg_blob(row: &sqlx::postgres::PgRow) -> Result<Blob> {
    let state_s: String = row.get("storage_state");
    Ok(Blob {
        sha256: row.get("sha256"),
        size_bytes: row.get("size_bytes"),
        storage_state: BlobState::from_str(&state_s).map_err(NeoHubError::Database)?,
        chunk_size_bytes: row.get("chunk_size_bytes"),
        total_chunks: row.get("total_chunks"),
        completed_chunks: row.get("completed_chunks"),
        ref_count: row.get("ref_count"),
        pin_count: row.get("pin_count"),
        content_media_type: row.get("content_media_type"),
        owner_instance_id: row.get("owner_instance_id"),
        lease_expires_at: row.get("lease_expires_at"),
        last_accessed_at: row.get("last_accessed_at"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

fn map_sqlite_blob(row: &sqlx::sqlite::SqliteRow) -> Result<Blob> {
    let state_s: String = row.get("storage_state");
    let lease_s: Option<String> = row.get("lease_expires_at");
    let last_s: String = row.get("last_accessed_at");
    let created_s: String = row.get("created_at");
    let updated_s: String = row.get("updated_at");
    Ok(Blob {
        sha256: row.get("sha256"),
        size_bytes: row.get("size_bytes"),
        storage_state: BlobState::from_str(&state_s).map_err(NeoHubError::Database)?,
        chunk_size_bytes: row.get("chunk_size_bytes"),
        total_chunks: row.get("total_chunks"),
        completed_chunks: row.get("completed_chunks"),
        ref_count: row.get("ref_count"),
        pin_count: row.get("pin_count"),
        content_media_type: row.get("content_media_type"),
        owner_instance_id: row.get("owner_instance_id"),
        lease_expires_at: parse_opt_ts(lease_s),
        last_accessed_at: parse_ts(&last_s)?,
        created_at: parse_ts(&created_s)?,
        updated_at: parse_ts(&updated_s)?,
    })
}
