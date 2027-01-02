use super::{db_err, parse_ts, parse_uuid};
use crate::DbPool;
use chrono::Utc;
use neohub_types::{format_ts_utc, new_uuid_v7, AuditEvent, Result};
use sqlx::Row;
use uuid::Uuid;

pub struct AuditStore<'a>(pub &'a DbPool);

#[derive(Debug, Clone, Default)]
pub struct NewAuditEvent {
    pub actor_user_id: Option<Uuid>,
    pub actor_token_prefix: Option<String>,
    pub client_ip: Option<String>,
    pub action: String,
    pub project_name: Option<String>,
    pub repo_name: Option<String>,
    pub revision_ref: Option<String>,
    pub bytes_transferred: i64,
    pub cache_hit_mode: Option<String>,
    pub status_code: i32,
    pub duration_ms: i64,
    pub detail: serde_json::Value,
}

impl<'a> AuditStore<'a> {
    pub async fn record(&self, evt: NewAuditEvent) -> Result<Uuid> {
        let id = new_uuid_v7();
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        let detail_val = if evt.detail.is_null() {
            serde_json::json!({})
        } else {
            evt.detail
        };
        let detail_s = serde_json::to_string(&detail_val).unwrap_or_else(|_| "{}".into());

        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    r#"
                    INSERT INTO audit_events (id, actor_user_id, actor_token_prefix, client_ip, action, project_name, repo_name, revision_ref, bytes_transferred, cache_hit_mode, status_code, duration_ms, detail, created_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
                    "#,
                )
                .bind(id)
                .bind(evt.actor_user_id)
                .bind(evt.actor_token_prefix)
                .bind(evt.client_ip)
                .bind(evt.action)
                .bind(evt.project_name)
                .bind(evt.repo_name)
                .bind(evt.revision_ref)
                .bind(evt.bytes_transferred)
                .bind(evt.cache_hit_mode)
                .bind(evt.status_code)
                .bind(evt.duration_ms)
                .bind(sqlx::types::Json(detail_val))
                .bind(now)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    r#"
                    INSERT INTO audit_events (id, actor_user_id, actor_token_prefix, client_ip, action, project_name, repo_name, revision_ref, bytes_transferred, cache_hit_mode, status_code, duration_ms, detail, created_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                    "#,
                )
                .bind(id.to_string())
                .bind(evt.actor_user_id.map(|u| u.to_string()))
                .bind(evt.actor_token_prefix)
                .bind(evt.client_ip)
                .bind(evt.action)
                .bind(evt.project_name)
                .bind(evt.repo_name)
                .bind(evt.revision_ref)
                .bind(evt.bytes_transferred)
                .bind(evt.cache_hit_mode)
                .bind(evt.status_code)
                .bind(evt.duration_ms)
                .bind(detail_s)
                .bind(&now_s)
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(id)
    }

    pub async fn list(
        &self,
        action_filter: Option<&str>,
        project_filter: Option<&str>,
        limit: i64,
    ) -> Result<Vec<AuditEvent>> {
        let is_pg = matches!(self.0, DbPool::Postgres(_));
        let (where_sql, binds) = build_audit_where(action_filter, project_filter, is_pg);
        let limit_idx = binds.len() + 1;
        let limit_ph = if is_pg {
            format!("${limit_idx}")
        } else {
            format!("?{limit_idx}")
        };
        let sql = format!(
            "SELECT * FROM audit_events{where_sql} ORDER BY created_at DESC, id DESC LIMIT {limit_ph}"
        );
        match self.0 {
            DbPool::Postgres(pg) => {
                let mut q = sqlx::query(&sql);
                for b in &binds {
                    q = q.bind(b);
                }
                let rows = q
                    .bind(limit.clamp(1, 500))
                    .fetch_all(pg)
                    .await
                    .map_err(db_err)?;
                Ok(rows.iter().map(pg_row_to_event).collect())
            }
            DbPool::Sqlite(sq) => {
                let mut q = sqlx::query(&sql);
                for b in &binds {
                    q = q.bind(b);
                }
                let rows = q
                    .bind(limit.clamp(1, 500))
                    .fetch_all(&sq.reader)
                    .await
                    .map_err(db_err)?;
                rows.iter().map(sqlite_row_to_event).collect()
            }
        }
    }

