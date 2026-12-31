use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use chrono::Utc;
use neohub_db::repos::audit::NewAuditEvent;
use neohub_hf_api::auth::{self, AuthContext};
use neohub_hf_api::{hf_error_response, HfAppState};
use neohub_storage::run_gc_cycle;
use neohub_types::{
    BlobState, CacheStatus, CreateProjectRequest, CreateSyncJobRequest, CreateSyncJobResponse,
    DashboardStatsDto, IssueTokenRequest, IssueTokenResponse, NeoHubError, RepoKind, RepoStatusDto,
    SyncJobPayload, UpsertUpstreamRequest,
};
use serde::Deserialize;
use serde_json::json;
use std::str::FromStr;
use std::time::Duration;
use uuid::Uuid;

pub fn admin_router(state: HfAppState) -> Router {
    Router::new()
        .route("/api/v1/admin/dashboard", get(handle_dashboard))
        .route("/api/v1/admin/repos", get(handle_list_repos))
        .route(
            "/api/v1/admin/sync-jobs",
            post(handle_create_sync_job).get(handle_list_sync_jobs),
        )
        .route("/api/v1/admin/sync-jobs/{id}", get(handle_get_sync_job))
        .route(
            "/api/v1/admin/sync-jobs/{id}/cancel",
            post(handle_cancel_sync_job),
        )
        .route(
            "/api/v1/admin/sync-jobs/{id}/retry",
            post(handle_retry_sync_job),
        )
        .route(
            "/api/v1/admin/repos/{ns}/{repo}/status",
            get(handle_repo_status),
        )
        .route(
            "/api/v1/admin/repos/{ns}/{repo}/pin",
            post(handle_pin_repo).delete(handle_unpin_repo),
        )
        .route(
            "/api/v1/admin/projects",
            get(handle_list_projects).post(handle_create_project),
        )
        .route(
            "/api/v1/admin/tokens",
            get(handle_list_tokens).post(handle_issue_token),
        )
        .route("/api/v1/admin/tokens/{id}", delete(handle_revoke_token))
        .route(
            "/api/v1/admin/users",
            get(handle_list_users).post(handle_create_user),
        )
        .route(
            "/api/v1/admin/users/{id}",
            patch(handle_update_user).delete(handle_delete_user),
        )
        .route(
            "/api/v1/admin/users/{id}/password",
            post(handle_reset_user_password),
        )
        .route("/api/v1/admin/gc/run", post(handle_gc_run))
        .route(
            "/api/v1/admin/upstreams",
            get(handle_list_upstreams).post(handle_upsert_upstream),
        )
        .route(
            "/api/v1/admin/upstreams/{id}/probe",
            post(handle_probe_upstream),
        )
        .route("/api/v1/admin/audit", get(handle_list_audit))
        .with_state(state)
}

pub(crate) async fn require_admin(
    state: &HfAppState,
    headers: &HeaderMap,
) -> Result<AuthContext, Response> {
    let auth_ctx = match auth::extract_auth(state, headers).await {
        Ok(a) => a,
        Err(e) => return Err(hf_error_response(e)),
    };
    if !auth_ctx.is_authenticated() {
        let _ = state
            .db
            .audit()
            .record(NewAuditEvent {
                client_ip: auth_ctx.client_ip.clone(),
                action: "auth.denied".to_string(),
                status_code: 401,
                detail: json!({ "reason": "admin endpoint requires bearer token" }),
                ..Default::default()
            })
            .await;
        return Err(hf_error_response(NeoHubError::Unauthorized(
            "admin authentication required".into(),
        )));
    }
    if !auth_ctx.is_sys_admin() {
        let _ = state
            .db
            .audit()
            .record(NewAuditEvent {
                actor_user_id: auth_ctx.actor_user_id(),
                actor_token_prefix: auth_ctx.token_prefix.clone(),
                client_ip: auth_ctx.client_ip.clone(),
                action: "auth.denied".to_string(),
                status_code: 403,
                detail: json!({ "reason": "admin role required" }),
                ..Default::default()
            })
            .await;
        return Err(hf_error_response(NeoHubError::Forbidden(
            "admin privileges required".into(),
        )));
    }
    Ok(auth_ctx)
}

