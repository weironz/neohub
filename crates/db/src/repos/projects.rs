use super::{db_err, parse_ts, parse_uuid};
use crate::DbPool;
use chrono::{DateTime, Utc};
use neohub_types::{
    format_ts_utc, new_uuid_v7, NeoHubError, Project, ProjectKind, ProjectMember, ProjectRole,
    ProjectVisibility, RepoKind, Result, SyncMode,
};
use sqlx::Row;
use std::str::FromStr;
use uuid::Uuid;

pub struct ProjectStore<'a>(pub &'a DbPool);

/// Lightweight read-only projection of a `repositories` row for the project
/// detail page (model/dataset list). Avoids pulling the full `Repository`
/// row (model_meta JSON, upstream joins) just to list a project's repos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRepoRow {
    pub id: Uuid,
    pub name: String,
    pub repo_type: RepoKind,
    pub sync_mode: SyncMode,
    pub description: Option<String>,
    pub total_size_bytes: i64,
    pub is_pinned: bool,
    pub is_private: bool,
    pub updated_at: DateTime<Utc>,
}

/// Project member joined with the user's robot flag, used by the project
/// member management API (`member_type: "user" | "robot"`).
#[derive(Debug, Clone)]
pub struct ProjectMemberDetail {
    pub project_id: Uuid,
    pub user_id: Uuid,
    pub username: Option<String>,
    pub role: ProjectRole,
    pub is_robot: bool,
    pub created_at: DateTime<Utc>,
}

