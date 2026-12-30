use super::{db_err, parse_ts, parse_uuid};
use crate::DbPool;
use chrono::Utc;
use neohub_types::{
    format_ts_utc, new_uuid_v7, NeoHubError, Result, Upstream, UpstreamHealth, UpstreamKind,
};
use sqlx::Row;
use std::str::FromStr;
use uuid::Uuid;

pub struct UpstreamStore<'a>(pub &'a DbPool);

impl<'a> UpstreamStore<'a> {
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert(
        &self,
        name: &str,
        kind: UpstreamKind,
        endpoint_url: &str,
        auth_token_enc: Option<&str>,
        priority: i32,
        is_enabled: bool,
        concurrency_limit: i32,
    ) -> Result<Upstream> {
        let id = new_uuid_v7();
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        let endpoint = endpoint_url.trim_end_matches('/');

        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO upstreams (id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, concurrency_limit, created_at, updated_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)
                    ON CONFLICT (name) DO UPDATE SET
                        kind = EXCLUDED.kind,
                        endpoint_url = EXCLUDED.endpoint_url,
                        auth_token_enc = COALESCE(EXCLUDED.auth_token_enc, upstreams.auth_token_enc),
                        priority = EXCLUDED.priority,
                        is_enabled = EXCLUDED.is_enabled,
                        concurrency_limit = EXCLUDED.concurrency_limit,
                        updated_at = EXCLUDED.updated_at
                    RETURNING id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, created_at, updated_at
                    "#,
                )
                .bind(id)
                .bind(name)
                .bind(kind.as_str())
                .bind(endpoint)
                .bind(auth_token_enc)
                .bind(priority)
                .bind(is_enabled)
                .bind(concurrency_limit)
                .bind(now)
                .fetch_one(pg)
                .await
                .map_err(db_err)?;
                map_pg_upstream(&row)
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO upstreams (id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, concurrency_limit, created_at, updated_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
                    ON CONFLICT (name) DO UPDATE SET
                        kind = excluded.kind,
                        endpoint_url = excluded.endpoint_url,
                        auth_token_enc = COALESCE(excluded.auth_token_enc, upstreams.auth_token_enc),
                        priority = excluded.priority,
                        is_enabled = excluded.is_enabled,
                        concurrency_limit = excluded.concurrency_limit,
                        updated_at = excluded.updated_at
                    RETURNING id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, created_at, updated_at
                    "#,
                )
                .bind(id.to_string())
                .bind(name)
                .bind(kind.as_str())
                .bind(endpoint)
                .bind(auth_token_enc)
                .bind(priority)
                .bind(i64::from(is_enabled))
                .bind(concurrency_limit)
                .bind(&now_s)
                .fetch_one(&sq.writer)
                .await
                .map_err(db_err)?;
                map_sqlite_upstream(&row)
            }
        }
    }

    pub async fn list_all(&self) -> Result<Vec<Upstream>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    "SELECT id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, created_at, updated_at FROM upstreams ORDER BY priority DESC, name ASC",
                )
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_pg_upstream).collect()
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    "SELECT id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, created_at, updated_at FROM upstreams ORDER BY priority DESC, name ASC",
                )
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_sqlite_upstream).collect()
            }
        }
    }

    pub async fn list_enabled(&self) -> Result<Vec<Upstream>> {
        let all = self.list_all().await?;
        Ok(all.into_iter().filter(|u| u.is_enabled).collect())
    }

    pub async fn get_by_name(&self, name: &str) -> Result<Option<Upstream>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    "SELECT id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, created_at, updated_at FROM upstreams WHERE name = $1",
                )
                .bind(name)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_pg_upstream).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    "SELECT id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, created_at, updated_at FROM upstreams WHERE name = ?1",
                )
                .bind(name)
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_upstream).transpose()
            }
        }
    }

    pub async fn get_by_id(&self, id: Uuid) -> Result<Option<Upstream>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    "SELECT id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, created_at, updated_at FROM upstreams WHERE id = $1",
                )
                .bind(id)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_pg_upstream).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    "SELECT id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, created_at, updated_at FROM upstreams WHERE id = ?1",
                )
                .bind(id.to_string())
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_upstream).transpose()
            }
        }
    }

    pub async fn set_health(&self, id: Uuid, health: UpstreamHealth) -> Result<()> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    "UPDATE upstreams SET health_status = $1, updated_at = $2 WHERE id = $3",
                )
                .bind(health.as_str())
                .bind(now)
                .bind(id)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    "UPDATE upstreams SET health_status = ?1, updated_at = ?2 WHERE id = ?3",
                )
                .bind(health.as_str())
                .bind(format_ts_utc(now))
                .bind(id.to_string())
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn delete(&self, id: Uuid) -> Result<bool> {
        let affected = match self.0 {
            DbPool::Postgres(pg) => sqlx::query("DELETE FROM upstreams WHERE id = $1")
                .bind(id)
                .execute(pg)
                .await
                .map_err(db_err)?
                .rows_affected(),
            DbPool::Sqlite(sq) => sqlx::query("DELETE FROM upstreams WHERE id = ?1")
                .bind(id.to_string())
                .execute(&sq.writer)
                .await
                .map_err(db_err)?
                .rows_affected(),
        };
        Ok(affected > 0)
    }
}

fn map_pg_upstream(row: &sqlx::postgres::PgRow) -> Result<Upstream> {
    let kind_s: String = row.get("kind");
    let health_s: String = row.get("health_status");
    Ok(Upstream {
        id: row.get("id"),
        name: row.get("name"),
        kind: UpstreamKind::from_str(&kind_s).map_err(NeoHubError::Database)?,
        endpoint_url: row.get("endpoint_url"),
        auth_token_enc: row.get("auth_token_enc"),
        priority: row.get("priority"),
        is_enabled: row.get("is_enabled"),
        health_status: UpstreamHealth::from_str(&health_s).map_err(NeoHubError::Database)?,
        concurrency_limit: row.get("concurrency_limit"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

fn map_sqlite_upstream(row: &sqlx::sqlite::SqliteRow) -> Result<Upstream> {
    let id_s: String = row.get("id");
    let kind_s: String = row.get("kind");
    let health_s: String = row.get("health_status");
    let is_enabled: i64 = row.get("is_enabled");
    let created_s: String = row.get("created_at");
    let updated_s: String = row.get("updated_at");
    Ok(Upstream {
        id: parse_uuid(&id_s)?,
        name: row.get("name"),
        kind: UpstreamKind::from_str(&kind_s).map_err(NeoHubError::Database)?,
        endpoint_url: row.get("endpoint_url"),
        auth_token_enc: row.get("auth_token_enc"),
        priority: row.get("priority"),
        is_enabled: is_enabled != 0,
        health_status: UpstreamHealth::from_str(&health_s).map_err(NeoHubError::Database)?,
        concurrency_limit: row.get("concurrency_limit"),
        created_at: parse_ts(&created_s)?,
        updated_at: parse_ts(&updated_s)?,
    })
}