pub(crate) async fn build_dashboard_stats(
    st: &HfAppState,
) -> neohub_types::Result<DashboardStatsDto> {
    let (total_repos, pinned_repos) = st.db.repos().count_summary().await?;
    let (ready_blobs, used_bytes, _staging, _pinned) = st.db.blobs().storage_totals().await?;
    let capacity = st.cas.capacity_bytes().max(1);
    let used_pct = (used_bytes as f64 / capacity as f64 * 100.0).min(100.0);
    let (pending_jobs, running_jobs) = st.db.sync_jobs().status_counts().await?;

    let hit = st.hit_bytes.load(std::sync::atomic::Ordering::Relaxed);
    let up = st.upstream_bytes.load(std::sync::atomic::Ordering::Relaxed);
    let coal = st
        .coalesced_total
        .load(std::sync::atomic::Ordering::Relaxed);
    let total_served = hit + up;
    let ratio = if total_served > 0 {
        hit as f64 / total_served as f64 * 100.0
    } else {
        0.0
    };

    Ok(DashboardStatsDto {
        site_id: st.config.server.site_id.clone(),
        db_dialect: st.db.dialect().to_string(),
        storage_backend: st.cas.backend_name().to_string(),
        total_repos,
        pinned_repos,
        total_blobs_ready: ready_blobs,
        storage_used_bytes: used_bytes,
        storage_capacity_bytes: capacity,
        storage_used_pct: used_pct,
        gc_high_watermark_pct: st.config.storage.gc_high_watermark_pct,
        gc_low_watermark_pct: st.config.storage.gc_low_watermark_pct,
        cache_hit_bytes_total: hit,
        upstream_fetch_bytes_total: up,
        singleflight_coalesced_total: coal,
        active_transfers: st.inflight.active_count() as u64,
        cache_hit_ratio_pct: ratio,
        pending_jobs,
        running_jobs,
    })
}

async fn handle_dashboard(State(state): State<HfAppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    match build_dashboard_stats(&state).await {
        Ok(stats) => Json(stats).into_response(),
        Err(e) => hf_error_response(e),
    }
}