impl<'a> ProjectStore<'a> {
    pub async fn get_by_name(&self, name: &str) -> Result<Option<Project>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    "SELECT id, name, display_name, visibility, kind, quota_limit_bytes, created_at, updated_at FROM projects WHERE LOWER(name) = LOWER($1)",
                )
                .bind(name)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_pg_project).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    "SELECT id, name, display_name, visibility, kind, quota_limit_bytes, created_at, updated_at FROM projects WHERE LOWER(name) = LOWER(?1)",
                )
                .bind(name)
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_project).transpose()
            }
        }
    }

    pub async fn get_by_id(&self, id: Uuid) -> Result<Option<Project>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let row = sqlx::query(
                    "SELECT id, name, display_name, visibility, kind, quota_limit_bytes, created_at, updated_at FROM projects WHERE id = $1",
                )
                .bind(id)
                .fetch_optional(pg)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_pg_project).transpose()
            }
            DbPool::Sqlite(sq) => {
                let row = sqlx::query(
                    "SELECT id, name, display_name, visibility, kind, quota_limit_bytes, created_at, updated_at FROM projects WHERE id = ?1",
                )
                .bind(id.to_string())
                .fetch_optional(&sq.reader)
                .await
                .map_err(db_err)?;
                row.as_ref().map(map_sqlite_project).transpose()
            }
        }
    }

    pub async fn create_or_get(
        &self,
        name: &str,
        display_name: &str,
        visibility: ProjectVisibility,
        kind: ProjectKind,
        quota_limit_bytes: Option<i64>,
    ) -> Result<Project> {
        if let Some(existing) = self.get_by_name(name).await? {
            return Ok(existing);
        }
        let id = new_uuid_v7();
        let now = Utc::now();
        let now_s = format_ts_utc(now);

        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    r#"
                    INSERT INTO projects (id, name, display_name, visibility, kind, quota_limit_bytes, created_at, updated_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $7)
                    ON CONFLICT (name) DO NOTHING
                    "#,
                )
                .bind(id)
                .bind(name)
                .bind(display_name)
                .bind(visibility.as_str())
                .bind(kind.as_str())
                .bind(quota_limit_bytes)
                .bind(now)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    r#"
                    INSERT OR IGNORE INTO projects (id, name, display_name, visibility, kind, quota_limit_bytes, created_at, updated_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
                    "#,
                )
                .bind(id.to_string())
                .bind(name)
                .bind(display_name)
                .bind(visibility.as_str())
                .bind(kind.as_str())
                .bind(quota_limit_bytes)
                .bind(&now_s)
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }

        self.get_by_name(name)
            .await?
            .ok_or_else(|| NeoHubError::Database(format!("failed to create project '{name}'")))
    }

    pub async fn ensure_proxy_project(&self, name: &str) -> Result<Project> {
        self.create_or_get(
            name,
            name,
            ProjectVisibility::Public,
            ProjectKind::Proxy,
            None,
        )
        .await
    }

    pub async fn list_all(&self) -> Result<Vec<Project>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    "SELECT id, name, display_name, visibility, kind, quota_limit_bytes, created_at, updated_at FROM projects ORDER BY name ASC",
                )
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_pg_project).collect()
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    "SELECT id, name, display_name, visibility, kind, quota_limit_bytes, created_at, updated_at FROM projects ORDER BY name ASC",
                )
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_sqlite_project).collect()
            }
        }
    }

    pub async fn used_bytes(&self, project_id: Uuid) -> Result<i64> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let v: i64 = sqlx::query_scalar(
                    "SELECT COALESCE(SUM(total_size_bytes), 0)::BIGINT FROM repositories WHERE project_id = $1",
                )
                .bind(project_id)
                .fetch_one(pg)
                .await
                .map_err(db_err)?;
                Ok(v)
            }
            DbPool::Sqlite(sq) => {
                let v: i64 = sqlx::query_scalar(
                    "SELECT COALESCE(SUM(total_size_bytes), 0) FROM repositories WHERE project_id = ?1",
                )
                .bind(project_id.to_string())
                .fetch_one(&sq.reader)
                .await
                .map_err(db_err)?;
                Ok(v)
            }
        }
    }

    /// Update a project's visibility and bump `updated_at`.
    /// Returns `None` when no project with `project_id` exists.
    pub async fn update_visibility(
        &self,
        project_id: Uuid,
        visibility: ProjectVisibility,
    ) -> Result<Option<Project>> {
        let now = Utc::now();
        let affected = match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query("UPDATE projects SET visibility = $1, updated_at = $2 WHERE id = $3")
                    .bind(visibility.as_str())
                    .bind(now)
                    .bind(project_id)
                    .execute(pg)
                    .await
                    .map_err(db_err)?
                    .rows_affected()
            }
            DbPool::Sqlite(sq) => {
                sqlx::query("UPDATE projects SET visibility = ?1, updated_at = ?2 WHERE id = ?3")
                    .bind(visibility.as_str())
                    .bind(format_ts_utc(now))
                    .bind(project_id.to_string())
                    .execute(&sq.writer)
                    .await
                    .map_err(db_err)?
                    .rows_affected()
            }
        };
        if affected == 0 {
            return Ok(None);
        }
        self.get_by_id(project_id).await
    }

    /// List all repositories belonging to a project, newest-updated first.
    pub async fn list_project_repos(&self, project_id: Uuid) -> Result<Vec<ProjectRepoRow>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    r#"
                    SELECT id, name, repo_type, sync_mode, description, total_size_bytes, is_pinned, is_private, updated_at
                    FROM repositories
                    WHERE project_id = $1
                    ORDER BY updated_at DESC, name ASC
                    "#,
                )
                .bind(project_id)
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_pg_project_repo).collect()
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    r#"
                    SELECT id, name, repo_type, sync_mode, description, total_size_bytes, is_pinned, is_private, updated_at
                    FROM repositories
                    WHERE project_id = ?1
                    ORDER BY updated_at DESC, name ASC
                    "#,
                )
                .bind(project_id.to_string())
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_sqlite_project_repo).collect()
            }
        }
    }

    /// List project members joined with `users` so the caller can distinguish
    /// human users from robot accounts (`is_robot`).
    pub async fn list_members_detailed(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<ProjectMemberDetail>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    r#"
                    SELECT pm.project_id, pm.user_id, u.username, u.is_robot, pm.role, pm.created_at
                    FROM project_members pm
                    JOIN users u ON u.id = pm.user_id
                    WHERE pm.project_id = $1
                    ORDER BY pm.created_at ASC, u.username ASC
                    "#,
                )
                .bind(project_id)
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_pg_member_detail).collect()
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    r#"
                    SELECT pm.project_id, pm.user_id, u.username, u.is_robot, pm.role, pm.created_at
                    FROM project_members pm
                    JOIN users u ON u.id = pm.user_id
                    WHERE pm.project_id = ?1
                    ORDER BY pm.created_at ASC, u.username ASC
                    "#,
                )
                .bind(project_id.to_string())
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter().map(map_sqlite_member_detail).collect()
            }
        }
    }

    pub async fn upsert_member(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        role: ProjectRole,
    ) -> Result<()> {
        let now = Utc::now();
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query(
                    r#"
                    INSERT INTO project_members (project_id, user_id, role, created_at)
                    VALUES ($1, $2, $3, $4)
                    ON CONFLICT (project_id, user_id) DO UPDATE SET role = EXCLUDED.role
                    "#,
                )
                .bind(project_id)
                .bind(user_id)
                .bind(role.as_str())
                .bind(now)
                .execute(pg)
                .await
                .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query(
                    r#"
                    INSERT INTO project_members (project_id, user_id, role, created_at)
                    VALUES (?1, ?2, ?3, ?4)
                    ON CONFLICT (project_id, user_id) DO UPDATE SET role = excluded.role
                    "#,
                )
                .bind(project_id.to_string())
                .bind(user_id.to_string())
                .bind(role.as_str())
                .bind(format_ts_utc(now))
                .execute(&sq.writer)
                .await
                .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn remove_member(&self, project_id: Uuid, user_id: Uuid) -> Result<()> {
        match self.0 {
            DbPool::Postgres(pg) => {
                sqlx::query("DELETE FROM project_members WHERE project_id = $1 AND user_id = $2")
                    .bind(project_id)
                    .bind(user_id)
                    .execute(pg)
                    .await
                    .map_err(db_err)?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query("DELETE FROM project_members WHERE project_id = ?1 AND user_id = ?2")
                    .bind(project_id.to_string())
                    .bind(user_id.to_string())
                    .execute(&sq.writer)
                    .await
                    .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn get_member_role(
        &self,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<Option<ProjectRole>> {
        let role_s: Option<String> = match self.0 {
            DbPool::Postgres(pg) => sqlx::query_scalar(
                "SELECT role FROM project_members WHERE project_id = $1 AND user_id = $2",
            )
            .bind(project_id)
            .bind(user_id)
            .fetch_optional(pg)
            .await
            .map_err(db_err)?,
            DbPool::Sqlite(sq) => sqlx::query_scalar(
                "SELECT role FROM project_members WHERE project_id = ?1 AND user_id = ?2",
            )
            .bind(project_id.to_string())
            .bind(user_id.to_string())
            .fetch_optional(&sq.reader)
            .await
            .map_err(db_err)?,
        };
        role_s
            .as_deref()
            .map(|s| ProjectRole::from_str(s).map_err(NeoHubError::Database))
            .transpose()
    }

    pub async fn list_members(&self, project_id: Uuid) -> Result<Vec<ProjectMember>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    r#"
                    SELECT pm.project_id, pm.user_id, u.username, pm.role, pm.created_at
                    FROM project_members pm
                    JOIN users u ON u.id = pm.user_id
                    WHERE pm.project_id = $1
                    ORDER BY pm.created_at ASC
                    "#,
                )
                .bind(project_id)
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                rows.iter()
                    .map(|r| {
                        let role_s: String = r.get("role");
                        Ok(ProjectMember {
                            project_id: r.get("project_id"),
                            user_id: r.get("user_id"),
                            username: r.get("username"),
                            role: ProjectRole::from_str(&role_s).map_err(NeoHubError::Database)?,
                            created_at: r.get("created_at"),
                        })
                    })
                    .collect()
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    r#"
                    SELECT pm.project_id, pm.user_id, u.username, pm.role, pm.created_at
                    FROM project_members pm
                    JOIN users u ON u.id = pm.user_id
                    WHERE pm.project_id = ?1
                    ORDER BY pm.created_at ASC
                    "#,
                )
                .bind(project_id.to_string())
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter()
                    .map(|r| {
                        let pid: String = r.get("project_id");
                        let uid: String = r.get("user_id");
                        let role_s: String = r.get("role");
                        let created_s: String = r.get("created_at");
                        Ok(ProjectMember {
                            project_id: parse_uuid(&pid)?,
                            user_id: parse_uuid(&uid)?,
                            username: r.get("username"),
                            role: ProjectRole::from_str(&role_s).map_err(NeoHubError::Database)?,
                            created_at: parse_ts(&created_s)?,
                        })
                    })
                    .collect()
            }
        }
    }

    pub async fn list_user_projects(&self, user_id: Uuid) -> Result<Vec<(Project, ProjectRole)>> {
        match self.0 {
            DbPool::Postgres(pg) => {
                let rows = sqlx::query(
                    r#"
                    SELECT p.id, p.name, p.display_name, p.visibility, p.kind, p.quota_limit_bytes, p.created_at, p.updated_at, pm.role
                    FROM projects p
                    JOIN project_members pm ON pm.project_id = p.id
                    WHERE pm.user_id = $1
                    ORDER BY p.name ASC
                    "#,
                )
                .bind(user_id)
                .fetch_all(pg)
                .await
                .map_err(db_err)?;
                rows.iter()
                    .map(|r| {
                        let role_s: String = r.get("role");
                        Ok((
                            map_pg_project(r)?,
                            ProjectRole::from_str(&role_s).map_err(NeoHubError::Database)?,
                        ))
                    })
                    .collect()
            }
            DbPool::Sqlite(sq) => {
                let rows = sqlx::query(
                    r#"
                    SELECT p.id, p.name, p.display_name, p.visibility, p.kind, p.quota_limit_bytes, p.created_at, p.updated_at, pm.role
                    FROM projects p
                    JOIN project_members pm ON pm.project_id = p.id
                    WHERE pm.user_id = ?1
                    ORDER BY p.name ASC
                    "#,
                )
                .bind(user_id.to_string())
                .fetch_all(&sq.reader)
                .await
                .map_err(db_err)?;
                rows.iter()
                    .map(|r| {
                        let role_s: String = r.get("role");
                        Ok((
                            map_sqlite_project(r)?,
                            ProjectRole::from_str(&role_s).map_err(NeoHubError::Database)?,
                        ))
                    })
                    .collect()
            }
        }
    }
}

