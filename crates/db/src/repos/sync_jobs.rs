use super::{db_err, parse_opt_ts, parse_ts, parse_uuid};
use crate::DbPool;
use chrono::{Duration, Utc};
use neohub_types::{
    format_ts_utc, new_uuid_v7, JobStatus, JobType, NeoHubError, Result, SyncJob, SyncJobPayload,
};
use sqlx::Row;
use std::str::FromStr;
use uuid::Uuid;

pub struct SyncJobStore<'a>(pub &'a DbPool);

impl<'a> SyncJobStore<'a> {
    pub async fn create(
        &self,
        job_type: JobType,
        repository_id: Option<Uuid>,
        target_revision: Option<&str>,
        payload: &SyncJobPayload,
        priority: i32,
    ) -> Result<SyncJob> {
        let id = new_uuid_v7();
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        let payload_s =
            serde_json::to_string(payload).map_err(|e| NeoHubError::Internal(e.to_string()))?;

        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO sync_jobs (id, job_type, repository_id, target_revision, payload, status, priority, next_run_at, created_at, updated_at)
                    VALUES ($1, $2, $3, $4, $5, 'pending', $6, $7, $7, $7)
                    RETURNING *
                    "#,
                )
                .bind(id)
                .bind(job_type.as_str())
                .bind(repository_id)
                .bind(target_revision)
                .bind(sqlx::types::Json(payload.clone()))
                .bind(priority)
                .bind(now)
                .fetch_one(pg)
                .await
                .map_err(db_err)?;
                map_pg_job(&row)
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO sync_jobs (id, job_type, repository_id, target_revision, payload, status, priority, next_run_at, created_at, updated_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, ?7, ?7, ?7)
                    RETURNING *
                    "#,
                )
                .bind(id.to_string())
                .bind(job_type.as_str())
                .bind(repository_id.map(|u| u.to_string()))
                .bind(target_revision)
                .bind(payload_s)
                .bind(priority)
                .bind(&now_s)
                .fetch_one(&sq.writer)
                .await
                .map_err(db_err)?;
                map_sqlite_job(&row)
            }
        }
    }

    /// Dual-dialect Redis-less atomic job claiming.
    /// PostgreSQL uses `FOR UPDATE SKIP LOCKED`; SQLite executes under `BEGIN IMMEDIATE` on the single writer pool.
    pub async fn claim_next(&self, worker_id: &str) -> Result<Option<SyncJob>> {
        let now = Utc::now();
        let stale_before = now - Duration::seconds(60);
        let now_s = format_ts_utc(now);
        let stale_s = format_ts_utc(stale_before);

        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    r#"
                    UPDATE sync_jobs
                    SET status = 'running',
                        worker_id = $1,
                        started_at = COALESCE(started_at, NOW()),
                        heartbeat_at = NOW(),
                        attempts = attempts + 1,
                        updated_at = NOW()
                    WHERE id = (
                        SELECT id FROM sync_jobs
                        WHERE (
                            (status = 'pending' AND next_run_at <= NOW())
                            OR (status = 'running' AND heartbeat_at < NOW() - INTERVAL '60 seconds')
                        )
                        AND attempts < max_attempts
                        ORDER BY priority DESC, created_at ASC
                        FOR UPDATE SKIP LOCKED
                        LIMIT 1
                    )
                    RETURNING *
                    "#,
                )
                .bind(worker_id)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_pg_job).transpose()
            }
            DbPool::Sqlite(sq) => {
                let mut conn = sq.writer.acquire().await.map_err(db_err)?;
                sqlx::query("BEGIN IMMEDIATE")
                    .execute(&mut *conn)
                    .await
                    .map_err(db_err)?;
                let res = sqlx::query(
                    r#"
                    UPDATE sync_jobs
                    SET status = 'running',
                        worker_id = ?1,
                        started_at = COALESCE(started_at, ?2),
                        heartbeat_at = ?2,
                        attempts = attempts + 1,
                        updated_at = ?2
                    WHERE id = (
                        SELECT id FROM sync_jobs
                        WHERE (
                            (status = 'pending' AND next_run_at <= ?2)
                            OR (status = 'running' AND heartbeat_at < ?3)
                        )
                        AND attempts < max_attempts
                        ORDER BY priority DESC, created_at ASC
                        LIMIT 1
                    )
                    RETURNING *
                    "#,
                )
                .bind(worker_id)
                .bind(&now_s)
                .bind(&stale_s)
                .fetch_optional(&mut *conn)
                .await;
                match res {
                    Ok(row) => {
                        sqlx::query("COMMIT")
                            .execute(&mut *conn)
                            .await
                            .map_err(db_err)?;
                        row.as_ref().map(map_sqlite_job).transpose()
                    }
                    Err(e) => {
                        let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                        Err(db_err(e))
                    }
                }
            }
        }
    }

    pub async fn touch_heartbeat(&self, id: Uuid) -> Result<()> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    "UPDATE sync_jobs SET heartbeat_at = $1, updated_at = $1 WHERE id = $2",
                )
                .bind(now)
                .bind(id)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    "UPDATE sync_jobs SET heartbeat_at = ?1, updated_at = ?1 WHERE id = ?2",
                )
                .bind(format_ts_utc(now))
                .bind(id.to_string())
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn heartbeat(&self, id: Uuid, progress_bytes: i64, total_bytes: i64) -> Result<()> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    "UPDATE sync_jobs SET heartbeat_at = $1, progress_bytes = $2, total_bytes = $3, updated_at = $1 WHERE id = $4",
                )
                .bind(now)
                .bind(progress_bytes.max(0))
                .bind(total_bytes.max(0))
                .bind(id)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    "UPDATE sync_jobs SET heartbeat_at = ?1, progress_bytes = ?2, total_bytes = ?3, updated_at = ?1 WHERE id = ?4",
                )
                .bind(format_ts_utc(now))
                .bind(progress_bytes.max(0))
                .bind(total_bytes.max(0))
                .bind(id.to_string())
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn mark_succeeded(&self, id: Uuid, total_bytes: i64) -> Result<()> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    "UPDATE sync_jobs SET status = 'succeeded', progress_bytes = $1, total_bytes = $1, finished_at = $2, updated_at = $2, last_error = NULL WHERE id = $3",
                )
                .bind(total_bytes.max(0))
                .bind(now)
                .bind(id)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    "UPDATE sync_jobs SET status = 'succeeded', progress_bytes = ?1, total_bytes = ?1, finished_at = ?2, updated_at = ?2, last_error = NULL WHERE id = ?3",
                )
                .bind(total_bytes.max(0))
                .bind(format_ts_utc(now))
                .bind(id.to_string())
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn mark_failed_or_retry(&self, id: Uuid, err_msg: &str) -> Result<()> {
        let Some(job) = self.get(id).await? else {
            return Ok(());
        };
        if job.status == JobStatus::Cancelled {
            return Ok(());
        }
        let now = Utc::now();
        let (new_status, next_run, finished) = if job.attempts < job.max_attempts {
            let backoff_secs = (2i64).pow(job.attempts.min(6) as u32) * 5;
            (
                JobStatus::Pending,
                now + Duration::seconds(backoff_secs),
                None,
            )
        } else {
            (JobStatus::Failed, now, Some(now))
        };

        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    "UPDATE sync_jobs SET status = $1, last_error = $2, next_run_at = $3, finished_at = $4, updated_at = $5 WHERE id = $6",
                )
                .bind(new_status.as_str())
                .bind(err_msg)
                .bind(next_run)
                .bind(finished)
                .bind(now)
                .bind(id)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    "UPDATE sync_jobs SET status = ?1, last_error = ?2, next_run_at = ?3, finished_at = ?4, updated_at = ?5 WHERE id = ?6",
                )
                .bind(new_status.as_str())
                .bind(err_msg)
                .bind(format_ts_utc(next_run))
                .bind(finished.map(format_ts_utc))
                .bind(format_ts_utc(now))
                .bind(id.to_string())
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn cancel(&self, id: Uuid) -> Result<bool> {
        let now = Utc::now();
        let affected = match self.0 {
            DbPool::Postgres(pg) => sqlx::query(
                "UPDATE sync_jobs SET status = 'cancelled', finished_at = $1, updated_at = $1 WHERE id = $2 AND status IN ('pending', 'running')",
            )
            .bind(now)
            .bind(id)
            .execute(pg)
            .await
            .map_err(db_err)?
            .rows_affected(),
            DbPool::Sqlite(sq) => sqlx::query(
                "UPDATE sync_jobs SET status = 'cancelled', finished_at = ?1, updated_at = ?1 WHERE id = ?2 AND status IN ('pending', 'running')",
            )
            .bind(format_ts_utc(now))
            .bind(id.to_string())
            .execute(&sq.writer)
            .await
            .map_err(db_err)?
            .rows_affected(),
        };
        Ok(affected > 0)
    }

    pub async fn retry(&self, id: Uuid) -> Result<bool> {
        let now = Utc::now();
        let affected = match self.0 {
            DbPool::Postgres(pg) => sqlx::query(
                "UPDATE sync_jobs SET status = 'pending', attempts = 0, next_run_at = $1, finished_at = NULL, last_error = NULL, updated_at = $1 WHERE id = $2 AND status IN ('failed', 'cancelled')",
            )
            .bind(now)
            .bind(id)
            .execute(pg)
            .await
            .map_err(db_err)?
            .rows_affected(),
            DbPool::Sqlite(sq) => sqlx::query(
                "UPDATE sync_jobs SET status = 'pending', attempts = 0, next_run_at = ?1, finished_at = NULL, last_error = NULL, updated_at = ?1 WHERE id = ?2 AND status IN ('failed', 'cancelled')",
            )
            .bind(format_ts_utc(now))
            .bind(id.to_string())
            .execute(&sq.writer)
            .await
            .map_err(db_err)?
            .rows_affected(),
        };
        Ok(affected > 0)
    }

    pub async fn get(&self, id: Uuid) -> Result<Option<SyncJob>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query("SELECT * FROM sync_jobs WHERE id = $1")
                    .bind(id)
                    .fetch_optional(pg)
                    .await
                    .map_err(db_err)?;
                row.as_ref().map(map_pg_job).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query("SELECT * FROM sync_jobs WHERE id = ?1")
                    .bind(id.to_string())
                    .fetch_optional(&sq.reader)
                    .await
                    .map_err(db_err)?;
                row.as_ref().map(map_sqlite_job).transpose()
            }
        }
    }

    pub async fn list(&self, limit: i64) -> Result<Vec<SyncJob>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query("SELECT * FROM sync_jobs ORDER BY created_at DESC LIMIT $1")
                    .bind(limit.clamp(1, 200))
                    .fetch_all(pg)
                    .await
                    .map_err(db_err)?;
                rows.iter().map(map_pg_job).collect()
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query("SELECT * FROM sync_jobs ORDER BY created_at DESC LIMIT ?1")
                    .bind(limit.clamp(1, 200))
                    .fetch_all(&sq.reader)
                    .await
                    .map_err(db_err)?;
                rows.iter().map(map_sqlite_job).collect()
            }
        }
    }

    pub async fn status_counts(&self) -> Result<(u64, u64)> {
        // (pending, running)
        let sql = "SELECT COUNT(CASE WHEN status = 'pending' THEN 1 END), COUNT(CASE WHEN status = 'running' THEN 1 END) FROM sync_jobs";
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(sql).fetch_one(pg).await.map_err(db_err)?;
                let p: i64 = row.get(0);
                let r: i64 = row.get(1);
                Ok((p.max(0) as u64, r.max(0) as u64))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(sql)
                    .fetch_one(&sq.reader)
                    .await
                    .map_err(db_err)?;
                let p: i64 = row.get(0);
                let r: i64 = row.get(1);
                Ok((p.max(0) as u64, r.max(0) as u64))
            }
        }
    }
}

