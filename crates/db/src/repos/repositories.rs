use super::{db_err, parse_opt_ts, parse_ts, parse_uuid};
use crate::DbPool;
use chrono::Utc;
use neohub_types::{
    format_ts_utc, new_uuid_v7, BlobState, ModelInspectMeta, NeoHubError, RepoKind, Repository,
    Result, Revision, SyncMode, TreeEntry,
};
use sqlx::Row;
use std::str::FromStr;
use uuid::Uuid;

pub struct RepoStore<'a>(pub &'a DbPool);

#[derive(Debug, Clone)]
pub struct NewTreeEntry {
    pub file_path: String,
    pub size_bytes: i64,
    pub blob_sha256: String,
    pub is_lfs: bool,
    pub upstream_etag: Option<String>,
}

impl<'a> RepoStore<'a> {
    #[allow(clippy::too_many_arguments)]
    pub async fn create_or_get(
        &self,
        project_id: Uuid,
        name: &str,
        repo_type: RepoKind,
        sync_mode: SyncMode,
        upstream_id: Option<Uuid>,
        upstream_repo_path: Option<&str>,
        is_private: bool,
    ) -> Result<Repository> {
        if let Some(existing) = self
            .get_by_project_and_name(project_id, repo_type, name)
            .await?
        {
            return Ok(existing);
        }
        let id = new_uuid_v7();
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    r#"
                    INSERT INTO repositories (id, project_id, name, repo_type, sync_mode, upstream_id, upstream_repo_path, is_private, created_at, updated_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)
                    ON CONFLICT (project_id, repo_type, name) DO NOTHING
                    "#,
                )
                .bind(id)
                .bind(project_id)
                .bind(name)
                .bind(repo_type.as_db_str())
                .bind(sync_mode.as_str())
                .bind(upstream_id)
                .bind(upstream_repo_path)
                .bind(is_private)
                .bind(now)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    r#"
                    INSERT OR IGNORE INTO repositories (id, project_id, name, repo_type, sync_mode, upstream_id, upstream_repo_path, is_private, created_at, updated_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
                    "#,
                )
                .bind(id.to_string())
                .bind(project_id.to_string())
                .bind(name)
                .bind(repo_type.as_db_str())
                .bind(sync_mode.as_str())
                .bind(upstream_id.map(|u| u.to_string()))
                .bind(upstream_repo_path)
                .bind(i64::from(is_private))
                .bind(&now_s)
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        self.get_by_project_and_name(project_id, repo_type, name)
            .await?
            .ok_or_else(|| NeoHubError::Database(format!("failed to create repo '{name}'")))
    }

    pub async fn get_by_project_and_name(
        &self,
        project_id: Uuid,
        repo_type: RepoKind,
        name: &str,
    ) -> Result<Option<Repository>> {
        let base = "SELECT r.id, r.project_id, p.name AS project_name, r.name, r.repo_type, r.sync_mode, r.upstream_id, r.upstream_repo_path, r.default_branch, r.description, r.model_meta, r.total_size_bytes, r.download_count, r.is_pinned, r.is_private, r.created_at, r.updated_at FROM repositories r JOIN projects p ON p.id = r.project_id";
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(&format!(
                    "{base} WHERE r.project_id = $1 AND r.repo_type = $2 AND LOWER(r.name) = LOWER($3)"
                ))
                .bind(project_id)
                .bind(repo_type.as_db_str())
                .bind(name)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_pg_repo).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(&format!(
                    "{base} WHERE r.project_id = ?1 AND r.repo_type = ?2 AND LOWER(r.name) = LOWER(?3)"
                ))
                .bind(project_id.to_string())
                .bind(repo_type.as_db_str())
                .bind(name)
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_repo).transpose()
            }
        }
    }

    pub async fn get_by_ns_name(
        &self,
        namespace: &str,
        repo_type: RepoKind,
        name: &str,
    ) -> Result<Option<Repository>> {
        let base = "SELECT r.id, r.project_id, p.name AS project_name, r.name, r.repo_type, r.sync_mode, r.upstream_id, r.upstream_repo_path, r.default_branch, r.description, r.model_meta, r.total_size_bytes, r.download_count, r.is_pinned, r.is_private, r.created_at, r.updated_at FROM repositories r JOIN projects p ON p.id = r.project_id";
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(&format!(
                    "{base} WHERE LOWER(p.name) = LOWER($1) AND r.repo_type = $2 AND LOWER(r.name) = LOWER($3)"
                ))
                .bind(namespace)
                .bind(repo_type.as_db_str())
                .bind(name)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_pg_repo).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(&format!(
                    "{base} WHERE LOWER(p.name) = LOWER(?1) AND r.repo_type = ?2 AND LOWER(r.name) = LOWER(?3)"
                ))
                .bind(namespace)
                .bind(repo_type.as_db_str())
                .bind(name)
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_repo).transpose()
            }
        }
    }

    pub async fn get_by_id(&self, id: Uuid) -> Result<Option<Repository>> {
        let base = "SELECT r.id, r.project_id, p.name AS project_name, r.name, r.repo_type, r.sync_mode, r.upstream_id, r.upstream_repo_path, r.default_branch, r.description, r.model_meta, r.total_size_bytes, r.download_count, r.is_pinned, r.is_private, r.created_at, r.updated_at FROM repositories r JOIN projects p ON p.id = r.project_id";
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(&format!("{base} WHERE r.id = $1"))
                    .bind(id)
                    .fetch_optional(pg)
                    .await
                    .map_err(db_err)?;
                row.as_ref().map(map_pg_repo).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(&format!("{base} WHERE r.id = ?1"))
                    .bind(id.to_string())
                    .fetch_optional(&sq.reader)
                    .await
                    .map_err(db_err)?;
                row.as_ref().map(map_sqlite_repo).transpose()
            }
        }
    }

    pub async fn list(
        &self,
        repo_type: Option<RepoKind>,
        search: Option<&str>,
        limit: i64,
    ) -> Result<Vec<Repository>> {
        let base = "SELECT r.id, r.project_id, p.name AS project_name, r.name, r.repo_type, r.sync_mode, r.upstream_id, r.upstream_repo_path, r.default_branch, r.description, r.model_meta, r.total_size_bytes, r.download_count, r.is_pinned, r.is_private, r.created_at, r.updated_at FROM repositories r JOIN projects p ON p.id = r.project_id";
        let q = search.unwrap_or("").trim().to_ascii_lowercase();
        let all = match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(&format!("{base} ORDER BY r.updated_at DESC LIMIT $1"))
                    .bind(limit.clamp(1, 500))
                    .fetch_all(pg)
                    .await
                    .map_err(db_err)?;
                rows.iter().map(map_pg_repo).collect::<Result<Vec<_>>>()?
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(&format!("{base} ORDER BY r.updated_at DESC LIMIT ?1"))
                    .bind(limit.clamp(1, 500))
                    .fetch_all(&sq.reader)
                    .await
                    .map_err(db_err)?;
                rows.iter()
                    .map(map_sqlite_repo)
                    .collect::<Result<Vec<_>>>()?
            }
        };
        Ok(all
            .into_iter()
            .filter(|r| repo_type.is_none_or(|t| r.repo_type == t))
            .filter(|r| {
                q.is_empty()
                    || r.name.to_ascii_lowercase().contains(&q)
                    || r.project_name.to_ascii_lowercase().contains(&q)
            })
            .collect())
    }

    pub async fn count_summary(&self) -> Result<(u64, u64)> {
        // (total_repos, pinned_repos)
        let sql = "SELECT COUNT(*), COALESCE(SUM(CASE WHEN is_pinned THEN 1 ELSE 0 END), 0) FROM repositories";
        let sql_sq = "SELECT COUNT(*), COALESCE(SUM(CASE WHEN is_pinned = 1 THEN 1 ELSE 0 END), 0) FROM repositories";
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(sql).fetch_one(pg).await.map_err(db_err)?;
                let total: i64 = row.get(0);
                let pinned: i64 = row.get(1);
                Ok((total.max(0) as u64, pinned.max(0) as u64))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(sql_sq)
                    .fetch_one(&sq.reader)
                    .await
                    .map_err(db_err)?;
                let total: i64 = row.get(0);
                let pinned: i64 = row.get(1);
                Ok((total.max(0) as u64, pinned.max(0) as u64))
            }
        }
    }

    pub async fn update_model_meta(&self, repo_id: Uuid, meta: &ModelInspectMeta) -> Result<()> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    "UPDATE repositories SET model_meta = $1, updated_at = $2 WHERE id = $3",
                )
                .bind(sqlx::types::Json(meta.clone()))
                .bind(now)
                .bind(repo_id)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                let s = serde_json::to_string(meta)
                    .map_err(|e| NeoHubError::Internal(e.to_string()))?;
                sqlx::query(
                    "UPDATE repositories SET model_meta = ?1, updated_at = ?2 WHERE id = ?3",
                )
                .bind(s)
                .bind(format_ts_utc(now))
                .bind(repo_id.to_string())
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn update_total_size(&self, repo_id: Uuid, total_size_bytes: i64) -> Result<()> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    "UPDATE repositories SET total_size_bytes = $1, updated_at = $2 WHERE id = $3",
                )
                .bind(total_size_bytes.max(0))
                .bind(now)
                .bind(repo_id)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    "UPDATE repositories SET total_size_bytes = ?1, updated_at = ?2 WHERE id = ?3",
                )
                .bind(total_size_bytes.max(0))
                .bind(format_ts_utc(now))
                .bind(repo_id.to_string())
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn inc_download_count(&self, repo_id: Uuid, delta: i64) -> Result<()> {
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    "UPDATE repositories SET download_count = download_count + $1 WHERE id = $2",
                )
                .bind(delta)
                .bind(repo_id)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    "UPDATE repositories SET download_count = download_count + ?1 WHERE id = ?2",
                )
                .bind(delta)
                .bind(repo_id.to_string())
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    /// Atomically toggle repository pin state and adjust `pin_count` on all referenced blobs.
    pub async fn set_pinned(&self, repo_id: Uuid, pinned: bool) -> Result<()> {
        let Some(repo) = self.get_by_id(repo_id).await? else {
            return Err(NeoHubError::NotFound(format!(
                "repository {repo_id} not found"
            )));
        };
        if repo.is_pinned == pinned {
            return Ok(());
        }
        let delta: i64 = if pinned { 1 } else { -1 };
        let now = Utc::now();
        let now_s = format_ts_utc(now);

        match self.0 {
            DbPool::Postgres(pg) => {
                let mut tx = pg.begin().await.map_err(db_err)?;
                sqlx::query(
                    "UPDATE repositories SET is_pinned = $1, updated_at = $2 WHERE id = $3",
                )
                .bind(pinned)
                .bind(now)
                .bind(repo_id)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
                let shas: Vec<String> = sqlx::query_scalar(
                    "SELECT DISTINCT te.blob_sha256 FROM tree_entries te JOIN revisions rev ON rev.id = te.revision_id WHERE rev.repository_id = $1",
                )
                .bind(repo_id)
                .fetch_all(&mut *tx)
                .await
                .map_err(db_err)?;
                for sha in shas {
                    sqlx::query("UPDATE blobs SET pin_count = GREATEST(0, pin_count + $1), updated_at = $2 WHERE sha256 = $3")
                        .bind(delta)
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
                sqlx::query(
                    "UPDATE repositories SET is_pinned = ?1, updated_at = ?2 WHERE id = ?3",
                )
                .bind(i64::from(pinned))
                .bind(&now_s)
                .bind(repo_id.to_string())
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
                let shas: Vec<String> = sqlx::query_scalar(
                    "SELECT DISTINCT te.blob_sha256 FROM tree_entries te JOIN revisions rev ON rev.id = te.revision_id WHERE rev.repository_id = ?1",
                )
                .bind(repo_id.to_string())
                .fetch_all(&mut *tx)
                .await
                .map_err(db_err)?;
                for sha in shas {
                    sqlx::query("UPDATE blobs SET pin_count = MAX(0, pin_count + ?1), updated_at = ?2 WHERE sha256 = ?3")
                        .bind(delta)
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

    pub async fn delete_repo(&self, repo_id: Uuid) -> Result<bool> {
        let Some(repo) = self.get_by_id(repo_id).await? else {
            return Ok(false);
        };
        let pin_delta: i64 = if repo.is_pinned { -1 } else { 0 };
        let now = Utc::now();
        let now_s = format_ts_utc(now);

        match self.0 {
            DbPool::Postgres(pg) => {
                let mut tx = pg.begin().await.map_err(db_err)?;
                let shas: Vec<String> = sqlx::query_scalar(
                    "SELECT te.blob_sha256 FROM tree_entries te JOIN revisions rev ON rev.id = te.revision_id WHERE rev.repository_id = $1",
                )
                .bind(repo_id)
                .fetch_all(&mut *tx)
                .await
                .map_err(db_err)?;
                for sha in &shas {
                    sqlx::query("UPDATE blobs SET ref_count = GREATEST(0, ref_count - 1), updated_at = $1 WHERE sha256 = $2")
                        .bind(now)
                        .bind(sha)
                        .execute(&mut *tx)
                        .await
                        .map_err(db_err)?;
                }
                if pin_delta < 0 {
                    let mut uniq = shas;
                    uniq.sort();
                    uniq.dedup();
                    for sha in uniq {
                        sqlx::query("UPDATE blobs SET pin_count = GREATEST(0, pin_count - 1) WHERE sha256 = $1")
                            .bind(sha)
                            .execute(&mut *tx)
                            .await
                            .map_err(db_err)?;
                    }
                }
                let affected = sqlx::query("DELETE FROM repositories WHERE id = $1")
                    .bind(repo_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?
                    .rows_affected();
                tx.commit().await.map_err(db_err)?;
                Ok(affected > 0)
            }
            DbPool::Sqlite(sq) => {
                let mut tx = sq.writer.begin().await.map_err(db_err)?;
                let shas: Vec<String> = sqlx::query_scalar(
                    "SELECT te.blob_sha256 FROM tree_entries te JOIN revisions rev ON rev.id = te.revision_id WHERE rev.repository_id = ?1",
                )
                .bind(repo_id.to_string())
                .fetch_all(&mut *tx)
                .await
                .map_err(db_err)?;
                for sha in &shas {
                    sqlx::query("UPDATE blobs SET ref_count = MAX(0, ref_count - 1), updated_at = ?1 WHERE sha256 = ?2")
                        .bind(&now_s)
                        .bind(sha)
                        .execute(&mut *tx)
                        .await
                        .map_err(db_err)?;
                }
                if pin_delta < 0 {
                    let mut uniq = shas;
                    uniq.sort();
                    uniq.dedup();
                    for sha in uniq {
                        sqlx::query(
                            "UPDATE blobs SET pin_count = MAX(0, pin_count - 1) WHERE sha256 = ?1",
                        )
                        .bind(sha)
                        .execute(&mut *tx)
                        .await
                        .map_err(db_err)?;
                    }
                }
                let affected = sqlx::query("DELETE FROM repositories WHERE id = ?1")
                    .bind(repo_id.to_string())
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?
                    .rows_affected();
                tx.commit().await.map_err(db_err)?;
                Ok(affected > 0)
            }
        }
    }

    // ── Revisions ──

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_revision(
        &self,
        repository_id: Uuid,
        ref_name: &str,
        commit_oid: &str,
        parent_commit_oid: Option<&str>,
        commit_message: Option<&str>,
        author_name: Option<&str>,
        is_complete: bool,
    ) -> Result<Revision> {
        let id = new_uuid_v7();
        let now = Utc::now();
        let now_s = format_ts_utc(now);

        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO revisions (id, repository_id, ref_name, commit_oid, parent_commit_oid, commit_message, author_name, is_complete, upstream_synced_at, created_at, updated_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9, $9)
                    ON CONFLICT (repository_id, ref_name) DO UPDATE SET
                        commit_oid = EXCLUDED.commit_oid,
                        parent_commit_oid = COALESCE(EXCLUDED.parent_commit_oid, revisions.parent_commit_oid),
                        commit_message = COALESCE(EXCLUDED.commit_message, revisions.commit_message),
                        author_name = COALESCE(EXCLUDED.author_name, revisions.author_name),
                        is_complete = EXCLUDED.is_complete,
                        upstream_synced_at = EXCLUDED.upstream_synced_at,
                        updated_at = EXCLUDED.updated_at
                    RETURNING id, repository_id, ref_name, commit_oid, parent_commit_oid, commit_message, author_name, is_complete, upstream_synced_at, created_at, updated_at
                    "#,
                )
                .bind(id)
                .bind(repository_id)
                .bind(ref_name)
                .bind(commit_oid)
                .bind(parent_commit_oid)
                .bind(commit_message)
                .bind(author_name)
                .bind(is_complete)
                .bind(now)
                .fetch_one(pg)
                .await
                .map_err(db_err)?;
                Ok(map_pg_rev(&row))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO revisions (id, repository_id, ref_name, commit_oid, parent_commit_oid, commit_message, author_name, is_complete, upstream_synced_at, created_at, updated_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?9)
                    ON CONFLICT (repository_id, ref_name) DO UPDATE SET
                        commit_oid = excluded.commit_oid,
                        parent_commit_oid = COALESCE(excluded.parent_commit_oid, revisions.parent_commit_oid),
                        commit_message = COALESCE(excluded.commit_message, revisions.commit_message),
                        author_name = COALESCE(excluded.author_name, revisions.author_name),
                        is_complete = excluded.is_complete,
                        upstream_synced_at = excluded.upstream_synced_at,
                        updated_at = excluded.updated_at
                    RETURNING id, repository_id, ref_name, commit_oid, parent_commit_oid, commit_message, author_name, is_complete, upstream_synced_at, created_at, updated_at
                    "#,
                )
                .bind(id.to_string())
                .bind(repository_id.to_string())
                .bind(ref_name)
                .bind(commit_oid)
                .bind(parent_commit_oid)
                .bind(commit_message)
                .bind(author_name)
                .bind(i64::from(is_complete))
                .bind(&now_s)
                .fetch_one(&sq.writer)
                .await
                .map_err(db_err)?;
                map_sqlite_rev(&row)
            }
        }
    }

    pub async fn get_revision(
        &self,
        repository_id: Uuid,
        ref_or_oid: &str,
    ) -> Result<Option<Revision>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    "SELECT id, repository_id, ref_name, commit_oid, parent_commit_oid, commit_message, author_name, is_complete, upstream_synced_at, created_at, updated_at FROM revisions WHERE repository_id = $1 AND (ref_name = $2 OR commit_oid = $2) ORDER BY updated_at DESC LIMIT 1",
                )
                .bind(repository_id)
                .bind(ref_or_oid)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                Ok(row.as_ref().map(map_pg_rev))
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    "SELECT id, repository_id, ref_name, commit_oid, parent_commit_oid, commit_message, author_name, is_complete, upstream_synced_at, created_at, updated_at FROM revisions WHERE repository_id = ?1 AND (ref_name = ?2 OR commit_oid = ?2) ORDER BY updated_at DESC LIMIT 1",
                )
                .bind(repository_id.to_string())
                .bind(ref_or_oid)
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_rev).transpose()
            }
        }
    }

    pub async fn list_revisions(&self, repository_id: Uuid) -> Result<Vec<Revision>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    "SELECT id, repository_id, ref_name, commit_oid, parent_commit_oid, commit_message, author_name, is_complete, upstream_synced_at, created_at, updated_at FROM revisions WHERE repository_id = $1 ORDER BY updated_at DESC",
                )
                .bind(repository_id)
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                Ok(rows.iter().map(map_pg_rev).collect())
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    "SELECT id, repository_id, ref_name, commit_oid, parent_commit_oid, commit_message, author_name, is_complete, upstream_synced_at, created_at, updated_at FROM revisions WHERE repository_id = ?1 ORDER BY updated_at DESC",
                )
                .bind(repository_id.to_string())
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_sqlite_rev).collect()
            }
        }
    }

    pub async fn set_revision_complete(&self, revision_id: Uuid, is_complete: bool) -> Result<()> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query("UPDATE revisions SET is_complete = $1, updated_at = $2 WHERE id = $3")
                    .bind(is_complete)
                    .bind(now)
                    .bind(revision_id)
                    .execute(pg)
                    .await
                    .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query("UPDATE revisions SET is_complete = ?1, updated_at = ?2 WHERE id = ?3")
                    .bind(i64::from(is_complete))
                    .bind(format_ts_utc(now))
                    .bind(revision_id.to_string())
                    .execute(&sq.writer)
                    .await
                    .map_err(db_err)?;
            }
        }
        Ok(())
    }

    // ── Tree Entries ──

    pub async fn replace_tree_entries(
        &self,
        revision_id: Uuid,
        repository_id: Uuid,
        entries: &[NewTreeEntry],
        is_pinned: bool,
    ) -> Result<()> {
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        let total_size: i64 = entries.iter().map(|e| e.size_bytes.max(0)).sum();

        match self.0 {
            DbPool::Postgres(pg) => {
                let mut tx = pg.begin().await.map_err(db_err)?;
                let old_shas: Vec<String> = sqlx::query_scalar(
                    "SELECT blob_sha256 FROM tree_entries WHERE revision_id = $1",
                )
                .bind(revision_id)
                .fetch_all(&mut *tx)
                .await
                .map_err(db_err)?;
                for sha in &old_shas {
                    sqlx::query(
                        "UPDATE blobs SET ref_count = GREATEST(0, ref_count - 1) WHERE sha256 = $1",
                    )
                    .bind(sha)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                }
                sqlx::query("DELETE FROM tree_entries WHERE revision_id = $1")
                    .bind(revision_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                for e in entries {
                    sqlx::query(
                        r#"
                        INSERT INTO blobs (sha256, size_bytes, storage_state, total_chunks, completed_chunks, last_accessed_at, created_at, updated_at)
                        VALUES ($1, $2, 'evicted', 1, 0, $3, $3, $3)
                        ON CONFLICT (sha256) DO NOTHING
                        "#,
                    )
                    .bind(&e.blob_sha256)
                    .bind(e.size_bytes.max(0))
                    .bind(now)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                    sqlx::query(
                        r#"
                        INSERT INTO tree_entries (id, revision_id, file_path, size_bytes, blob_sha256, is_lfs, upstream_etag, created_at)
                        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                        "#,
                    )
                    .bind(new_uuid_v7())
                    .bind(revision_id)
                    .bind(&e.file_path)
                    .bind(e.size_bytes.max(0))
                    .bind(&e.blob_sha256)
                    .bind(e.is_lfs)
                    .bind(e.upstream_etag.as_deref())
                    .bind(now)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                    let pin_inc = if is_pinned && !old_shas.contains(&e.blob_sha256) {
                        1i64
                    } else {
                        0i64
                    };
                    sqlx::query(
                        "UPDATE blobs SET ref_count = ref_count + 1, pin_count = pin_count + $1, updated_at = $2 WHERE sha256 = $3",
                    )
                    .bind(pin_inc)
                    .bind(now)
                    .bind(&e.blob_sha256)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                }
                sqlx::query(
                    "UPDATE repositories SET total_size_bytes = $1, updated_at = $2 WHERE id = $3",
                )
                .bind(total_size)
                .bind(now)
                .bind(repository_id)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
                tx.commit().await.map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                let mut tx = sq.writer.begin().await.map_err(db_err)?;
                let old_shas: Vec<String> = sqlx::query_scalar(
                    "SELECT blob_sha256 FROM tree_entries WHERE revision_id = ?1",
                )
                .bind(revision_id.to_string())
                .fetch_all(&mut *tx)
                .await
                .map_err(db_err)?;
                for sha in &old_shas {
                    sqlx::query(
                        "UPDATE blobs SET ref_count = MAX(0, ref_count - 1) WHERE sha256 = ?1",
                    )
                    .bind(sha)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                }
                sqlx::query("DELETE FROM tree_entries WHERE revision_id = ?1")
                    .bind(revision_id.to_string())
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                for e in entries {
                    sqlx::query(
                        r#"
                        INSERT OR IGNORE INTO blobs (sha256, size_bytes, storage_state, total_chunks, completed_chunks, last_accessed_at, created_at, updated_at)
                        VALUES (?1, ?2, 'evicted', 1, 0, ?3, ?3, ?3)
                        "#,
                    )
                    .bind(&e.blob_sha256)
                    .bind(e.size_bytes.max(0))
                    .bind(&now_s)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                    sqlx::query(
                        r#"
                        INSERT INTO tree_entries (id, revision_id, file_path, size_bytes, blob_sha256, is_lfs, upstream_etag, created_at)
                        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                        "#,
                    )
                    .bind(new_uuid_v7().to_string())
                    .bind(revision_id.to_string())
                    .bind(&e.file_path)
                    .bind(e.size_bytes.max(0))
                    .bind(&e.blob_sha256)
                    .bind(i64::from(e.is_lfs))
                    .bind(e.upstream_etag.as_deref())
                    .bind(&now_s)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                    let pin_inc = if is_pinned && !old_shas.contains(&e.blob_sha256) {
                        1i64
                    } else {
                        0i64
                    };
                    sqlx::query(
                        "UPDATE blobs SET ref_count = ref_count + 1, pin_count = pin_count + ?1, updated_at = ?2 WHERE sha256 = ?3",
                    )
                    .bind(pin_inc)
                    .bind(&now_s)
                    .bind(&e.blob_sha256)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                }
                sqlx::query(
                    "UPDATE repositories SET total_size_bytes = ?1, updated_at = ?2 WHERE id = ?3",
                )
                .bind(total_size)
                .bind(&now_s)
                .bind(repository_id.to_string())
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
                tx.commit().await.map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn upsert_tree_entry(&self, revision_id: Uuid, entry: &NewTreeEntry) -> Result<()> {
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    r#"
                    INSERT INTO tree_entries (id, revision_id, file_path, size_bytes, blob_sha256, is_lfs, upstream_etag, created_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                    ON CONFLICT (revision_id, file_path) DO UPDATE SET
                        size_bytes = EXCLUDED.size_bytes,
                        blob_sha256 = EXCLUDED.blob_sha256,
                        is_lfs = EXCLUDED.is_lfs,
                        upstream_etag = COALESCE(EXCLUDED.upstream_etag, tree_entries.upstream_etag)
                    "#,
                )
                .bind(new_uuid_v7())
                .bind(revision_id)
                .bind(&entry.file_path)
                .bind(entry.size_bytes.max(0))
                .bind(&entry.blob_sha256)
                .bind(entry.is_lfs)
                .bind(entry.upstream_etag.as_deref())
                .bind(now)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    r#"
                    INSERT INTO tree_entries (id, revision_id, file_path, size_bytes, blob_sha256, is_lfs, upstream_etag, created_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                    ON CONFLICT (revision_id, file_path) DO UPDATE SET
                        size_bytes = excluded.size_bytes,
                        blob_sha256 = excluded.blob_sha256,
                        is_lfs = excluded.is_lfs,
                        upstream_etag = COALESCE(excluded.upstream_etag, tree_entries.upstream_etag)
                    "#,
                )
                .bind(new_uuid_v7().to_string())
                .bind(revision_id.to_string())
                .bind(&entry.file_path)
                .bind(entry.size_bytes.max(0))
                .bind(&entry.blob_sha256)
                .bind(i64::from(entry.is_lfs))
                .bind(entry.upstream_etag.as_deref())
                .bind(&now_s)
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn get_tree_entry(
        &self,
        revision_id: Uuid,
        file_path: &str,
    ) -> Result<Option<TreeEntry>> {
        let base = "SELECT te.id, te.revision_id, te.file_path, te.size_bytes, te.blob_sha256, te.is_lfs, te.upstream_etag, te.created_at, b.storage_state FROM tree_entries te LEFT JOIN blobs b ON b.sha256 = te.blob_sha256";
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(&format!(
                    "{base} WHERE te.revision_id = $1 AND te.file_path = $2"
                ))
                .bind(revision_id)
                .bind(file_path)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_pg_tree_entry).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(&format!(
                    "{base} WHERE te.revision_id = ?1 AND te.file_path = ?2"
                ))
                .bind(revision_id.to_string())
                .bind(file_path)
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_tree_entry).transpose()
            }
        }
    }

    pub async fn list_tree_entries(&self, revision_id: Uuid) -> Result<Vec<TreeEntry>> {
        let base = "SELECT te.id, te.revision_id, te.file_path, te.size_bytes, te.blob_sha256, te.is_lfs, te.upstream_etag, te.created_at, b.storage_state FROM tree_entries te LEFT JOIN blobs b ON b.sha256 = te.blob_sha256";
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(&format!(
                    "{base} WHERE te.revision_id = $1 ORDER BY te.file_path ASC"
                ))
                .bind(revision_id)
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_pg_tree_entry).collect()
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(&format!(
                    "{base} WHERE te.revision_id = ?1 ORDER BY te.file_path ASC"
                ))
                .bind(revision_id.to_string())
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_sqlite_tree_entry).collect()
            }
        }
    }
}

