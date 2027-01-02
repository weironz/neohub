//! Declarative remote sync policies (pull/push rules).
//!
//! Dual-dialect store used by the admin REST API, the policy executor and the
//! background scheduler. `resource_types` is persisted as a JSON string in both
//! SQLite (TEXT) and PostgreSQL (TEXT).

use super::{db_err, parse_opt_ts, parse_ts, parse_uuid};
use crate::DbPool;
use chrono::Utc;
use neohub_types::{
    format_ts_utc, new_uuid_v7, NeoHubError, Result, SyncPolicy, SyncPolicyType, SyncTriggerType,
};
use sqlx::Row;
use std::str::FromStr;
use uuid::Uuid;

pub struct SyncPolicyStore<'a>(pub &'a DbPool);

/// Fields accepted when creating or updating a policy.
#[derive(Debug, Clone)]
pub struct SyncPolicyInput {
    pub name: String,
    pub description: Option<String>,
    pub policy_type: SyncPolicyType,
    pub trigger_type: SyncTriggerType,
    pub cron_expr: Option<String>,
    pub source_registry_id: Option<Uuid>,
    pub target_project_name: Option<String>,
    pub target_registry_id: Option<Uuid>,
    pub resource_name: Option<String>,
    pub resource_types: Vec<String>,
    pub bandwidth_kbps: i64,
    pub is_overwrite: bool,
    pub is_disabled: bool,
}

impl SyncPolicyInput {
    fn resource_types_json(&self) -> String {
        serde_json::to_string(&self.resource_types)
            .unwrap_or_else(|_| default_resource_types_json())
    }

    /// PostgreSQL `bandwidth_kbps` is an INTEGER (int4) column; clamp to its range.
    fn bandwidth_i32(&self) -> i32 {
        self.bandwidth_kbps.clamp(i32::MIN as i64, i32::MAX as i64) as i32
    }
}

fn default_resource_types_json() -> String {
    "[\"model\",\"dataset\"]".to_string()
}

fn parse_resource_types(raw: &str) -> Vec<String> {
    match serde_json::from_str::<Vec<String>>(raw) {
        Ok(v) if !v.is_empty() => v,
        Ok(_) => vec!["model".to_string(), "dataset".to_string()],
        Err(_) => vec!["model".to_string(), "dataset".to_string()],
    }
}

fn map_policy_err(e: sqlx::Error, ctx: &str) -> NeoHubError {
    if let sqlx::Error::Database(ref dbe) = e {
        if dbe.is_unique_violation() {
            return NeoHubError::Conflict(format!("{ctx}: already exists"));
        }
        if dbe.is_foreign_key_violation() {
            return NeoHubError::Conflict(format!("{ctx}: referenced registry does not exist"));
        }
    }
    db_err(e)
}