fn map_pg_project(row: &sqlx::postgres::PgRow) -> Result<Project> {
    let vis_s: String = row.get("visibility");
    let kind_s: String = row.get("kind");
    Ok(Project {
        id: row.get("id"),
        name: row.get("name"),
        display_name: row.get("display_name"),
        visibility: ProjectVisibility::from_str(&vis_s).map_err(NeoHubError::Database)?,
        kind: ProjectKind::from_str(&kind_s).map_err(NeoHubError::Database)?,
        quota_limit_bytes: row.get("quota_limit_bytes"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    })
}

fn map_sqlite_project(row: &sqlx::sqlite::SqliteRow) -> Result<Project> {
    let id_s: String = row.get("id");
    let vis_s: String = row.get("visibility");
    let kind_s: String = row.get("kind");
    let created_s: String = row.get("created_at");
    let updated_s: String = row.get("updated_at");
    Ok(Project {
        id: parse_uuid(&id_s)?,
        name: row.get("name"),
        display_name: row.get("display_name"),
        visibility: ProjectVisibility::from_str(&vis_s).map_err(NeoHubError::Database)?,
        kind: ProjectKind::from_str(&kind_s).map_err(NeoHubError::Database)?,
        quota_limit_bytes: row.get("quota_limit_bytes"),
        created_at: parse_ts(&created_s)?,
        updated_at: parse_ts(&updated_s)?,
    })
}

fn map_pg_project_repo(row: &sqlx::postgres::PgRow) -> Result<ProjectRepoRow> {
    let type_s: String = row.get("repo_type");
    let sync_s: String = row.get("sync_mode");
    Ok(ProjectRepoRow {
        id: row.get("id"),
        name: row.get("name"),
        repo_type: RepoKind::from_str(&type_s).map_err(NeoHubError::Database)?,
        sync_mode: SyncMode::from_str(&sync_s).map_err(NeoHubError::Database)?,
        description: row.get("description"),
        total_size_bytes: row.get("total_size_bytes"),
        is_pinned: row.get("is_pinned"),
        is_private: row.get("is_private"),
        updated_at: row.get("updated_at"),
    })
}

fn map_sqlite_project_repo(row: &sqlx::sqlite::SqliteRow) -> Result<ProjectRepoRow> {
    let id_s: String = row.get("id");
    let type_s: String = row.get("repo_type");
    let sync_s: String = row.get("sync_mode");
    let is_pinned: i64 = row.get("is_pinned");
    let is_private: i64 = row.get("is_private");
    let updated_s: String = row.get("updated_at");
    Ok(ProjectRepoRow {
        id: parse_uuid(&id_s)?,
        name: row.get("name"),
        repo_type: RepoKind::from_str(&type_s).map_err(NeoHubError::Database)?,
        sync_mode: SyncMode::from_str(&sync_s).map_err(NeoHubError::Database)?,
        description: row.get("description"),
        total_size_bytes: row.get("total_size_bytes"),
        is_pinned: is_pinned != 0,
        is_private: is_private != 0,
        updated_at: parse_ts(&updated_s)?,
    })
}

fn map_pg_member_detail(row: &sqlx::postgres::PgRow) -> Result<ProjectMemberDetail> {
    let role_s: String = row.get("role");
    Ok(ProjectMemberDetail {
        project_id: row.get("project_id"),
        user_id: row.get("user_id"),
        username: row.get("username"),
        role: ProjectRole::from_str(&role_s).map_err(NeoHubError::Database)?,
        is_robot: row.get("is_robot"),
        created_at: row.get("created_at"),
    })
}

fn map_sqlite_member_detail(row: &sqlx::sqlite::SqliteRow) -> Result<ProjectMemberDetail> {
    let pid: String = row.get("project_id");
    let uid: String = row.get("user_id");
    let role_s: String = row.get("role");
    let created_s: String = row.get("created_at");
    let is_robot: i64 = row.get("is_robot");
    Ok(ProjectMemberDetail {
        project_id: parse_uuid(&pid)?,
        user_id: parse_uuid(&uid)?,
        username: row.get("username"),
        role: ProjectRole::from_str(&role_s).map_err(NeoHubError::Database)?,
        is_robot: is_robot != 0,
        created_at: parse_ts(&created_s)?,
    })
}