fn map_pg_repo(row: &sqlx::postgres::PgRow) -> Result<Repository> {
    let type_s: String = row.get("repo_type");
    let sync_s: String = row.get("sync_mode");
    let meta: sqlx::types::Json<ModelInspectMeta> = row.get("model_meta");
    Ok(Repository {
        id: row.get("id"),
        project_id: row.get("project_id"),
        project_name: row.get("project_name"),
        name: row.get("name"),
        repo_type: RepoKind::from_str(&type_s).map_err(NeoHubError::Database)?,
        sync_mode: SyncMode::from_str(&sync_s).map_err(NeoHubError::Database)?,
        upstream_id: row.get("upstream_id"),
        upstream_repo_path: row.get("upstream_repo_path"),
        default_branch: row.get("default_branch"),
        description: row.get("description"),
        model_meta: meta.0,
        total_size_bytes: row.get("total_size_bytes"),
        download_count: row.get("download_count"),
        is_pinned: row.get("is_pinned"),
        is_private: row.get("is_private"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

fn map_sqlite_repo(row: &sqlx::sqlite::SqliteRow) -> Result<Repository> {
    let id_s: String = row.get("id");
    let pid_s: String = row.get("project_id");
    let type_s: String = row.get("repo_type");
    let sync_s: String = row.get("sync_mode");
    let up_s: Option<String> = row.get("upstream_id");
    let meta_s: String = row.get("model_meta");
    let is_pinned: i64 = row.get("is_pinned");
    let is_private: i64 = row.get("is_private");
    let created_s: String = row.get("created_at");
    let updated_s: String = row.get("updated_at");
    let model_meta: ModelInspectMeta = serde_json::from_str(&meta_s).unwrap_or_default();
    Ok(Repository {
        id: parse_uuid(&id_s)?,
        project_id: parse_uuid(&pid_s)?,
        project_name: row.get("project_name"),
        name: row.get("name"),
        repo_type: RepoKind::from_str(&type_s).map_err(NeoHubError::Database)?,
        sync_mode: SyncMode::from_str(&sync_s).map_err(NeoHubError::Database)?,
        upstream_id: up_s.as_deref().map(parse_uuid).transpose()?,
        upstream_repo_path: row.get("upstream_repo_path"),
        default_branch: row.get("default_branch"),
        description: row.get("description"),
        model_meta,
        total_size_bytes: row.get("total_size_bytes"),
        download_count: row.get("download_count"),
        is_pinned: is_pinned != 0,
        is_private: is_private != 0,
        created_at: parse_ts(&created_s)?,
        updated_at: parse_ts(&updated_s)?,
    })
}

fn map_pg_rev(row: &sqlx::postgres::PgRow) -> Revision {
    Revision {
        id: row.get("id"),
        repository_id: row.get("repository_id"),
        ref_name: row.get("ref_name"),
        commit_oid: row.get("commit_oid"),
        parent_commit_oid: row.get("parent_commit_oid"),
        commit_message: row.get("commit_message"),
        author_name: row.get("author_name"),
        is_complete: row.get("is_complete"),
        upstream_synced_at: row.get("upstream_synced_at"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    }
}

fn map_sqlite_rev(row: &sqlx::sqlite::SqliteRow) -> Result<Revision> {
    let id_s: String = row.get("id");
    let rid_s: String = row.get("repository_id");
    let is_complete: i64 = row.get("is_complete");
    let synced_s: Option<String> = row.get("upstream_synced_at");
    let created_s: String = row.get("created_at");
    let updated_s: String = row.get("updated_at");
    Ok(Revision {
        id: parse_uuid(&id_s)?,
        repository_id: parse_uuid(&rid_s)?,
        ref_name: row.get("ref_name"),
        commit_oid: row.get("commit_oid"),
        parent_commit_oid: row.get("parent_commit_oid"),
        commit_message: row.get("commit_message"),
        author_name: row.get("author_name"),
        is_complete: is_complete != 0,
        upstream_synced_at: parse_opt_ts(synced_s),
        created_at: parse_ts(&created_s)?,
        updated_at: parse_ts(&updated_s)?,
    })
}

fn map_pg_tree_entry(row: &sqlx::postgres::PgRow) -> Result<TreeEntry> {
    let state_s: Option<String> = row.get("storage_state");
    Ok(TreeEntry {
        id: row.get("id"),
        revision_id: row.get("revision_id"),
        file_path: row.get("file_path"),
        size_bytes: row.get("size_bytes"),
        blob_sha256: row.get("blob_sha256"),
        is_lfs: row.get("is_lfs"),
        upstream_etag: row.get("upstream_etag"),
        storage_state: state_s
            .as_deref()
            .map(|s| BlobState::from_str(s).map_err(NeoHubError::Database))
            .transpose()?,
        created_at: row.get("created_at"),
    })
}

fn map_sqlite_tree_entry(row: &sqlx::sqlite::SqliteRow) -> Result<TreeEntry> {
    let id_s: String = row.get("id");
    let rev_s: String = row.get("revision_id");
    let is_lfs: i64 = row.get("is_lfs");
    let state_s: Option<String> = row.get("storage_state");
    let created_s: String = row.get("created_at");
    Ok(TreeEntry {
        id: parse_uuid(&id_s)?,
        revision_id: parse_uuid(&rev_s)?,
        file_path: row.get("file_path"),
        size_bytes: row.get("size_bytes"),
        blob_sha256: row.get("blob_sha256"),
        is_lfs: is_lfs != 0,
        upstream_etag: row.get("upstream_etag"),
        storage_state: state_s
            .as_deref()
            .map(|s| BlobState::from_str(s).map_err(NeoHubError::Database))
            .transpose()?,
        created_at: parse_ts(&created_s)?,
    })
}