#[derive(Debug, Deserialize)]
struct ListReposQuery {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    search: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

async fn handle_list_repos(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Query(q): Query<ListReposQuery>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    let repo_kind = q
        .kind
        .as_deref()
        .filter(|s| !s.is_empty() && *s != "all")
        .and_then(|s| RepoKind::from_str(s).ok());
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    match state
        .db
        .repos()
        .list(repo_kind, q.search.as_deref(), limit)
        .await
    {
        Ok(list) => Json(list).into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_retry_sync_job(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id_s): Path<String>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    let Ok(id) = Uuid::parse_str(&id_s) else {
        return hf_error_response(NeoHubError::BadRequest("invalid job uuid".into()));
    };
    match state.db.sync_jobs().retry(id).await {
        Ok(retried) => Json(json!({ "retried": retried })).into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_list_projects(State(state): State<HfAppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    match state.db.projects().list_all().await {
        Ok(list) => Json(list).into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_create_project(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Json(req): Json<CreateProjectRequest>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    let name = req.name.trim();
    if name.is_empty() {
        return hf_error_response(NeoHubError::BadRequest(
            "project name cannot be empty".into(),
        ));
    }
    let display = req
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(name);
    match state
        .db
        .projects()
        .create_or_get(
            name,
            display,
            req.visibility,
            req.kind,
            req.quota_limit_bytes,
        )
        .await
    {
        Ok(proj) => (StatusCode::CREATED, Json(proj)).into_response(),
        Err(e) => hf_error_response(e),
    }
}

#[derive(Debug, Deserialize)]
struct ListAuditQuery {
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

async fn handle_list_audit(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Query(q): Query<ListAuditQuery>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    match state
        .db
        .audit()
        .list(q.action.as_deref(), q.project.as_deref(), limit)
        .await
    {
        Ok(list) => Json(list).into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_create_sync_job(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Json(req): Json<CreateSyncJobRequest>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    let payload = SyncJobPayload {
        namespace: Some(req.namespace),
        repo: Some(req.repo),
        repo_type: Some(req.repo_type),
        allow_patterns: req.allow_patterns,
        ignore_patterns: req.ignore_patterns,
        pin: req.pin,
        source_upstream: req.source_upstream,
        target_upstream: req.target_upstream,
        bundle_path: req.bundle_path,
    };
    match state
        .db
        .sync_jobs()
        .create(
            req.job_type,
            None,
            Some(&req.revision),
            &payload,
            req.priority,
        )
        .await
    {
        Ok(job) => (
            StatusCode::ACCEPTED,
            Json(CreateSyncJobResponse {
                job_id: job.id,
                status: job.status,
                resolved_commit_oid: None,
                created_at: job.created_at,
            }),
        )
            .into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_list_sync_jobs(State(state): State<HfAppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    match state.db.sync_jobs().list(100).await {
        Ok(list) => Json(list).into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_get_sync_job(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id_s): Path<String>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    let Ok(id) = Uuid::parse_str(&id_s) else {
        return hf_error_response(NeoHubError::BadRequest("invalid job uuid".into()));
    };
    match state.db.sync_jobs().get(id).await {
        Ok(Some(job)) => Json(job).into_response(),
        Ok(None) => hf_error_response(NeoHubError::NotFound(format!("sync job {id} not found"))),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_cancel_sync_job(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id_s): Path<String>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    let Ok(id) = Uuid::parse_str(&id_s) else {
        return hf_error_response(NeoHubError::BadRequest("invalid job uuid".into()));
    };
    match state.db.sync_jobs().cancel(id).await {
        Ok(cancelled) => Json(json!({ "cancelled": cancelled })).into_response(),
        Err(e) => hf_error_response(e),
    }
}

#[derive(Debug, Deserialize)]
struct RepoStatusQuery {
    #[serde(default = "default_rev")]
    revision: String,
    #[serde(default)]
    repo_type: Option<String>,
}

fn default_rev() -> String {
    "main".to_string()
}

pub(crate) async fn compute_repo_status(
    state: &HfAppState,
    ns: &str,
    repo_name: &str,
    kind: RepoKind,
    revision: &str,
) -> neohub_types::Result<RepoStatusDto> {
    let Some(repo) = state.db.repos().get_by_ns_name(ns, kind, repo_name).await? else {
        return Ok(RepoStatusDto {
            namespace: ns.to_string(),
            repo: repo_name.to_string(),
            repo_type: kind,
            requested_revision: revision.to_string(),
            commit_oid: None,
            cache_status: CacheStatus::Missing,
            is_pinned: false,
            cached_bytes: 0,
            total_bytes: 0,
            progress_pct: 0.0,
            files_ready: 0,
            files_total: 0,
            model_meta: Default::default(),
            last_synced_at: None,
        });
    };

    let rev = state
        .db
        .repos()
        .get_revision(repo.id, revision)
        .await
        .ok()
        .flatten();
    let Some(rv) = rev else {
        return Ok(RepoStatusDto {
            namespace: ns.to_string(),
            repo: repo_name.to_string(),
            repo_type: kind,
            requested_revision: revision.to_string(),
            commit_oid: None,
            cache_status: CacheStatus::Missing,
            is_pinned: repo.is_pinned,
            cached_bytes: 0,
            total_bytes: 0,
            progress_pct: 0.0,
            files_ready: 0,
            files_total: 0,
            model_meta: repo.model_meta,
            last_synced_at: None,
        });
    };

    let entries = state
        .db
        .repos()
        .list_tree_entries(rv.id)
        .await
        .unwrap_or_default();
    let files_total = entries.len() as u64;
    let mut files_ready = 0u64;
    let mut total_bytes = 0u64;
    let mut cached_bytes = 0u64;
    let mut any_downloading = false;
    for e in &entries {
        let sz = e.size_bytes.max(0) as u64;
        total_bytes += sz;
        match e.storage_state {
            Some(BlobState::Ready) => {
                files_ready += 1;
                cached_bytes += sz;
            }
            Some(BlobState::Downloading) => any_downloading = true,
            _ => {}
        }
    }
    let progress_pct = if total_bytes > 0 {
        (cached_bytes as f64 / total_bytes as f64 * 100.0).min(100.0)
    } else if files_total > 0 {
        (files_ready as f64 / files_total as f64 * 100.0).min(100.0)
    } else {
        0.0
    };
    let cache_status = if files_total > 0 && files_ready == files_total {
        CacheStatus::Ready
    } else if any_downloading {
        CacheStatus::Downloading
    } else if files_ready > 0 {
        CacheStatus::Partial
    } else {
        CacheStatus::Missing
    };

    Ok(RepoStatusDto {
        namespace: ns.to_string(),
        repo: repo_name.to_string(),
        repo_type: kind,
        requested_revision: revision.to_string(),
        commit_oid: Some(rv.commit_oid),
        cache_status,
        is_pinned: repo.is_pinned,
        cached_bytes,
        total_bytes,
        progress_pct,
        files_ready,
        files_total,
        model_meta: repo.model_meta,
        last_synced_at: rv.upstream_synced_at.or(Some(rv.updated_at)),
    })
}

async fn handle_repo_status(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((ns, repo_name)): Path<(String, String)>,
    Query(q): Query<RepoStatusQuery>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    let kind = q
        .repo_type
        .as_deref()
        .and_then(|s| RepoKind::from_str(s).ok())
        .unwrap_or(RepoKind::Model);
    match compute_repo_status(&state, &ns, &repo_name, kind, &q.revision).await {
        Ok(dto) => Json(dto).into_response(),
        Err(e) => hf_error_response(e),
    }
}

#[derive(Debug, Deserialize)]
struct RepoTypeQuery {
    #[serde(default)]
    repo_type: Option<String>,
}

async fn handle_pin_repo(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((ns, repo_name)): Path<(String, String)>,
    Query(q): Query<RepoTypeQuery>,
) -> Response {
    set_pin_inner(state, headers, ns, repo_name, q.repo_type, true).await
}

async fn handle_unpin_repo(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((ns, repo_name)): Path<(String, String)>,
    Query(q): Query<RepoTypeQuery>,
) -> Response {
    set_pin_inner(state, headers, ns, repo_name, q.repo_type, false).await
}

async fn set_pin_inner(
    state: HfAppState,
    headers: HeaderMap,
    ns: String,
    repo_name: String,
    repo_type: Option<String>,
    pinned: bool,
) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    let kind = repo_type
        .as_deref()
        .and_then(|s| RepoKind::from_str(s).ok())
        .unwrap_or(RepoKind::Model);
    let repo = match state.db.repos().get_by_ns_name(&ns, kind, &repo_name).await {
        Ok(Some(r)) => r,
        Ok(None) => return hf_error_response(NeoHubError::NotFound(format!("{ns}/{repo_name}"))),
        Err(e) => return hf_error_response(e),
    };
    match state.db.repos().set_pinned(repo.id, pinned).await {
        Ok(()) => Json(json!({ "pinned": pinned })).into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_list_tokens(State(state): State<HfAppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    match state.db.auth().list_tokens().await {
        Ok(list) => Json(list).into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_issue_token(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Json(req): Json<IssueTokenRequest>,
) -> Response {
    let admin = match require_admin(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let tag = if req.scopes.is_admin { "a" } else { "w" };
    let (plaintext, prefix, sha256) = auth::generate_token(tag);
    let expires_at = req
        .ttl_seconds
        .filter(|&s| s > 0)
        .map(|s| Utc::now() + chrono::Duration::seconds(s));
    let rec = match state
        .db
        .auth()
        .create_token(
            req.user_id,
            &req.name,
            &prefix,
            &sha256,
            &req.scopes,
            expires_at,
        )
        .await
    {
        Ok(r) => r,
        Err(e) => return hf_error_response(e),
    };
    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            actor_user_id: admin.actor_user_id(),
            actor_token_prefix: admin.token_prefix.clone(),
            client_ip: admin.client_ip.clone(),
            action: "token.issue".to_string(),
            status_code: 201,
            detail: json!({ "name": rec.name, "issued_prefix": prefix }),
            ..Default::default()
        })
        .await;
    (
        StatusCode::CREATED,
        Json(IssueTokenResponse {
            id: rec.id,
            name: rec.name,
            token_prefix: rec.token_prefix,
            token: plaintext,
            expires_at: rec.expires_at,
            created_at: rec.created_at,
        }),
    )
        .into_response()
}

async fn handle_revoke_token(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id_s): Path<String>,
) -> Response {
    let admin = match require_admin(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Ok(id) = Uuid::parse_str(&id_s) else {
        return hf_error_response(NeoHubError::BadRequest("invalid token uuid".into()));
    };
    match state.db.auth().delete_token(id).await {
        Ok(revoked) => {
            if revoked {
                let _ = state
                    .db
                    .audit()
                    .record(NewAuditEvent {
                        actor_user_id: admin.actor_user_id(),
                        actor_token_prefix: admin.token_prefix.clone(),
                        client_ip: admin.client_ip.clone(),
                        action: "token.revoke".to_string(),
                        status_code: 200,
                        detail: json!({ "token_id": id }),
                        ..Default::default()
                    })
                    .await;
            }
            Json(json!({ "revoked": revoked })).into_response()
        }
        Err(e) => hf_error_response(e),
    }
}

async fn handle_gc_run(State(state): State<HfAppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    match run_gc_cycle(
        &state.db,
        &state.cas,
        &state.inflight,
        state.config.storage.gc_high_watermark_pct,
        state.config.storage.gc_low_watermark_pct,
        Duration::from_secs(state.config.gc.orphan_staging_ttl_secs),
    )
    .await
    {
        Ok(report) => {
            if report.evicted_bytes > 0 {
                metrics::counter!(
                    "neohub_gc_evicted_bytes_total",
                    "site" => state.config.server.site_id.clone()
                )
                .increment(report.evicted_bytes);
            }
            Json(report).into_response()
        }
        Err(e) => hf_error_response(e),
    }
}

async fn handle_list_upstreams(State(state): State<HfAppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    match state.db.upstreams().list_all().await {
        Ok(list) => Json(list).into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_upsert_upstream(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Json(req): Json<UpsertUpstreamRequest>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    match state
        .db
        .upstreams()
        .upsert(
            &req.name,
            req.kind,
            &req.endpoint_url,
            req.auth_token.as_deref(),
            req.priority,
            req.is_enabled,
            req.concurrency_limit,
        )
        .await
    {
        Ok(up) => Json(up).into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_probe_upstream(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id_s): Path<String>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    let Ok(id) = Uuid::parse_str(&id_s) else {
        return hf_error_response(NeoHubError::BadRequest("invalid upstream uuid".into()));
    };
    let up = match state.db.upstreams().get_by_id(id).await {
        Ok(Some(u)) => u,
        Ok(None) => return hf_error_response(NeoHubError::NotFound("upstream not found".into())),
        Err(e) => return hf_error_response(e),
    };
    match neohub_sync::failover::probe_upstream_once(&state, &up).await {
        Ok(res) => Json(res).into_response(),
        Err(e) => hf_error_response(e),
    }
}

#[derive(Debug, serde::Serialize)]
struct AdminUserResponse {
    id: Uuid,
    username: String,
    email: Option<String>,
    is_sys_admin: bool,
    is_active: bool,
    created_at: chrono::DateTime<Utc>,
    updated_at: chrono::DateTime<Utc>,
}

impl From<neohub_types::User> for AdminUserResponse {
    fn from(u: neohub_types::User) -> Self {
        Self {
            id: u.id,
            username: u.username,
            email: u.email,
            is_sys_admin: u.is_sys_admin,
            is_active: u.is_active,
            created_at: u.created_at,
            updated_at: u.updated_at,
        }
    }
}

#[derive(Debug, Deserialize)]
struct AdminCreateUserRequest {
    username: String,
    #[serde(default)]
    email: Option<String>,
    password: String,
    #[serde(default)]
    is_sys_admin: bool,
}

#[derive(Debug, Deserialize)]
struct AdminUpdateUserRequest {
    #[serde(default)]
    email: Option<String>,
    is_sys_admin: bool,
    is_active: bool,
}

#[derive(Debug, Deserialize)]
struct AdminResetPasswordRequest {
    new_password: String,
}

async fn handle_list_users(State(state): State<HfAppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    match state.db.auth().list_users().await {
        Ok(list) => {
            let out: Vec<AdminUserResponse> = list.into_iter().map(Into::into).collect();
            Json(out).into_response()
        }
        Err(e) => hf_error_response(e),
    }
}

async fn handle_create_user(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Json(req): Json<AdminCreateUserRequest>,
) -> Response {
    let auth_ctx = match require_admin(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let actor = auth_ctx.actor_username().unwrap_or("admin");
    match crate::web_auth::create_managed_user(
        &state,
        actor,
        &req.username,
        req.email.as_deref(),
        &req.password,
        req.is_sys_admin,
    )
    .await
    {
        Ok(u) => (StatusCode::CREATED, Json(AdminUserResponse::from(u))).into_response(),
        Err(msg) => hf_error_response(NeoHubError::BadRequest(msg)),
    }
}

async fn handle_update_user(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id_s): Path<String>,
    Json(req): Json<AdminUpdateUserRequest>,
) -> Response {
    let auth_ctx = match require_admin(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Ok(id) = Uuid::parse_str(&id_s) else {
        return hf_error_response(NeoHubError::BadRequest("invalid user uuid".into()));
    };
    let actor = auth_ctx.actor_username().unwrap_or("admin");
    match crate::web_auth::update_managed_user(
        &state,
        actor,
        id,
        req.email.as_deref(),
        req.is_sys_admin,
        req.is_active,
    )
    .await
    {
        Ok(u) => Json(AdminUserResponse::from(u)).into_response(),
        Err(msg) => hf_error_response(NeoHubError::BadRequest(msg)),
    }
}

async fn handle_reset_user_password(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id_s): Path<String>,
    Json(req): Json<AdminResetPasswordRequest>,
) -> Response {
    let auth_ctx = match require_admin(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Ok(id) = Uuid::parse_str(&id_s) else {
        return hf_error_response(NeoHubError::BadRequest("invalid user uuid".into()));
    };
    let actor = auth_ctx.actor_username().unwrap_or("admin");
    match crate::web_auth::reset_user_password(&state, actor, id, &req.new_password).await {
        Ok(username) => Json(json!({ "updated": true, "username": username })).into_response(),
        Err(msg) => hf_error_response(NeoHubError::BadRequest(msg)),
    }
}

async fn handle_delete_user(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id_s): Path<String>,
) -> Response {
    let auth_ctx = match require_admin(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Ok(id) = Uuid::parse_str(&id_s) else {
        return hf_error_response(NeoHubError::BadRequest("invalid user uuid".into()));
    };
    let actor = auth_ctx.actor_username().unwrap_or("admin");
    match crate::web_auth::delete_managed_user(&state, actor, id).await {
        Ok(username) => Json(json!({ "deleted": true, "username": username })).into_response(),
        Err(msg) => hf_error_response(NeoHubError::BadRequest(msg)),
    }
}