    /// Paginated audit query. Returns `(items, total)` where `total` is the full
    /// count matching the filters (ignoring pagination).
    pub async fn list_page(
        &self,
        action_filter: Option<&str>,
        project_filter: Option<&str>,
        page: i64,
        page_size: i64,
    ) -> Result<(Vec<AuditEvent>, i64)> {
        let page = page.max(1);
        let page_size = page_size.clamp(1, 200);
        let offset = (page - 1).saturating_mul(page_size);
        let is_pg = matches!(self.0, DbPool::Postgres(_));
        let (where_sql, binds) = build_audit_where(action_filter, project_filter, is_pg);

        match self.0 {
            DbPool::Postgres(pg) => {
                let count_sql = format!("SELECT COUNT(*) FROM audit_events{where_sql}");
                let mut cq = sqlx::query_scalar::<_, i64>(&count_sql);
                for b in &binds {
                    cq = cq.bind(b);
                }
                let total: i64 = cq.fetch_one(pg).await.map_err(db_err)?;

                let limit_ph = format!("${}", binds.len() + 1);
                let offset_ph = format!("${}", binds.len() + 2);
                let sql = format!(
                    "SELECT * FROM audit_events{where_sql} ORDER BY created_at DESC, id DESC LIMIT {limit_ph} OFFSET {offset_ph}"
                );
                let mut q = sqlx::query(&sql);
                for b in &binds {
                    q = q.bind(b);
                }
                let rows = q
                    .bind(page_size)
                    .bind(offset)
                    .fetch_all(pg)
                    .await
                    .map_err(db_err)?;
                Ok((rows.iter().map(pg_row_to_event).collect(), total))
            }
            DbPool::Sqlite(sq) => {
                let count_sql = format!("SELECT COUNT(*) FROM audit_events{where_sql}");
                let mut cq = sqlx::query_scalar::<_, i64>(&count_sql);
                for b in &binds {
                    cq = cq.bind(b);
                }
                let total: i64 = cq.fetch_one(&sq.reader).await.map_err(db_err)?;

                let limit_ph = format!("?{}", binds.len() + 1);
                let offset_ph = format!("?{}", binds.len() + 2);
                let sql = format!(
                    "SELECT * FROM audit_events{where_sql} ORDER BY created_at DESC, id DESC LIMIT {limit_ph} OFFSET {offset_ph}"
                );
                let mut q = sqlx::query(&sql);
                for b in &binds {
                    q = q.bind(b);
                }
                let rows = q
                    .bind(page_size)
                    .bind(offset)
                    .fetch_all(&sq.reader)
                    .await
                    .map_err(db_err)?;
                let items = rows
                    .iter()
                    .map(sqlite_row_to_event)
                    .collect::<Result<Vec<_>>>()?;
                Ok((items, total))
            }
        }
    }
}

/// Escapes LIKE wildcards (`%`, `_`, `\`) so user input is matched literally as a
/// prefix (e.g. `repo.pull` matches `repo.pull...` and never `repoXpull`).
fn escape_like_prefix(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(trimmed.len() + 1);
    for ch in trimmed.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('%');
    Some(out)
}

/// Builds `(WHERE clause, ordered bind values)` shared by `list` and `list_page`.
/// Uses explicit numbered placeholders (`$1..` for Postgres, `?1..` for SQLite)
/// so indexes stay aligned regardless of which filters are present or skipped.
fn build_audit_where(
    action_filter: Option<&str>,
    project_filter: Option<&str>,
    postgres: bool,
) -> (String, Vec<String>) {
    let mut conds = Vec::new();
    let mut binds = Vec::new();
    if let Some(a) = action_filter.and_then(escape_like_prefix) {
        binds.push(a);
        let n = binds.len();
        let ph = if postgres {
            format!("${n}")
        } else {
            format!("?{n}")
        };
        conds.push(format!("action LIKE {ph} ESCAPE '\\'"));
    }
    if let Some(p) = project_filter.and_then(escape_like_prefix) {
        binds.push(p);
        let n = binds.len();
        let ph = if postgres {
            format!("${n}")
        } else {
            format!("?{n}")
        };
        conds.push(format!(
            "(project_name LIKE {ph} ESCAPE '\\' OR repo_name LIKE {ph} ESCAPE '\\')"
        ));
    }
    let clause = if conds.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conds.join(" AND "))
    };
    (clause, binds)
}