impl<'a> SyncPolicyStore<'a> {
    pub async fn list_all(&self) -> Result<Vec<SyncPolicy>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows =
                    sqlx::query("SELECT * FROM sync_policies ORDER BY created_at DESC, name ASC")
                        .fetch_all(pg)
                        .await
                        .map_err(db_err)?;
                rows.iter().map(map_pg_policy).collect()
            }
            DbPool::Sqlite(sq) => {
                let rows =
                    sqlx::query("SELECT * FROM sync_policies ORDER BY created_at DESC, name ASC")
                        .fetch_all(&sq.reader)
                        .await
                        .map_err(db_err)?;
                rows.iter().map(map_sqlite_policy).collect()
            }
        }
    }

    pub async fn get(&self, id: Uuid) -> Result<Option<SyncPolicy>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query("SELECT * FROM sync_policies WHERE id = $1")
                    .bind(id)
                    .fetch_optional(pg)
                    .await
                    .map_err(db_err)?;
                row.as_ref().map(map_pg_policy).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query("SELECT * FROM sync_policies WHERE id = ?1")
                    .bind(id.to_string())
                    .fetch_optional(&sq.reader)
                    .await
                    .map_err(db_err)?;
                row.as_ref().map(map_sqlite_policy).transpose()
            }
        }
    }

    pub async fn get_by_name(&self, name: &str) -> Result<Option<SyncPolicy>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query("SELECT * FROM sync_policies WHERE name = $1")
                    .bind(name)
                    .fetch_optional(pg)
                    .await
                    .map_err(db_err)?;
                row.as_ref().map(map_pg_policy).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query("SELECT * FROM sync_policies WHERE name = ?1")
                    .bind(name)
                    .fetch_optional(&sq.reader)
                    .await
                    .map_err(db_err)?;
                row.as_ref().map(map_sqlite_policy).transpose()
            }
        }
    }

    pub async fn create(&self, input: &SyncPolicyInput) -> Result<SyncPolicy> {
        let id = new_uuid_v7();
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        let rt_json = input.resource_types_json();

        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO sync_policies (
                        id, name, description, policy_type, trigger_type, cron_expr,
                        source_registry_id, target_project_name, target_registry_id,
                        resource_name, resource_types, bandwidth_kbps, is_overwrite,
                        is_disabled, created_at, updated_at
                    )
                    VALUES (
                        $1, $2, $3, $4, $5, $6,
                        $7, $8, $9,
                        $10, $11, $12, $13,
                        $14, $15, $15
                    )
                    RETURNING *
                    "#,
                )
                .bind(id)
                .bind(&input.name)
                .bind(&input.description)
                .bind(input.policy_type.as_str())
                .bind(input.trigger_type.as_str())
                .bind(&input.cron_expr)
                .bind(input.source_registry_id)
                .bind(&input.target_project_name)
                .bind(input.target_registry_id)
                .bind(&input.resource_name)
                .bind(&rt_json)
                .bind(input.bandwidth_i32())
                .bind(input.is_overwrite)
                .bind(input.is_disabled)
                .bind(now)
                .fetch_one(pg)
                .await
                .map_err(|e| map_policy_err(e, &format!("sync policy '{}'", input.name)))?;
                map_pg_policy(&row)
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    r#"
                    INSERT INTO sync_policies (
                        id, name, description, policy_type, trigger_type, cron_expr,
                        source_registry_id, target_project_name, target_registry_id,
                        resource_name, resource_types, bandwidth_kbps, is_overwrite,
                        is_disabled, created_at, updated_at
                    )
                    VALUES (
                        ?1, ?2, ?3, ?4, ?5, ?6,
                        ?7, ?8, ?9,
                        ?10, ?11, ?12, ?13,
                        ?14, ?15, ?15
                    )
                    RETURNING *
                    "#,
                )
                .bind(id.to_string())
                .bind(&input.name)
                .bind(&input.description)
                .bind(input.policy_type.as_str())
                .bind(input.trigger_type.as_str())
                .bind(&input.cron_expr)
                .bind(input.source_registry_id.map(|u| u.to_string()))
                .bind(&input.target_project_name)
                .bind(input.target_registry_id.map(|u| u.to_string()))
                .bind(&input.resource_name)
                .bind(&rt_json)
                .bind(input.bandwidth_kbps)
                .bind(i64::from(input.is_overwrite))
                .bind(i64::from(input.is_disabled))
                .bind(&now_s)
                .fetch_one(&sq.writer)
                .await
                .map_err(|e| map_policy_err(e, &format!("sync policy '{}'", input.name)))?;
                map_sqlite_policy(&row)
            }
        }
    }

    pub async fn update(&self, id: Uuid, input: &SyncPolicyInput) -> Result<Option<SyncPolicy>> {
        let now = Utc::now();
        let now_s = format_ts_utc(now);
        let rt_json = input.resource_types_json();

        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    r#"
                    UPDATE sync_policies SET
                        name = $1,
                        description = $2,
                        policy_type = $3,
                        trigger_type = $4,
                        cron_expr = $5,
                        source_registry_id = $6,
                        target_project_name = $7,
                        target_registry_id = $8,
                        resource_name = $9,
                        resource_types = $10,
                        bandwidth_kbps = $11,
                        is_overwrite = $12,
                        is_disabled = $13,
                        updated_at = $14
                    WHERE id = $15
                    RETURNING *
                    "#,
                )
                .bind(&input.name)
                .bind(&input.description)
                .bind(input.policy_type.as_str())
                .bind(input.trigger_type.as_str())
                .bind(&input.cron_expr)
                .bind(input.source_registry_id)
                .bind(&input.target_project_name)
                .bind(input.target_registry_id)
                .bind(&input.resource_name)
                .bind(&rt_json)
                .bind(input.bandwidth_i32())
                .bind(input.is_overwrite)
                .bind(input.is_disabled)
                .bind(now)
                .bind(id)
                .fetch_optional(pg)
                .await
                .map_err(|e| map_policy_err(e, &format!("sync policy '{}'", input.name)))?;
                row.as_ref().map(map_pg_policy).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    r#"
                    UPDATE sync_policies SET
                        name = ?1,
                        description = ?2,
                        policy_type = ?3,
                        trigger_type = ?4,
                        cron_expr = ?5,
                        source_registry_id = ?6,
                        target_project_name = ?7,
                        target_registry_id = ?8,
                        resource_name = ?9,
                        resource_types = ?10,
                        bandwidth_kbps = ?11,
                        is_overwrite = ?12,
                        is_disabled = ?13,
                        updated_at = ?14
                    WHERE id = ?15
                    RETURNING *
                    "#,
                )
                .bind(&input.name)
                .bind(&input.description)
                .bind(input.policy_type.as_str())
                .bind(input.trigger_type.as_str())
                .bind(&input.cron_expr)
                .bind(input.source_registry_id.map(|u| u.to_string()))
                .bind(&input.target_project_name)
                .bind(input.target_registry_id.map(|u| u.to_string()))
                .bind(&input.resource_name)
                .bind(&rt_json)
                .bind(input.bandwidth_kbps)
                .bind(i64::from(input.is_overwrite))
                .bind(i64::from(input.is_disabled))
                .bind(&now_s)
                .bind(id.to_string())
                .fetch_optional(&sq.writer)
                .await
                .map_err(|e| map_policy_err(e, &format!("sync policy '{}'", input.name)))?;
                row.as_ref().map(map_sqlite_policy).transpose()
            }
        }
    }

    pub async fn set_disabled(&self, id: Uuid, disabled: bool) -> Result<Option<SyncPolicy>> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    "UPDATE sync_policies SET is_disabled = $1, updated_at = $2 WHERE id = $3 RETURNING *",
                )
                .bind(disabled)
                .bind(now)
                .bind(id)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_pg_policy).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    "UPDATE sync_policies SET is_disabled = ?1, updated_at = ?2 WHERE id = ?3 RETURNING *",
                )
                .bind(i64::from(disabled))
                .bind(format_ts_utc(now))
                .bind(id.to_string())
                .fetch_optional(&sq.writer)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_policy).transpose()
            }
        }
    }

    pub async fn delete(&self, id: Uuid) -> Result<bool> {
        let affected = match self.0 {
            DbPool::Postgres(pg) => sqlx::query("DELETE FROM sync_policies WHERE id = $1")
                .bind(id)
                .execute(pg)
                .await
                .map_err(db_err)?
                .rows_affected(),
            DbPool::Sqlite(sq) => sqlx::query("DELETE FROM sync_policies WHERE id = ?1")
                .bind(id.to_string())
                .execute(&sq.writer)
                .await
                .map_err(db_err)?
                .rows_affected(),
        };
        Ok(affected > 0)
    }

    /// Update the run bookkeeping columns (`last_run_at`, `last_status`, `last_message`).
    pub async fn record_run(&self, id: Uuid, status: &str, message: &str) -> Result<()> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    "UPDATE sync_policies SET last_run_at = $1, last_status = $2, last_message = $3 WHERE id = $4",
                )
                .bind(now)
                .bind(status)
                .bind(message)
                .bind(id)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    "UPDATE sync_policies SET last_run_at = ?1, last_status = ?2, last_message = ?3 WHERE id = ?4",
                )
                .bind(format_ts_utc(now))
                .bind(status)
                .bind(message)
                .bind(id.to_string())
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    /// Enabled policies with `trigger_type = 'scheduled'` (consumed by the scheduler).
    pub async fn list_scheduled_enabled(&self) -> Result<Vec<SyncPolicy>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    "SELECT * FROM sync_policies WHERE trigger_type = 'scheduled' AND is_disabled = FALSE ORDER BY name ASC",
                )
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_pg_policy).collect()
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    "SELECT * FROM sync_policies WHERE trigger_type = 'scheduled' AND is_disabled = 0 ORDER BY name ASC",
                )
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_sqlite_policy).collect()
            }
        }
    }
}