fn map_pg_job(row: &sqlx::postgres::PgRow) -> Result<SyncJob> {
    let jt: String = row.get("job_type");
    let st: String = row.get("status");
    let payload: sqlx::types::Json<SyncJobPayload> = row.get("payload");
    Ok(SyncJob {
        id: row.get("id"),
        job_type: JobType::from_str(&jt).map_err(NeoHubError::Database)?,
        repository_id: row.get("repository_id"),
        target_revision: row.get("target_revision"),
        payload: payload.0,
        status: JobStatus::from_str(&st).map_err(NeoHubError::Database)?,
        priority: row.get("priority"),
        progress_bytes: row.get("progress_bytes"),
        total_bytes: row.get("total_bytes"),
        worker_id: row.get("worker_id"),
        attempts: row.get("attempts"),
        max_attempts: row.get("max_attempts"),
        next_run_at: row.get("next_run_at"),
        started_at: row.get("started_at"),
        heartbeat_at: row.get("heartbeat_at"),
        finished_at: row.get("finished_at"),
        last_error: row.get("last_error"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

fn map_sqlite_job(row: &sqlx::sqlite::SqliteRow) -> Result<SyncJob> {
    let id_s: String = row.get("id");
    let jt: String = row.get("job_type");
    let rid_s: Option<String> = row.get("repository_id");
    let payload_s: String = row.get("payload");
    let st: String = row.get("status");
    let next_s: String = row.get("next_run_at");
    let started_s: Option<String> = row.get("started_at");
    let hb_s: Option<String> = row.get("heartbeat_at");
    let fin_s: Option<String> = row.get("finished_at");
    let created_s: String = row.get("created_at");
    let updated_s: String = row.get("updated_at");
    let payload: SyncJobPayload = serde_json::from_str(&payload_s).unwrap_or_default();
    Ok(SyncJob {
        id: parse_uuid(&id_s)?,
        job_type: JobType::from_str(&jt).map_err(NeoHubError::Database)?,
        repository_id: rid_s.as_deref().map(parse_uuid).transpose()?,
        target_revision: row.get("target_revision"),
        payload,
        status: JobStatus::from_str(&st).map_err(NeoHubError::Database)?,
        priority: row.get("priority"),
        progress_bytes: row.get("progress_bytes"),
        total_bytes: row.get("total_bytes"),
        worker_id: row.get("worker_id"),
        attempts: row.get("attempts"),
        max_attempts: row.get("max_attempts"),
        next_run_at: parse_ts(&next_s)?,
        started_at: parse_opt_ts(started_s),
        heartbeat_at: parse_opt_ts(hb_s),
        finished_at: parse_opt_ts(fin_s),
        last_error: row.get("last_error"),
        created_at: parse_ts(&created_s)?,
        updated_at: parse_ts(&updated_s)?,
    })
}