fn pg_row_to_event(r: &sqlx::postgres::PgRow) -> AuditEvent {
    let detail: sqlx::types::Json<serde_json::Value> = r.get("detail");
    AuditEvent {
        id: r.get("id"),
        actor_user_id: r.get("actor_user_id"),
        actor_token_prefix: r.get("actor_token_prefix"),
        client_ip: r.get("client_ip"),
        action: r.get("action"),
        project_name: r.get("project_name"),
        repo_name: r.get("repo_name"),
        revision_ref: r.get("revision_ref"),
        bytes_transferred: r.get("bytes_transferred"),
        cache_hit_mode: r.get("cache_hit_mode"),
        status_code: r.get("status_code"),
        duration_ms: r.get("duration_ms"),
        detail: detail.0,
        created_at: r.get("created_at"),
    }
}

fn sqlite_row_to_event(r: &sqlx::sqlite::SqliteRow) -> Result<AuditEvent> {
    let id_s: String = r.get("id");
    let actor_s: Option<String> = r.get("actor_user_id");
    let detail_s: String = r.get("detail");
    let created_s: String = r.get("created_at");
    Ok(AuditEvent {
        id: parse_uuid(&id_s)?,
        actor_user_id: actor_s.as_deref().map(parse_uuid).transpose()?,
        actor_token_prefix: r.get("actor_token_prefix"),
        client_ip: r.get("client_ip"),
        action: r.get("action"),
        project_name: r.get("project_name"),
        repo_name: r.get("repo_name"),
        revision_ref: r.get("revision_ref"),
        bytes_transferred: r.get("bytes_transferred"),
        cache_hit_mode: r.get("cache_hit_mode"),
        status_code: r.get("status_code"),
        duration_ms: r.get("duration_ms"),
        detail: serde_json::from_str(&detail_s).unwrap_or_default(),
        created_at: parse_ts(&created_s)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;
    use std::collections::HashSet;

    fn evt(action: &str, project: &str, repo: &str) -> NewAuditEvent {
        NewAuditEvent {
            action: action.to_string(),
            project_name: Some(project.to_string()),
            repo_name: Some(repo.to_string()),
            status_code: 200,
            ..Default::default()
        }
    }

    #[test]
    fn like_prefix_escapes_wildcards() {
        assert_eq!(escape_like_prefix(" repo.pull "), Some("repo.pull%".into()));
        assert_eq!(escape_like_prefix("100%_\\"), Some("100\\%\\_\\\\%".into()));
        assert_eq!(escape_like_prefix("   "), None);
        assert_eq!(escape_like_prefix(""), None);
    }

    #[test]
    fn where_clause_placeholders_align_with_binds() {
        let (sql, binds) = build_audit_where(None, Some("acme"), true);
        assert_eq!(
            sql,
            " WHERE (project_name LIKE $1 ESCAPE '\\' OR repo_name LIKE $1 ESCAPE '\\')"
        );
        assert_eq!(binds.len(), 1);
        let (sql, binds) = build_audit_where(Some("repo."), Some("acme"), false);
        assert!(sql.contains("action LIKE ?1"));
        assert!(sql.contains("project_name LIKE ?2"));
        assert_eq!(binds.len(), 2);
        let (sql, binds) = build_audit_where(None, None, false);
        assert!(sql.is_empty());
        assert!(binds.is_empty());
    }

    #[tokio::test]
    async fn audit_sql_filters_and_paginates_against_sqlite() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let url = format!("sqlite://{}/audit.db?mode=rwc", tmp.path().display());
        let db = Database::connect_and_migrate(&url, 2, 2)
            .await
            .expect("connect+migrate");

        // Seed newer non-repo rows first so LIMIT-before-filter bugs would drop
        // the repo.* matches that come later in the table.
        for i in 0..15 {
            db.audit()
                .record(evt("auth.denied", "team-a", &format!("r{i}")))
                .await
                .unwrap();
        }
        for i in 0..12 {
            let action = if i % 2 == 0 {
                "repo.pull"
            } else {
                "repo.download"
            };
            let project = if i % 3 == 0 { "team-a" } else { "team-b" };
            db.audit()
                .record(evt(action, project, &format!("model-{i}")))
                .await
                .unwrap();
        }
        // Decoy that would match `repo.pull` under naive LIKE without escaping `.`
        // or with `_`/`%` wildcards, plus a lookalike separator.
        db.audit()
            .record(evt("repoXpull", "team-a", "decoy-1"))
            .await
            .unwrap();
        db.audit()
            .record(evt("repoXpullXYZ", "team-a", "decoy-2"))
            .await
            .unwrap();

        let store = db.audit();

        // 1. Empty filter returns all rows (15 auth + 12 repo + 2 decoys = 29).
        let (all, total_all) = store.list_page(None, None, 1, 200).await.unwrap();
        assert_eq!(total_all, 29);
        assert_eq!(all.len(), 29);
        assert_eq!(store.list(None, None, 500).await.unwrap().len(), 29);

        // 2. Action prefix filter applies in SQL (even with small LIMIT).
        let repo_page1 = store.list(Some("repo."), None, 10).await.unwrap();
        assert_eq!(repo_page1.len(), 10);
        assert!(repo_page1.iter().all(|e| e.action.starts_with("repo.")));
        let repo_all = store.list(Some("repo."), None, 500).await.unwrap();
        assert_eq!(repo_all.len(), 12);

        // 3. Exact dot prefix must not match `repoXpull` lookalike.
        let dot = store.list(Some("repo.pull"), None, 100).await.unwrap();
        assert_eq!(dot.len(), 6);
        assert!(dot.iter().all(|e| e.action == "repo.pull"));
        assert!(store
            .list(Some("repo%"), None, 100)
            .await
            .unwrap()
            .is_empty());

        // 4. Project filter matches project_name or repo_name prefix.
        let team_a = store
            .list(Some("repo."), Some("team-a"), 500)
            .await
            .unwrap();
        assert_eq!(team_a.len(), 4);
        let model_11 = store.list(None, Some("model-11"), 500).await.unwrap();
        assert_eq!(model_11.len(), 1);
        assert_eq!(model_11[0].repo_name.as_deref(), Some("model-11"));

        // 5. list_page: page_size=5 over 12 matching rows -> pages of 5, 5, 2.
        let mut seen = HashSet::new();
        let mut expected_counts = [5usize, 5, 2].into_iter();
        for p in 1..=3 {
            let (items, total) = store.list_page(Some("repo."), None, p, 5).await.unwrap();
            assert_eq!(total, 12, "total must be filtered total on every page");
            assert_eq!(items.len(), expected_counts.next().unwrap());
            for it in items {
                assert!(seen.insert(it.id), "page {p} overlaps earlier pages");
            }
        }
        assert_eq!(seen.len(), 12);
        assert_eq!(expected_counts.next(), None);

        // 6. Page / page_size clamping: page=0 -> 1, huge page_size -> 200.
        let (p0, total0) = store.list_page(None, None, 0, 999).await.unwrap();
        let (p1, _) = store.list_page(None, None, 1, 200).await.unwrap();
        assert_eq!(total0, 29);
        assert_eq!(p0.len(), p1.len());
        assert_eq!(
            p0.iter().map(|e| e.id).collect::<Vec<_>>(),
            p1.iter().map(|e| e.id).collect::<Vec<_>>()
        );
    }
}