fn map_pg_policy(row: &sqlx::postgres::PgRow) -> Result<SyncPolicy> {
    let pt: String = row.get("policy_type");
    let tt: String = row.get("trigger_type");
    let rt: String = row.get("resource_types");
    let bw: i32 = row.get("bandwidth_kbps");
    Ok(SyncPolicy {
        id: row.get("id"),
        name: row.get("name"),
        description: row.get("description"),
        policy_type: SyncPolicyType::from_str(&pt).map_err(NeoHubError::Database)?,
        trigger_type: SyncTriggerType::from_str(&tt).map_err(NeoHubError::Database)?,
        cron_expr: row.get("cron_expr"),
        source_registry_id: row.get("source_registry_id"),
        target_project_name: row.get("target_project_name"),
        target_registry_id: row.get("target_registry_id"),
        resource_name: row.get("resource_name"),
        resource_types: parse_resource_types(&rt),
        bandwidth_kbps: i64::from(bw),
        is_overwrite: row.get("is_overwrite"),
        is_disabled: row.get("is_disabled"),
        last_run_at: row.get("last_run_at"),
        last_status: row.get("last_status"),
        last_message: row.get("last_message"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

fn map_sqlite_policy(row: &sqlx::sqlite::SqliteRow) -> Result<SyncPolicy> {
    let id_s: String = row.get("id");
    let pt: String = row.get("policy_type");
    let tt: String = row.get("trigger_type");
    let rt: String = row.get("resource_types");
    let src_s: Option<String> = row.get("source_registry_id");
    let tgt_s: Option<String> = row.get("target_registry_id");
    let last_run_s: Option<String> = row.get("last_run_at");
    let created_s: String = row.get("created_at");
    let updated_s: String = row.get("updated_at");
    let is_overwrite: i64 = row.get("is_overwrite");
    let is_disabled: i64 = row.get("is_disabled");
    Ok(SyncPolicy {
        id: parse_uuid(&id_s)?,
        name: row.get("name"),
        description: row.get("description"),
        policy_type: SyncPolicyType::from_str(&pt).map_err(NeoHubError::Database)?,
        trigger_type: SyncTriggerType::from_str(&tt).map_err(NeoHubError::Database)?,
        cron_expr: row.get("cron_expr"),
        source_registry_id: src_s.as_deref().map(parse_uuid).transpose()?,
        target_project_name: row.get("target_project_name"),
        target_registry_id: tgt_s.as_deref().map(parse_uuid).transpose()?,
        resource_name: row.get("resource_name"),
        resource_types: parse_resource_types(&rt),
        bandwidth_kbps: row.get("bandwidth_kbps"),
        is_overwrite: is_overwrite != 0,
        is_disabled: is_disabled != 0,
        last_run_at: parse_opt_ts(last_run_s),
        last_status: row.get("last_status"),
        last_message: row.get("last_message"),
        created_at: parse_ts(&created_s)?,
        updated_at: parse_ts(&updated_s)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;

    async fn test_db() -> Database {
        Database::connect_and_migrate("sqlite::memory:", 1, 1)
            .await
            .expect("in-memory sqlite")
    }

    fn sample_input(name: &str) -> SyncPolicyInput {
        SyncPolicyInput {
            name: name.to_string(),
            description: Some("demo".into()),
            policy_type: SyncPolicyType::Pull,
            trigger_type: SyncTriggerType::Scheduled,
            cron_expr: Some("23 16 * * *".into()),
            source_registry_id: None,
            target_project_name: Some("local-project".into()),
            target_registry_id: None,
            resource_name: Some("deepseek-ai/*".into()),
            resource_types: vec!["model".into(), "dataset".into()],
            bandwidth_kbps: -1,
            is_overwrite: false,
            is_disabled: false,
        }
    }

    #[tokio::test]
    async fn sync_policy_store_crud_roundtrip_sqlite() {
        let db = test_db().await;
        let store = db.sync_policies();

        assert!(store.list_all().await.unwrap().is_empty());

        let created = store.create(&sample_input("rule-a")).await.unwrap();
        assert_eq!(created.name, "rule-a");
        assert_eq!(created.policy_type, SyncPolicyType::Pull);
        assert_eq!(created.trigger_type, SyncTriggerType::Scheduled);
        assert_eq!(created.resource_types, vec!["model", "dataset"]);
        assert_eq!(created.bandwidth_kbps, -1);
        assert!(!created.is_disabled);
        assert!(created.last_run_at.is_none());

        // duplicate name -> Conflict
        let dup = store.create(&sample_input("rule-a")).await;
        assert!(matches!(dup, Err(NeoHubError::Conflict(_))), "dup={dup:?}");

        // get / get_by_name
        let got = store.get(created.id).await.unwrap().expect("policy");
        assert_eq!(got.id, created.id);
        let by_name = store.get_by_name("rule-a").await.unwrap().expect("by name");
        assert_eq!(by_name.id, created.id);

        // update
        let mut upd = sample_input("rule-b");
        upd.policy_type = SyncPolicyType::Push;
        upd.trigger_type = SyncTriggerType::Manual;
        upd.cron_expr = None;
        upd.target_registry_id = None;
        upd.resource_name = None;
        upd.resource_types = vec!["dataset".into()];
        upd.bandwidth_kbps = 2048;
        upd.is_overwrite = true;
        let updated = store
            .update(created.id, &upd)
            .await
            .unwrap()
            .expect("updated");
        assert_eq!(updated.name, "rule-b");
        assert_eq!(updated.policy_type, SyncPolicyType::Push);
        assert_eq!(updated.trigger_type, SyncTriggerType::Manual);
        assert!(updated.cron_expr.is_none());
        assert!(updated.resource_name.is_none());
        assert_eq!(updated.resource_types, vec!["dataset"]);
        assert_eq!(updated.bandwidth_kbps, 2048);
        assert!(updated.is_overwrite);
        assert_eq!(updated.created_at, created.created_at);

        // update nonexistent -> None
        let missing = store
            .update(new_uuid_v7(), &sample_input("ghost"))
            .await
            .unwrap();
        assert!(missing.is_none());

        // set_disabled
        let disabled = store.set_disabled(created.id, true).await.unwrap().unwrap();
        assert!(disabled.is_disabled);
        let enabled = store
            .set_disabled(created.id, false)
            .await
            .unwrap()
            .unwrap();
        assert!(!enabled.is_disabled);

        // list_scheduled_enabled: scheduled + enabled only
        let sched = store.create(&sample_input("rule-sched")).await.unwrap();
        let mut manual = sample_input("rule-manual");
        manual.trigger_type = SyncTriggerType::Manual;
        manual.cron_expr = None;
        store.create(&manual).await.unwrap();
        store.set_disabled(sched.id, true).await.unwrap();
        assert!(store.list_scheduled_enabled().await.unwrap().is_empty());
        store.set_disabled(sched.id, false).await.unwrap();
        let sched_list = store.list_scheduled_enabled().await.unwrap();
        assert_eq!(sched_list.len(), 1);
        assert_eq!(sched_list[0].name, "rule-sched");

        // record_run
        store
            .record_run(created.id, "succeeded", "2 jobs enqueued")
            .await
            .unwrap();
        let after_run = store.get(created.id).await.unwrap().unwrap();
        assert!(after_run.last_run_at.is_some());
        assert_eq!(after_run.last_status.as_deref(), Some("succeeded"));
        assert_eq!(after_run.last_message.as_deref(), Some("2 jobs enqueued"));

        // list_all stable
        let all = store.list_all().await.unwrap();
        assert_eq!(all.len(), 3);

        // delete
        assert!(store.delete(created.id).await.unwrap());
        assert!(!store.delete(created.id).await.unwrap());
        assert!(store.get(created.id).await.unwrap().is_none());
    }
}
