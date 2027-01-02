use super::{db_err, parse_ts, parse_uuid};
use crate::DbPool;
use chrono::Utc;
use neohub_types::{
    format_ts_utc, new_uuid_v7, NeoHubError, Result, Upstream, UpstreamHealth, UpstreamKind,
};
use sqlx::Row;
use std::str::FromStr;
use uuid::Uuid;

const UPSTREAM_COLUMNS: &str = "id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, description, username, insecure, created_at, updated_at";

pub struct UpstreamStore<'a>(pub &'a DbPool);

/// Map a write error, turning UNIQUE constraint violations (duplicate registry
/// name) into `Conflict` so REST callers can answer 409 instead of 500.
fn map_write_err(e: sqlx::Error) -> NeoHubError {
    if let Some(db) = e.as_database_error() {
        if db.is_unique_violation() {
            return NeoHubError::Conflict("registry name already exists".into());
        }
    }
    db_err(e)
}

impl<'a> UpstreamStore<'a> {
    /// Legacy upsert kept for existing callers (`admin_api`, `rpc`, config seeding).
    ///
    /// Delegates to the shared write path but, like the previous implementation,
    /// never touches `description` / `username` / `insecure` on conflict so
    /// registry metadata managed from the UI is not wiped by legacy callers.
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
        self.upsert_impl(
            name,
            kind,
            endpoint_url,
            None,
            None,
            auth_token_enc,
            false,
            priority,
            is_enabled,
            concurrency_limit,
            false,
        )
        .await
    }

    /// Full registry upsert (ON CONFLICT(name) DO UPDATE) used by the registry
    /// management REST API. `description` / `username` are overwritten as given
    /// (None clears them); an empty `auth_token_enc` (None) keeps the stored
    /// secret via `COALESCE`.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_registry(
        &self,
        name: &str,
        kind: UpstreamKind,
        endpoint_url: &str,
        description: Option<&str>,
        username: Option<&str>,
        auth_token_enc: Option<&str>,
        insecure: bool,
        priority: i32,
        is_enabled: bool,
        concurrency_limit: i32,
    ) -> Result<Upstream> {
        self.upsert_impl(
            name,
            kind,
            endpoint_url,
            description,
            username,
            auth_token_enc,
            insecure,
            priority,
            is_enabled,
            concurrency_limit,
            true,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn upsert_impl(
        &self,
        name: &str,
        kind: UpstreamKind,
        endpoint_url: &str,
        description: Option<&str>,
        username: Option<&str>,
        auth_token_enc: Option<&str>,
        insecure: bool,
        priority: i32,
        is_enabled: bool,
        concurrency_limit: i32,
        overwrite_registry_fields: bool,
    ) -> Result<Upstream> {
        let id = new_uuid_v7();
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        let endpoint = endpoint_url.trim_end_matches('/');

        match self.0 {
            DbPool::Postgres(pg) => {
                let row = if overwrite_registry_fields {
                    sqlx::query(
                        r#"
                        INSERT INTO upstreams (id, name, kind, endpoint_url, description, username, auth_token_enc, insecure, priority, is_enabled, concurrency_limit, created_at, updated_at)
                        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $12)
                        ON CONFLICT (name) DO UPDATE SET
                            kind = EXCLUDED.kind,
                            endpoint_url = EXCLUDED.endpoint_url,
                            description = EXCLUDED.description,
                            username = EXCLUDED.username,
                            auth_token_enc = COALESCE(EXCLUDED.auth_token_enc, upstreams.auth_token_enc),
                            insecure = EXCLUDED.insecure,
                            priority = EXCLUDED.priority,
                            is_enabled = EXCLUDED.is_enabled,
                            concurrency_limit = EXCLUDED.concurrency_limit,
                            updated_at = EXCLUDED.updated_at
                        RETURNING id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, description, username, insecure, created_at, updated_at
                        "#,
                    )
                    .bind(id)
                    .bind(name)
                    .bind(kind.as_str())
                    .bind(endpoint)
                    .bind(description)
                    .bind(username)
                    .bind(auth_token_enc)
                    .bind(insecure)
                    .bind(priority)
                    .bind(is_enabled)
                    .bind(concurrency_limit)
                    .bind(now)
                    .fetch_one(pg)
                    .await
                    .map_err(map_write_err)?
                } else {
                    sqlx::query(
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
                        RETURNING id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, description, username, insecure, created_at, updated_at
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
                    .map_err(map_write_err)?
                };
                map_pg_upstream(&row)
            }
            DbPool::Sqlite(sq) => {
                let row = if overwrite_registry_fields {
                    sqlx::query(
                        r#"
                        INSERT INTO upstreams (id, name, kind, endpoint_url, description, username, auth_token_enc, insecure, priority, is_enabled, concurrency_limit, created_at, updated_at)
                        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)
                        ON CONFLICT (name) DO UPDATE SET
                            kind = excluded.kind,
                            endpoint_url = excluded.endpoint_url,
                            description = excluded.description,
                            username = excluded.username,
                            auth_token_enc = COALESCE(excluded.auth_token_enc, upstreams.auth_token_enc),
                            insecure = excluded.insecure,
                            priority = excluded.priority,
                            is_enabled = excluded.is_enabled,
                            concurrency_limit = excluded.concurrency_limit,
                            updated_at = excluded.updated_at
                        RETURNING id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, description, username, insecure, created_at, updated_at
                        "#,
                    )
                    .bind(id.to_string())
                    .bind(name)
                    .bind(kind.as_str())
                    .bind(endpoint)
                    .bind(description)
                    .bind(username)
                    .bind(auth_token_enc)
                    .bind(i64::from(insecure))
                    .bind(priority)
                    .bind(i64::from(is_enabled))
                    .bind(concurrency_limit)
                    .bind(&now_s)
                    .fetch_one(&sq.writer)
                    .await
                    .map_err(map_write_err)?
                } else {
                    sqlx::query(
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
                        RETURNING id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, description, username, insecure, created_at, updated_at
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
                    .map_err(map_write_err)?
                };
                map_sqlite_upstream(&row)
            }
        }
    }

    /// Update an existing registry by id. Returns `Ok(None)` when the id does
    /// not exist. A duplicate `name` triggers the UNIQUE constraint, mapped to
    /// `NeoHubError::Conflict`. `auth_token_enc = None` keeps the stored secret.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_by_id(
        &self,
        id: Uuid,
        name: &str,
        kind: UpstreamKind,
        endpoint_url: &str,
        description: Option<&str>,
        username: Option<&str>,
        auth_token_enc: Option<&str>,
        insecure: bool,
        priority: i32,
        is_enabled: bool,
        concurrency_limit: i32,
    ) -> Result<Option<Upstream>> {
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        let endpoint = endpoint_url.trim_end_matches('/');

        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    r#"
                    UPDATE upstreams SET
                        name = $2,
                        kind = $3,
                        endpoint_url = $4,
                        description = $5,
                        username = $6,
                        auth_token_enc = COALESCE($7, auth_token_enc),
                        insecure = $8,
                        priority = $9,
                        is_enabled = $10,
                        concurrency_limit = $11,
                        updated_at = $12
                    WHERE id = $1
                    RETURNING id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, description, username, insecure, created_at, updated_at
                    "#,
                )
                .bind(id)
                .bind(name)
                .bind(kind.as_str())
                .bind(endpoint)
                .bind(description)
                .bind(username)
                .bind(auth_token_enc)
                .bind(insecure)
                .bind(priority)
                .bind(is_enabled)
                .bind(concurrency_limit)
                .bind(now)
                .fetch_optional(pg)
                .await
                .map_err(map_write_err)?;
                row.as_ref().map(map_pg_upstream).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    r#"
                    UPDATE upstreams SET
                        name = ?2,
                        kind = ?3,
                        endpoint_url = ?4,
                        description = ?5,
                        username = ?6,
                        auth_token_enc = COALESCE(?7, auth_token_enc),
                        insecure = ?8,
                        priority = ?9,
                        is_enabled = ?10,
                        concurrency_limit = ?11,
                        updated_at = ?12
                    WHERE id = ?1
                    RETURNING id, name, kind, endpoint_url, auth_token_enc, priority, is_enabled, health_status, concurrency_limit, description, username, insecure, created_at, updated_at
                    "#,
                )
                .bind(id.to_string())
                .bind(name)
                .bind(kind.as_str())
                .bind(endpoint)
                .bind(description)
                .bind(username)
                .bind(auth_token_enc)
                .bind(i64::from(insecure))
                .bind(priority)
                .bind(i64::from(is_enabled))
                .bind(concurrency_limit)
                .bind(&now_s)
                .fetch_optional(&sq.writer)
                .await
                .map_err(map_write_err)?;
                row.as_ref().map(map_sqlite_upstream).transpose()
            }
        }
    }

    pub async fn list_all(&self) -> Result<Vec<Upstream>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let sql = format!(
                    "SELECT {UPSTREAM_COLUMNS} FROM upstreams ORDER BY priority DESC, name ASC"
                );
                let rows = sqlx::query(&sql)
                    .fetch_all(pg)
                    .await
                    .map_err(db_err)?;
                rows.iter().map(map_pg_upstream).collect()
            }
            DbPool::Sqlite(sq) => {
                let sql = format!(
                    "SELECT {UPSTREAM_COLUMNS} FROM upstreams ORDER BY priority DESC, name ASC"
                );
                let rows = sqlx::query(&sql)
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
                let sql = format!("SELECT {UPSTREAM_COLUMNS} FROM upstreams WHERE name = $1");
                let row = sqlx::query(&sql)
                    .bind(name)
                    .fetch_optional(pg)
                    .await
                    .map_err(db_err)?;
                row.as_ref().map(map_pg_upstream).transpose()
            }
            DbPool::Sqlite(sq) => {
                let sql = format!("SELECT {UPSTREAM_COLUMNS} FROM upstreams WHERE name = ?1");
                let row = sqlx::query(&sql)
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
                let sql = format!("SELECT {UPSTREAM_COLUMNS} FROM upstreams WHERE id = $1");
                let row = sqlx::query(&sql)
                    .bind(id)
                    .fetch_optional(pg)
                    .await
                    .map_err(db_err)?;
                row.as_ref().map(map_pg_upstream).transpose()
            }
            DbPool::Sqlite(sq) => {
                let sql = format!("SELECT {UPSTREAM_COLUMNS} FROM upstreams WHERE id = ?1");
                let row = sqlx::query(&sql)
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
        description: row.get("description"),
        username: row.get("username"),
        insecure: row.get("insecure"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

fn map_sqlite_upstream(row: &sqlx::sqlite::SqliteRow) -> Result<Upstream> {
    let id_s: String = row.get("id");
    let kind_s: String = row.get("kind");
    let health_s: String = row.get("health_status");
    let is_enabled: i64 = row.get("is_enabled");
    let insecure: i64 = row.get("insecure");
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
        description: row.get("description"),
        username: row.get("username"),
        insecure: insecure != 0,
        created_at: parse_ts(&created_s)?,
        updated_at: parse_ts(&updated_s)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;

    async fn sqlite_db() -> (Database, tempfile::TempDir) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let url = format!("sqlite://{}/registry.db?mode=rwc", tmp.path().display());
        let db = Database::connect_and_migrate(&url, 2, 2)
            .await
            .expect("connect+migrate");
        (db, tmp)
    }

    #[tokio::test]
    async fn upsert_registry_roundtrip_and_token_preservation() {
        let (db, _tmp) = sqlite_db().await;
        let created = db
            .upstreams()
            .upsert_registry(
                "hf-main",
                UpstreamKind::HuggingFace,
                "https://huggingface.co/",
                Some("primary hub"),
                Some("bot-user"),
                Some("hf_secret_1"),
                true,
                120,
                true,
                32,
            )
            .await
            .expect("create registry");
        assert_eq!(created.name, "hf-main");
        assert_eq!(created.endpoint_url, "https://huggingface.co");
        assert_eq!(created.description.as_deref(), Some("primary hub"));
        assert_eq!(created.username.as_deref(), Some("bot-user"));
        assert_eq!(created.auth_token_enc.as_deref(), Some("hf_secret_1"));
        assert!(created.insecure);
        assert_eq!(created.priority, 120);
        assert_eq!(created.concurrency_limit, 32);

        // Second upsert by name: empty token keeps the stored secret, but
        // description/username are overwritten (None clears them).
        let updated = db
            .upstreams()
            .upsert_registry(
                "hf-main",
                UpstreamKind::NeoHub,
                "https://peer.example",
                None,
                None,
                None,
                false,
                50,
                false,
                8,
            )
            .await
            .expect("upsert existing");
        assert_eq!(updated.id, created.id);
        assert_eq!(updated.kind, UpstreamKind::NeoHub);
        assert_eq!(updated.endpoint_url, "https://peer.example");
        assert!(updated.description.is_none());
        assert!(updated.username.is_none());
        assert_eq!(updated.auth_token_enc.as_deref(), Some("hf_secret_1"));
        assert!(!updated.insecure);
        assert_eq!(updated.priority, 50);
        assert!(!updated.is_enabled);
        assert_eq!(updated.concurrency_limit, 8);
    }

    #[tokio::test]
    async fn legacy_upsert_preserves_registry_fields() {
        let (db, _tmp) = sqlite_db().await;
        let created = db
            .upstreams()
            .upsert_registry(
                "ms-cn",
                UpstreamKind::ModelScope,
                "https://modelscope.cn",
                Some("mirror"),
                Some("bot"),
                Some("secret"),
                true,
                100,
                true,
                16,
            )
            .await
            .unwrap();

        let via_legacy = db
            .upstreams()
            .upsert(
                "ms-cn",
                UpstreamKind::ModelScope,
                "https://modelscope.cn",
                None,
                80,
                true,
                16,
            )
            .await
            .unwrap();
        assert_eq!(via_legacy.id, created.id);
        assert_eq!(via_legacy.description.as_deref(), Some("mirror"));
        assert_eq!(via_legacy.username.as_deref(), Some("bot"));
        assert_eq!(via_legacy.auth_token_enc.as_deref(), Some("secret"));
        assert!(via_legacy.insecure);
        assert_eq!(via_legacy.priority, 80);
    }

    #[tokio::test]
    async fn update_by_id_updates_and_keeps_token_when_absent() {
        let (db, _tmp) = sqlite_db().await;
        let created = db
            .upstreams()
            .upsert_registry(
                "peer-1",
                UpstreamKind::NeoHub,
                "http://peer:18080",
                Some("old"),
                Some("user-a"),
                Some("tok-old"),
                false,
                100,
                true,
                16,
            )
            .await
            .unwrap();

        let res = db
            .upstreams()
            .update_by_id(
                created.id,
                "peer-renamed",
                UpstreamKind::NeoHub,
                "http://peer2:18080",
                Some("new desc"),
                None,
                None,
                true,
                200,
                false,
                24,
            )
            .await
            .unwrap()
            .expect("updated row exists");
        assert_eq!(res.id, created.id);
        assert_eq!(res.name, "peer-renamed");
        assert_eq!(res.endpoint_url, "http://peer2:18080");
        assert_eq!(res.description.as_deref(), Some("new desc"));
        assert!(res.username.is_none());
        assert_eq!(res.auth_token_enc.as_deref(), Some("tok-old"));
        assert!(res.insecure);
        assert_eq!(res.priority, 200);
        assert!(!res.is_enabled);
        assert_eq!(res.concurrency_limit, 24);

        let missing = db
            .upstreams()
            .update_by_id(
                Uuid::now_v7(),
                "nope",
                UpstreamKind::NeoHub,
                "http://nope",
                None,
                None,
                None,
                false,
                100,
                true,
                16,
            )
            .await
            .unwrap();
        assert!(missing.is_none());
    }

    #[tokio::test]
    async fn update_by_id_rejects_duplicate_name_and_delete_works() {
        let (db, _tmp) = sqlite_db().await;
        let a = db
            .upstreams()
            .upsert_registry(
                "alpha",
                UpstreamKind::HuggingFace,
                "https://huggingface.co",
                None,
                None,
                None,
                false,
                100,
                true,
                16,
            )
            .await
            .unwrap();
        let _b = db
            .upstreams()
            .upsert_registry(
                "beta",
                UpstreamKind::HuggingFace,
                "https://hf-mirror.com",
                None,
                None,
                None,
                false,
                90,
                true,
                16,
            )
            .await
            .unwrap();

        let dup = db
            .upstreams()
            .update_by_id(
                a.id,
                "beta",
                UpstreamKind::HuggingFace,
                "https://huggingface.co",
                None,
                None,
                None,
                false,
                100,
                true,
                16,
            )
            .await;
        assert!(matches!(dup, Err(NeoHubError::Conflict(_))));

        let listed = db.upstreams().list_all().await.unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].name, "alpha"); // priority DESC

        assert!(db.upstreams().delete(a.id).await.unwrap());
        assert!(!db.upstreams().delete(a.id).await.unwrap());
        let listed = db.upstreams().list_all().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "beta");
    }
}
