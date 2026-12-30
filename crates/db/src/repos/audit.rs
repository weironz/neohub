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
        let all = match self.0 {
            DbPool::Postgres(pg) => {
                let rows =
                    sqlx::query("SELECT * FROM audit_events ORDER BY created_at DESC LIMIT $1")
                        .bind(limit.clamp(1, 500))
                        .fetch_all(pg)
                        .await
                        .map_err(db_err)?;
                rows.iter()
                    .map(|r| {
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
                    })
                    .collect::<Vec<_>>()
            }
            DbPool::Sqlite(sq) => {
                let rows =
                    sqlx::query("SELECT * FROM audit_events ORDER BY created_at DESC LIMIT ?1")
                        .bind(limit.clamp(1, 500))
                        .fetch_all(&sq.reader)
                        .await
                        .map_err(db_err)?;
                rows.iter()
                    .map(|r| {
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
                    })
                    .collect::<Result<Vec<_>>>()?
            }
        };

        Ok(all
            .into_iter()
            .filter(|e| action_filter.is_none_or(|a| a.is_empty() || e.action.contains(a)))
            .filter(|e| {
                project_filter.is_none_or(|p| p.is_empty() || e.project_name.as_deref() == Some(p))
            })
            .collect())
    }
}
