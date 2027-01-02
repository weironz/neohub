//! Project detail / settings / member management REST API.
//!
//! Merged into `admin_api::admin_router` through [`routes`]. Every handler is
//! guarded by `require_admin_or_session` (system-admin bearer token or admin
//! browser session cookie) and returns the standard `{"error": ...}` JSON on
//! failure via `hf_error_response`.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use neohub_db::repos::audit::NewAuditEvent;
use neohub_db::repos::projects::{ProjectMemberDetail, ProjectRepoRow};
use neohub_hf_api::{hf_error_response, HfAppState};
use neohub_types::{NeoHubError, Project, ProjectRole, ProjectVisibility};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::str::FromStr;
use uuid::Uuid;

// ── DTOs ──

/// Repository row exposed by the project detail / repo listing endpoints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectRepoDto {
    pub id: Uuid,
    pub name: String,
    /// `"model" | "dataset" | "space"`
    pub repo_type: String,
    pub sync_mode: String,
    pub description: Option<String>,
    pub total_size_bytes: i64,
    pub is_pinned: bool,
    pub is_private: bool,
    pub updated_at: DateTime<Utc>,
}

/// Project member row exposed by the member management endpoints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectMemberDto {
    pub user_id: Uuid,
    /// Never empty: falls back to the user id when the username row is missing.
    pub username: String,
    pub role: ProjectRole,
    /// `"user" | "robot"`
    pub member_type: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectStatsDto {
    pub repo_count: usize,
    pub member_count: usize,
    pub used_bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectDetailDto {
    pub project: Project,
    pub stats: ProjectStatsDto,
    pub repos: Vec<ProjectRepoDto>,
}

// ── Requests ──

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateProjectRequest {
    pub visibility: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AddMemberRequest {
    pub username: String,
    pub role: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateMemberRequest {
    pub role: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BatchRemoveRequest {
    #[serde(default)]
    pub user_ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct RepoListQuery {
    #[serde(default)]
    search: Option<String>,
}

// ── Pure helpers (unit-tested) ──

fn parse_role(raw: &str) -> Result<ProjectRole, NeoHubError> {
    let norm = raw.trim().to_ascii_lowercase();
    ProjectRole::from_str(&norm).map_err(|_| {
        NeoHubError::BadRequest(format!(
            "invalid project role '{raw}': expected one of owner, admin, maintainer, developer, viewer, guest"
        ))
    })
}

fn parse_visibility(raw: &str) -> Result<ProjectVisibility, NeoHubError> {
    let norm = raw.trim().to_ascii_lowercase();
    ProjectVisibility::from_str(&norm).map_err(|_| {
        NeoHubError::BadRequest(format!(
            "invalid visibility '{raw}': expected public or private"
        ))
    })
}

fn parse_user_id(raw: &str) -> Result<Uuid, NeoHubError> {
    Uuid::parse_str(raw.trim())
        .map_err(|_| NeoHubError::BadRequest(format!("invalid user_id '{raw}'")))
}

/// Parse every id (any invalid id fails the whole request with 400), then
/// deduplicate while preserving the caller's order.
fn dedupe_user_ids(raw_ids: &[String]) -> Result<Vec<Uuid>, NeoHubError> {
    let mut out = Vec::with_capacity(raw_ids.len());
    for raw in raw_ids {
        let id = parse_user_id(raw)?;
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}

/// Case-insensitive substring filter over repository names.
fn filter_repo_rows<'a>(rows: &'a [ProjectRepoRow], search: &str) -> Vec<&'a ProjectRepoRow> {
    let q = search.trim().to_lowercase();
    rows.iter()
        .filter(|r| q.is_empty() || r.name.to_lowercase().contains(&q))
        .collect()
}

fn display_username(username: Option<&str>, user_id: Uuid) -> String {
    match username.map(str::trim) {
        Some(u) if !u.is_empty() => u.to_string(),
        _ => user_id.to_string(),
    }
}

fn member_type_of(is_robot: bool) -> &'static str {
    if is_robot {
        "robot"
    } else {
        "user"
    }
}

impl From<&ProjectRepoRow> for ProjectRepoDto {
    fn from(r: &ProjectRepoRow) -> Self {
        Self {
            id: r.id,
            name: r.name.clone(),
            repo_type: r.repo_type.as_db_str().to_string(),
            sync_mode: r.sync_mode.as_str().to_string(),
            description: r.description.clone(),
            total_size_bytes: r.total_size_bytes,
            is_pinned: r.is_pinned,
            is_private: r.is_private,
            updated_at: r.updated_at,
        }
    }
}

impl From<&ProjectMemberDetail> for ProjectMemberDto {
    fn from(m: &ProjectMemberDetail) -> Self {
        Self {
            user_id: m.user_id,
            username: display_username(m.username.as_deref(), m.user_id),
            role: m.role,
            member_type: member_type_of(m.is_robot).to_string(),
            created_at: m.created_at,
        }
    }
}

// ── Shared handler helpers ──

async fn load_project(state: &HfAppState, name: &str) -> neohub_types::Result<Project> {
    state
        .db
        .projects()
        .get_by_name(name)
        .await?
        .ok_or_else(|| NeoHubError::NotFound(format!("project '{name}' not found")))
}

async fn record_audit(
    state: &HfAppState,
    actor: &crate::api_auth::ApiActor,
    action: &str,
    project_name: &str,
    detail: serde_json::Value,
) {
    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            actor_user_id: actor.user_id,
            action: action.to_string(),
            project_name: Some(project_name.to_string()),
            status_code: 200,
            detail,
            ..Default::default()
        })
        .await;
}

async fn member_dto_for(
    state: &HfAppState,
    project_id: Uuid,
    user_id: Uuid,
) -> neohub_types::Result<ProjectMemberDto> {
    let rows = state
        .db
        .projects()
        .list_members_detailed(project_id)
        .await?;
    rows.iter()
        .find(|m| m.user_id == user_id)
        .map(ProjectMemberDto::from)
        .ok_or_else(|| NeoHubError::NotFound(format!("member '{user_id}' not found in project")))
}

// ── Inner handlers (return typed errors) ──

async fn get_project_inner(state: &HfAppState, name: &str) -> neohub_types::Result<Response> {
    let project = load_project(state, name).await?;
    let repo_rows = state.db.projects().list_project_repos(project.id).await?;
    let member_rows = state
        .db
        .projects()
        .list_members_detailed(project.id)
        .await?;
    let used_bytes = state.db.projects().used_bytes(project.id).await?;
    let repos: Vec<ProjectRepoDto> = repo_rows.iter().map(ProjectRepoDto::from).collect();
    let stats = ProjectStatsDto {
        repo_count: repos.len(),
        member_count: member_rows.len(),
        used_bytes,
    };
    Ok(Json(ProjectDetailDto {
        project,
        stats,
        repos,
    })
    .into_response())
}

async fn update_project_inner(
    state: &HfAppState,
    actor: &crate::api_auth::ApiActor,
    name: &str,
    req: UpdateProjectRequest,
) -> neohub_types::Result<Response> {
    let visibility = parse_visibility(&req.visibility)?;
    let project = load_project(state, name).await?;
    let old = project.visibility;
    let updated = state
        .db
        .projects()
        .update_visibility(project.id, visibility)
        .await?
        .ok_or_else(|| NeoHubError::NotFound(format!("project '{name}' not found")))?;
    record_audit(
        state,
        actor,
        "project.visibility.update",
        &updated.name,
        serde_json::json!({ "from": old.as_str(), "to": visibility.as_str() }),
    )
    .await;
    Ok(Json(updated).into_response())
}

async fn list_repos_inner(
    state: &HfAppState,
    name: &str,
    search: Option<&str>,
) -> neohub_types::Result<Response> {
    let project = load_project(state, name).await?;
    let rows = state.db.projects().list_project_repos(project.id).await?;
    let dtos: Vec<ProjectRepoDto> = filter_repo_rows(&rows, search.unwrap_or(""))
        .into_iter()
        .map(ProjectRepoDto::from)
        .collect();
    Ok(Json(dtos).into_response())
}

async fn list_members_inner(state: &HfAppState, name: &str) -> neohub_types::Result<Response> {
    let project = load_project(state, name).await?;
    let rows = state
        .db
        .projects()
        .list_members_detailed(project.id)
        .await?;
    let dtos: Vec<ProjectMemberDto> = rows.iter().map(ProjectMemberDto::from).collect();
    Ok(Json(dtos).into_response())
}

async fn add_member_inner(
    state: &HfAppState,
    actor: &crate::api_auth::ApiActor,
    name: &str,
    req: AddMemberRequest,
) -> neohub_types::Result<Response> {
    let project = load_project(state, name).await?;
    let username = req.username.trim();
    if username.is_empty() {
        return Err(NeoHubError::BadRequest(
            "username cannot be empty".to_string(),
        ));
    }
    let role = parse_role(&req.role)?;
    let user = state
        .db
        .auth()
        .get_user_by_username(username)
        .await?
        .ok_or_else(|| NeoHubError::NotFound(format!("user '{username}' not found")))?;
    if !user.is_active {
        return Err(NeoHubError::BadRequest(format!(
            "user '{username}' is not active"
        )));
    }
    state
        .db
        .projects()
        .upsert_member(project.id, user.id, role)
        .await?;
    record_audit(
        state,
        actor,
        "project.member.add",
        &project.name,
        serde_json::json!({
            "user_id": user.id,
            "username": user.username,
            "role": role.as_str(),
        }),
    )
    .await;
    let dto = member_dto_for(state, project.id, user.id).await?;
    Ok((StatusCode::CREATED, Json(dto)).into_response())
}

async fn update_member_inner(
    state: &HfAppState,
    actor: &crate::api_auth::ApiActor,
    name: &str,
    user_id_raw: &str,
    req: UpdateMemberRequest,
) -> neohub_types::Result<Response> {
    let user_id = parse_user_id(user_id_raw)?;
    let role = parse_role(&req.role)?;
    let project = load_project(state, name).await?;
    let old_role = state
        .db
        .projects()
        .get_member_role(project.id, user_id)
        .await?
        .ok_or_else(|| {
            NeoHubError::NotFound(format!(
                "member '{user_id}' not found in project '{}'",
                project.name
            ))
        })?;
    if old_role != role {
        state
            .db
            .projects()
            .upsert_member(project.id, user_id, role)
            .await?;
    }
    record_audit(
        state,
        actor,
        "project.member.update",
        &project.name,
        serde_json::json!({
            "user_id": user_id,
            "from": old_role.as_str(),
            "to": role.as_str(),
        }),
    )
    .await;
    let dto = member_dto_for(state, project.id, user_id).await?;
    Ok(Json(dto).into_response())
}

async fn remove_member_inner(
    state: &HfAppState,
    actor: &crate::api_auth::ApiActor,
    name: &str,
    user_id_raw: &str,
) -> neohub_types::Result<Response> {
    let user_id = parse_user_id(user_id_raw)?;
    let project = load_project(state, name).await?;
    let role = state
        .db
        .projects()
        .get_member_role(project.id, user_id)
        .await?
        .ok_or_else(|| {
            NeoHubError::NotFound(format!(
                "member '{user_id}' not found in project '{}'",
                project.name
            ))
        })?;
    state
        .db
        .projects()
        .remove_member(project.id, user_id)
        .await?;
    record_audit(
        state,
        actor,
        "project.member.remove",
        &project.name,
        serde_json::json!({ "user_id": user_id, "role": role.as_str() }),
    )
    .await;
    Ok(Json(serde_json::json!({ "removed": true })).into_response())
}

async fn batch_remove_inner(
    state: &HfAppState,
    actor: &crate::api_auth::ApiActor,
    name: &str,
    req: BatchRemoveRequest,
) -> neohub_types::Result<Response> {
    let user_ids = dedupe_user_ids(&req.user_ids)?;
    let project = load_project(state, name).await?;
    let existing: HashSet<Uuid> = state
        .db
        .projects()
        .list_members_detailed(project.id)
        .await?
        .into_iter()
        .map(|m| m.user_id)
        .collect();
    let mut removed = 0usize;
    for user_id in user_ids {
        if !existing.contains(&user_id) {
            continue;
        }
        state
            .db
            .projects()
            .remove_member(project.id, user_id)
            .await?;
        removed += 1;
        record_audit(
            state,
            actor,
            "project.member.remove",
            &project.name,
            serde_json::json!({ "user_id": user_id, "batch": true }),
        )
        .await;
    }
    Ok(Json(serde_json::json!({ "removed": removed })).into_response())
}

// ── Axum handlers (guard auth, map errors) ──

async fn handle_get_project(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Response {
    if let Err(r) = crate::api_auth::require_admin_or_session(&state, &headers).await {
        return r;
    }
    match get_project_inner(&state, &name).await {
        Ok(resp) => resp,
        Err(e) => hf_error_response(e),
    }
}

async fn handle_update_project(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<UpdateProjectRequest>,
) -> Response {
    let actor = match crate::api_auth::require_admin_or_session(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    match update_project_inner(&state, &actor, &name, req).await {
        Ok(resp) => resp,
        Err(e) => hf_error_response(e),
    }
}

async fn handle_list_project_repos(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Query(query): Query<RepoListQuery>,
) -> Response {
    if let Err(r) = crate::api_auth::require_admin_or_session(&state, &headers).await {
        return r;
    }
    match list_repos_inner(&state, &name, query.search.as_deref()).await {
        Ok(resp) => resp,
        Err(e) => hf_error_response(e),
    }
}

async fn handle_list_project_members(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Response {
    if let Err(r) = crate::api_auth::require_admin_or_session(&state, &headers).await {
        return r;
    }
    match list_members_inner(&state, &name).await {
        Ok(resp) => resp,
        Err(e) => hf_error_response(e),
    }
}

async fn handle_add_project_member(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<AddMemberRequest>,
) -> Response {
    let actor = match crate::api_auth::require_admin_or_session(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    match add_member_inner(&state, &actor, &name, req).await {
        Ok(resp) => resp,
        Err(e) => hf_error_response(e),
    }
}

async fn handle_update_project_member(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((name, user_id)): Path<(String, String)>,
    Json(req): Json<UpdateMemberRequest>,
) -> Response {
    let actor = match crate::api_auth::require_admin_or_session(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    match update_member_inner(&state, &actor, &name, &user_id, req).await {
        Ok(resp) => resp,
        Err(e) => hf_error_response(e),
    }
}

async fn handle_remove_project_member(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((name, user_id)): Path<(String, String)>,
) -> Response {
    let actor = match crate::api_auth::require_admin_or_session(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    match remove_member_inner(&state, &actor, &name, &user_id).await {
        Ok(resp) => resp,
        Err(e) => hf_error_response(e),
    }
}

async fn handle_batch_remove_members(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<BatchRemoveRequest>,
) -> Response {
    let actor = match crate::api_auth::require_admin_or_session(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    match batch_remove_inner(&state, &actor, &name, req).await {
        Ok(resp) => resp,
        Err(e) => hf_error_response(e),
    }
}

pub(crate) fn routes() -> Router<HfAppState> {
    Router::new()
        .route(
            "/api/v1/admin/projects/{name}",
            get(handle_get_project).put(handle_update_project),
        )
        .route(
            "/api/v1/admin/projects/{name}/repos",
            get(handle_list_project_repos),
        )
        .route(
            "/api/v1/admin/projects/{name}/members",
            get(handle_list_project_members).post(handle_add_project_member),
        )
        .route(
            "/api/v1/admin/projects/{name}/members/batch-remove",
            post(handle_batch_remove_members),
        )
        .route(
            "/api/v1/admin/projects/{name}/members/{user_id}",
            put(handle_update_project_member).delete(handle_remove_project_member),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use neohub_db::{AccessTracker, Database};
    use neohub_storage::CasStore;
    use neohub_types::{NeoHubConfig, ProjectKind, RepoKind, SyncMode};
    use std::sync::Arc;
    use std::time::Duration;
    use tower::ServiceExt;

    // ── pure logic tests ──

    fn ts(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(secs, 0).expect("valid timestamp")
    }

    fn repo_row(name: &str, repo_type: RepoKind, updated: i64) -> ProjectRepoRow {
        ProjectRepoRow {
            id: Uuid::now_v7(),
            name: name.to_string(),
            repo_type,
            sync_mode: SyncMode::Hosted,
            description: Some(format!("{name} description")),
            total_size_bytes: 1024,
            is_pinned: false,
            is_private: true,
            updated_at: ts(updated),
        }
    }

    fn member_detail(
        username: Option<&str>,
        role: ProjectRole,
        is_robot: bool,
    ) -> ProjectMemberDetail {
        ProjectMemberDetail {
            project_id: Uuid::nil(),
            user_id: Uuid::from_u128(0x1234),
            username: username.map(str::to_string),
            role,
            is_robot,
            created_at: ts(1_700_000_000),
        }
    }

    #[test]
    fn parse_role_accepts_all_roles_and_normalizes() {
        assert_eq!(parse_role("owner").unwrap(), ProjectRole::Owner);
        assert_eq!(parse_role(" Admin ").unwrap(), ProjectRole::Admin);
        assert_eq!(parse_role("MAINTAINER").unwrap(), ProjectRole::Maintainer);
        assert_eq!(parse_role("developer").unwrap(), ProjectRole::Developer);
        assert_eq!(parse_role("viewer").unwrap(), ProjectRole::Viewer);
        assert_eq!(parse_role("guest").unwrap(), ProjectRole::Guest);
    }

    #[test]
    fn parse_role_rejects_unknown_and_empty() {
        for bad in ["", "  ", "superadmin", "write", "developer2"] {
            let err = parse_role(bad).unwrap_err();
            assert!(
                matches!(err, NeoHubError::BadRequest(_)),
                "role '{bad}' should be 400"
            );
        }
    }

    #[test]
    fn parse_visibility_accepts_public_private_and_rejects_others() {
        assert_eq!(
            parse_visibility("public").unwrap(),
            ProjectVisibility::Public
        );
        assert_eq!(
            parse_visibility(" Private ").unwrap(),
            ProjectVisibility::Private
        );
        assert_eq!(
            parse_visibility("PUBLIC").unwrap(),
            ProjectVisibility::Public
        );
        for bad in ["", "internal", "hidden"] {
            assert!(
                matches!(
                    parse_visibility(bad).unwrap_err(),
                    NeoHubError::BadRequest(_)
                ),
                "visibility '{bad}' should be 400"
            );
        }
    }

    #[test]
    fn parse_user_id_and_dedupe_preserve_order() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let valid = parse_user_id(&a.to_string()).unwrap();
        assert_eq!(valid, a);
        assert!(matches!(
            parse_user_id("not-a-uuid").unwrap_err(),
            NeoHubError::BadRequest(_)
        ));

        let raw = vec![b.to_string(), a.to_string(), b.to_string()];
        let ids = dedupe_user_ids(&raw).unwrap();
        assert_eq!(ids, vec![b, a]);

        let with_bad = vec![a.to_string(), "oops".to_string()];
        assert!(matches!(
            dedupe_user_ids(&with_bad).unwrap_err(),
            NeoHubError::BadRequest(_)
        ));

        assert!(dedupe_user_ids(&[]).unwrap().is_empty());
    }

    #[test]
    fn filter_repo_rows_matches_name_case_insensitively() {
        let rows = vec![
            repo_row("Llama-3-8B", RepoKind::Model, 10),
            repo_row("imagenet-1k", RepoKind::Dataset, 20),
            repo_row("whisper", RepoKind::Model, 30),
        ];
        assert_eq!(filter_repo_rows(&rows, "").len(), 3);
        assert_eq!(filter_repo_rows(&rows, "  ").len(), 3);
        let hit = filter_repo_rows(&rows, "LLAMA");
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].name, "Llama-3-8B");
        assert_eq!(filter_repo_rows(&rows, "image").len(), 1);
        assert!(filter_repo_rows(&rows, "missing").is_empty());
        // Search matches name only, not description.
        assert!(filter_repo_rows(&rows, "description").is_empty());
    }

    #[test]
    fn member_dto_maps_robot_type_and_falls_back_to_user_id() {
        let robot = member_detail(Some("ci-bot"), ProjectRole::Admin, true);
        let dto = ProjectMemberDto::from(&robot);
        assert_eq!(dto.username, "ci-bot");
        assert_eq!(dto.member_type, "robot");
        assert_eq!(dto.role, ProjectRole::Admin);

        let anon = member_detail(None, ProjectRole::Viewer, false);
        let dto = ProjectMemberDto::from(&anon);
        assert_eq!(dto.username, anon.user_id.to_string());
        assert!(!dto.username.is_empty());
        assert_eq!(dto.member_type, "user");

        let blank = member_detail(Some("   "), ProjectRole::Guest, false);
        let dto = ProjectMemberDto::from(&blank);
        assert_eq!(dto.username, blank.user_id.to_string());
    }

    #[test]
    fn repo_dto_maps_kind_and_sync_mode_strings() {
        let row = repo_row("my-model", RepoKind::Dataset, 1_700_000_100);
        let dto = ProjectRepoDto::from(&row);
        assert_eq!(dto.repo_type, "dataset");
        assert_eq!(dto.sync_mode, "hosted");
        assert_eq!(dto.total_size_bytes, 1024);
        assert!(dto.is_private);
        assert!(!dto.is_pinned);
        assert_eq!(dto.description.as_deref(), Some("my-model description"));
    }

    #[test]
    fn dto_json_shape_is_stable() {
        let member = member_detail(Some("alice"), ProjectRole::Developer, false);
        let v = serde_json::to_value(ProjectMemberDto::from(&member)).unwrap();
        let obj = v.as_object().expect("member object");
        for key in ["user_id", "username", "role", "member_type", "created_at"] {
            assert!(obj.contains_key(key), "missing member key {key}");
        }
        assert_eq!(v["role"], "developer");
        assert_eq!(v["member_type"], "user");
        assert_eq!(v["username"], "alice");

        let row = repo_row("m", RepoKind::Model, 42);
        let rv = serde_json::to_value(ProjectRepoDto::from(&row)).unwrap();
        let robj = rv.as_object().expect("repo object");
        for key in [
            "id",
            "name",
            "repo_type",
            "sync_mode",
            "description",
            "total_size_bytes",
            "is_pinned",
            "is_private",
            "updated_at",
        ] {
            assert!(robj.contains_key(key), "missing repo key {key}");
        }
        assert_eq!(rv["repo_type"], "model");
    }

    // ── HTTP integration tests (SQLite + admin bearer token) ──

    async fn test_state() -> (HfAppState, tempfile::TempDir) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut cfg = NeoHubConfig::default();
        cfg.auth.admin_token = Some("nh_admin_project_test".into());
        cfg.database.url = format!("sqlite://{}/meta.db?mode=rwc", tmp.path().display());
        cfg.storage.backend = "fs".into();
        cfg.storage.fs_root = tmp.path().join("cas").display().to_string();

        let db = Database::connect_and_migrate(&cfg.database.url, 4, 2)
            .await
            .expect("db");
        let cas = CasStore::from_config(&cfg.storage).expect("cas");
        let tracker = AccessTracker::spawn(db.clone(), Duration::from_secs(60));
        let state = HfAppState::new(Arc::new(cfg), db, cas, tracker);
        (state, tmp)
    }

    async fn send(
        state: &HfAppState,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
        with_auth: bool,
    ) -> (StatusCode, serde_json::Value) {
        let app = crate::admin_api::admin_router(state.clone());
        let mut builder = Request::builder().method(method).uri(path);
        if with_auth {
            builder = builder.header("authorization", "Bearer nh_admin_project_test");
        }
        let req = match body {
            Some(b) => builder
                .header("content-type", "application/json")
                .body(Body::from(b.to_string()))
                .expect("request body"),
            None => builder.body(Body::empty()).expect("request body"),
        };
        let resp = app.oneshot(req).await.expect("response");
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("body bytes");
        let json = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
        };
        (status, json)
    }

    async fn seed_project(state: &HfAppState) -> Project {
        state
            .db
            .projects()
            .create_or_get(
                "team-alpha",
                "Team Alpha",
                ProjectVisibility::Private,
                ProjectKind::Hosted,
                Some(1024 * 1024),
            )
            .await
            .expect("create project")
    }

    #[tokio::test]
    async fn project_endpoints_require_admin_auth() {
        let (state, _tmp) = test_state().await;
        let (status, _) = send(
            &state,
            "GET",
            "/api/v1/admin/projects/team-alpha",
            None,
            false,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = send(
            &state,
            "GET",
            "/api/v1/admin/projects/team-alpha/members",
            None,
            false,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = send(
            &state,
            "PUT",
            "/api/v1/admin/projects/team-alpha",
            Some(serde_json::json!({ "visibility": "public" })),
            false,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn project_detail_repos_and_visibility_flow() {
        let (state, _tmp) = test_state().await;
        let project = seed_project(&state).await;

        state
            .db
            .repos()
            .create_or_get(
                project.id,
                "llama-3-8b",
                RepoKind::Model,
                SyncMode::Hosted,
                None,
                None,
                false,
            )
            .await
            .expect("seed model repo");
        state
            .db
            .repos()
            .create_or_get(
                project.id,
                "imagenet-1k",
                RepoKind::Dataset,
                SyncMode::ProxyCache,
                None,
                None,
                false,
            )
            .await
            .expect("seed dataset repo");

        // Missing project -> 404
        let (status, body) = send(&state, "GET", "/api/v1/admin/projects/nope", None, true).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "missing project: {body}");

        // Detail: project + stats + repos
        let (status, detail) = send(
            &state,
            "GET",
            "/api/v1/admin/projects/team-alpha",
            None,
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "detail: {detail}");
        assert_eq!(detail["project"]["name"], "team-alpha");
        assert_eq!(detail["project"]["visibility"], "private");
        assert_eq!(detail["project"]["kind"], "hosted");
        assert_eq!(detail["stats"]["repo_count"], 2);
        assert_eq!(detail["stats"]["member_count"], 0);
        assert_eq!(detail["stats"]["used_bytes"], 0);
        let repos = detail["repos"].as_array().expect("repos array");
        assert_eq!(repos.len(), 2);
        let names: Vec<&str> = repos.iter().filter_map(|r| r["name"].as_str()).collect();
        assert!(names.contains(&"llama-3-8b"));
        assert!(names.contains(&"imagenet-1k"));
        for r in repos {
            for key in ["id", "name", "repo_type", "sync_mode", "total_size_bytes"] {
                assert!(r.get(key).is_some(), "repo missing {key}: {r}");
            }
        }

        // Repo list with search filter
        let (status, filtered) = send(
            &state,
            "GET",
            "/api/v1/admin/projects/team-alpha/repos?search=LLAMA",
            None,
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let arr = filtered.as_array().expect("filtered repos");
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["name"], "llama-3-8b");
        assert_eq!(arr[0]["repo_type"], "model");
        assert_eq!(arr[0]["sync_mode"], "hosted");

        let (status, none) = send(
            &state,
            "GET",
            "/api/v1/admin/projects/team-alpha/repos?search=nomatch",
            None,
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(none.as_array().expect("empty repos").len(), 0);

        // Update visibility
        let (status, updated) = send(
            &state,
            "PUT",
            "/api/v1/admin/projects/team-alpha",
            Some(serde_json::json!({ "visibility": "public" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "update visibility: {updated}");
        assert_eq!(updated["visibility"], "public");
        assert_eq!(updated["name"], "team-alpha");

        let (status, detail) = send(
            &state,
            "GET",
            "/api/v1/admin/projects/team-alpha",
            None,
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["project"]["visibility"], "public");

        // Invalid visibility -> 400
        let (status, _) = send(
            &state,
            "PUT",
            "/api/v1/admin/projects/team-alpha",
            Some(serde_json::json!({ "visibility": "internal" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Missing project on update -> 404
        let (status, _) = send(
            &state,
            "PUT",
            "/api/v1/admin/projects/nope",
            Some(serde_json::json!({ "visibility": "public" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn project_members_crud_and_batch_remove_flow() {
        let (state, _tmp) = test_state().await;
        let _project = seed_project(&state).await;

        let alice = state
            .db
            .auth()
            .create_user("alice", None, "!disabled-test", false)
            .await
            .expect("alice");
        let bob = state
            .db
            .auth()
            .create_user("bob", None, "!disabled-test", false)
            .await
            .expect("bob");
        let ci_bot = state
            .db
            .auth()
            .create_robot("ci-bot", Some("CI robot"))
            .await
            .expect("robot");
        let carol = state
            .db
            .auth()
            .create_user("carol", None, "!disabled-test", false)
            .await
            .expect("carol");
        state
            .db
            .auth()
            .update_user(carol.id, None, false, false)
            .await
            .expect("deactivate carol");

        // Empty list
        let (status, list) = send(
            &state,
            "GET",
            "/api/v1/admin/projects/team-alpha/members",
            None,
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list.as_array().expect("members").len(), 0);

        // Unknown project -> 404
        let (status, _) = send(
            &state,
            "POST",
            "/api/v1/admin/projects/nope/members",
            Some(serde_json::json!({ "username": "alice", "role": "admin" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Add human member -> 201
        let (status, member) = send(
            &state,
            "POST",
            "/api/v1/admin/projects/team-alpha/members",
            Some(serde_json::json!({ "username": "alice", "role": "developer" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "add alice: {member}");
        assert_eq!(member["username"], "alice");
        assert_eq!(member["role"], "developer");
        assert_eq!(member["member_type"], "user");
        assert_eq!(member["user_id"], alice.id.to_string());
        assert!(member["created_at"].as_str().is_some());

        // Re-adding updates the role (upsert)
        let (status, member) = send(
            &state,
            "POST",
            "/api/v1/admin/projects/team-alpha/members",
            Some(serde_json::json!({ "username": "alice", "role": "admin" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(member["role"], "admin");

        // Add robot member -> member_type robot
        let (status, robot_member) = send(
            &state,
            "POST",
            "/api/v1/admin/projects/team-alpha/members",
            Some(serde_json::json!({ "username": "ci-bot", "role": "viewer" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "add robot: {robot_member}");
        assert_eq!(robot_member["username"], "ci-bot");
        assert_eq!(robot_member["member_type"], "robot");
        assert_eq!(robot_member["role"], "viewer");

        // Unknown user -> 404
        let (status, _) = send(
            &state,
            "POST",
            "/api/v1/admin/projects/team-alpha/members",
            Some(serde_json::json!({ "username": "ghost", "role": "viewer" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Inactive user -> 400
        let (status, _) = send(
            &state,
            "POST",
            "/api/v1/admin/projects/team-alpha/members",
            Some(serde_json::json!({ "username": "carol", "role": "viewer" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Invalid role / empty username -> 400
        let (status, _) = send(
            &state,
            "POST",
            "/api/v1/admin/projects/team-alpha/members",
            Some(serde_json::json!({ "username": "bob", "role": "wizard" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = send(
            &state,
            "POST",
            "/api/v1/admin/projects/team-alpha/members",
            Some(serde_json::json!({ "username": "  ", "role": "viewer" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // List has both members
        let (status, list) = send(
            &state,
            "GET",
            "/api/v1/admin/projects/team-alpha/members",
            None,
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let arr = list.as_array().expect("members");
        assert_eq!(arr.len(), 2);
        let alice_row = arr
            .iter()
            .find(|m| m["username"] == "alice")
            .expect("alice row");
        assert_eq!(alice_row["role"], "admin");
        assert_eq!(alice_row["member_type"], "user");
        let robot_row = arr
            .iter()
            .find(|m| m["username"] == "ci-bot")
            .expect("robot row");
        assert_eq!(robot_row["member_type"], "robot");

        // Update role
        let (status, updated) = send(
            &state,
            "PUT",
            &format!("/api/v1/admin/projects/team-alpha/members/{}", alice.id),
            Some(serde_json::json!({ "role": "viewer" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "update member: {updated}");
        assert_eq!(updated["role"], "viewer");
        assert_eq!(updated["username"], "alice");

        // Update: invalid uuid -> 400, non-member -> 404, invalid role -> 400
        let (status, _) = send(
            &state,
            "PUT",
            "/api/v1/admin/projects/team-alpha/members/not-a-uuid",
            Some(serde_json::json!({ "role": "viewer" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = send(
            &state,
            "PUT",
            &format!("/api/v1/admin/projects/team-alpha/members/{}", bob.id),
            Some(serde_json::json!({ "role": "viewer" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = send(
            &state,
            "PUT",
            &format!("/api/v1/admin/projects/team-alpha/members/{}", alice.id),
            Some(serde_json::json!({ "role": "nope" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Delete: invalid uuid -> 400, non-member -> 404, member -> 200
        let (status, _) = send(
            &state,
            "DELETE",
            "/api/v1/admin/projects/team-alpha/members/bad-id",
            None,
            true,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = send(
            &state,
            "DELETE",
            &format!("/api/v1/admin/projects/team-alpha/members/{}", bob.id),
            None,
            true,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, removed) = send(
            &state,
            "DELETE",
            &format!("/api/v1/admin/projects/team-alpha/members/{}", alice.id),
            None,
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "delete alice: {removed}");
        assert_eq!(removed["removed"], true);
        let (status, _) = send(
            &state,
            "DELETE",
            &format!("/api/v1/admin/projects/team-alpha/members/{}", alice.id),
            None,
            true,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Add bob so batch remove has two targets
        let (status, _) = send(
            &state,
            "POST",
            "/api/v1/admin/projects/team-alpha/members",
            Some(serde_json::json!({ "username": "bob", "role": "maintainer" })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);

        // Batch remove: invalid uuid -> 400 (nothing removed)
        let (status, _) = send(
            &state,
            "POST",
            "/api/v1/admin/projects/team-alpha/members/batch-remove",
            Some(serde_json::json!({ "user_ids": [bob.id.to_string(), "nope".to_string()] })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Batch remove: duplicates count once, non-members skipped
        let (status, res) = send(
            &state,
            "POST",
            "/api/v1/admin/projects/team-alpha/members/batch-remove",
            Some(serde_json::json!({
                "user_ids": [
                    bob.id.to_string(),
                    ci_bot.id.to_string(),
                    bob.id.to_string(),
                    carol.id.to_string()
                ]
            })),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "batch remove: {res}");
        assert_eq!(res["removed"], 2);

        let (status, list) = send(
            &state,
            "GET",
            "/api/v1/admin/projects/team-alpha/members",
            None,
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list.as_array().expect("members after batch").len(), 0);
    }
}
