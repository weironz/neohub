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
    BlobState, CacheStatus, CreateProjectRequest, CreateRobotAccountRequest,
    CreateRobotAccountResponse, CreateSyncJobRequest, CreateSyncJobResponse, DashboardStatsDto,
    IssueTokenRequest, IssueTokenResponse, NeoHubError, RepoKind, RepoStatusDto,
    RobotAccountSummary, SyncJobPayload, TokenScopes, UpsertUpstreamRequest,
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
        .route(
            "/api/v1/admin/robots",
            get(handle_list_robots).post(handle_create_robot),
        )
        .route("/api/v1/admin/robots/{id}", delete(handle_delete_robot))
        .route(
            "/api/v1/admin/robots/{id}/tokens",
            post(handle_issue_robot_token),
        )
        .route(
            "/api/v1/admin/robots/{id}/tokens/{token_id}",
            delete(handle_revoke_robot_token),
        )
        .route(
            "/api/v1/self/ssh-keys",
            get(handle_list_my_ssh_keys).post(handle_create_my_ssh_key),
        )
        .route(
            "/api/v1/self/ssh-keys/{id}",
            delete(handle_delete_my_ssh_key),
        )
        .merge(crate::project_api::routes())
        .merge(crate::registry_api::routes())
        .merge(crate::sync_policy_api::routes())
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
        target_project: None,
        bandwidth_kbps: None,
        is_overwrite: None,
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
    let encrypted_token = match req.auth_token.as_deref().filter(|t| !t.is_empty()) {
        Some(plain) => match state.encrypt_upstream_token(plain) {
            Ok(ct) => Some(ct),
            Err(e) => return hf_error_response(e),
        },
        None => None,
    };
    match state
        .db
        .upstreams()
        .upsert(
            &req.name,
            req.kind,
            &req.endpoint_url,
            encrypted_token.as_deref(),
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

// ── Robot Accounts (CI / automation machine identities) ──

/// Admin identity for robot endpoints. Unlike `require_admin` (bearer token
/// only), this also accepts the signed UI session cookie: the governance page
/// authenticates via cookie and has no bearer token to present.
pub(crate) struct RobotAdminActor {
    actor_user_id: Option<Uuid>,
    actor_token_prefix: Option<String>,
    client_ip: Option<String>,
    username: String,
}

impl RobotAdminActor {
    fn from_auth_ctx(a: &AuthContext) -> Self {
        Self {
            actor_user_id: a.actor_user_id(),
            actor_token_prefix: a.token_prefix.clone(),
            client_ip: a.client_ip.clone(),
            username: a.actor_username().unwrap_or("admin").to_string(),
        }
    }
}

/// Require an admin principal: admin-scoped bearer token (parity with the
/// other `/api/v1/admin/*` endpoints) or an admin session cookie (UI).
async fn require_robot_admin(
    state: &HfAppState,
    headers: &HeaderMap,
) -> Result<RobotAdminActor, Response> {
    if let Ok(auth_ctx) = auth::extract_auth(state, headers).await {
        if auth_ctx.is_authenticated() && auth_ctx.is_sys_admin() {
            return Ok(RobotAdminActor::from_auth_ctx(&auth_ctx));
        }
    }
    if let Some(sess) = crate::web_auth::verify_session_from_headers(state, headers) {
        if sess.is_admin {
            let actor_user_id = match state.db.auth().get_user_by_username(&sess.username).await {
                Ok(Some(u)) => Some(u.id),
                _ => None,
            };
            return Ok(RobotAdminActor {
                actor_user_id,
                actor_token_prefix: None,
                client_ip: None,
                username: sess.username,
            });
        }
    }
    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            client_ip: None,
            action: "auth.denied".to_string(),
            status_code: 401,
            detail: json!({ "reason": "robot endpoint requires admin token or admin session" }),
            ..Default::default()
        })
        .await;
    Err(hf_error_response(NeoHubError::Unauthorized(
        "admin authentication required".into(),
    )))
}

/// Robots must never carry admin-scoped tokens: a robot token with
/// `scopes.is_admin` would grant UI login (token mode) and full admin REST.
fn sanitize_robot_scopes(scopes: &mut TokenScopes) -> Result<(), Response> {
    if scopes.is_admin {
        return Err(hf_error_response(NeoHubError::BadRequest(
            "robot tokens cannot be admin-scoped".into(),
        )));
    }
    scopes.is_admin = false;
    Ok(())
}

async fn handle_list_robots(State(state): State<HfAppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_robot_admin(&state, &headers).await {
        return r;
    }
    let robots = match state.db.auth().list_robots().await {
        Ok(list) => list,
        Err(e) => return hf_error_response(e),
    };
    let mut out = Vec::with_capacity(robots.len());
    for robot in robots {
        out.push(robot_summary(&state, robot).await);
    }
    Json(out).into_response()
}

async fn handle_create_robot(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Json(req): Json<CreateRobotAccountRequest>,
) -> Response {
    let admin = match require_robot_admin(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let name = req.name.trim();
    if name.is_empty() || name.len() > 64 {
        return hf_error_response(NeoHubError::BadRequest(
            "robot name must be 1-64 characters".into(),
        ));
    }
    // Duplicate username check: the users table enforces UNIQUE(username), but
    // surfacing a 400 beats surfacing a raw DB constraint error.
    if let Ok(Some(_existing)) = state.db.auth().get_user_by_username(name).await {
        return hf_error_response(NeoHubError::BadRequest(format!(
            "username '{name}' already exists"
        )));
    }
    let description = req
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let robot = match state.db.auth().create_robot(name, description).await {
        Ok(u) => u,
        Err(e) => return hf_error_response(e),
    };

    let mut issued = None;
    if let Some(mut scopes) = req.scopes {
        if let Err(r) = sanitize_robot_scopes(&mut scopes) {
            // Roll the robot row back manually: keep state consistent.
            let _ = state.db.auth().delete_robot(robot.id).await;
            return r;
        }
        let token_name = req
            .token_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(name);
        let expires_at = req
            .ttl_seconds
            .filter(|&s| s > 0)
            .map(|s| Utc::now() + chrono::Duration::seconds(s));
        match issue_robot_token_inner(&state, &admin, robot.id, token_name, scopes, expires_at)
            .await
        {
            Ok(resp) => issued = Some(resp),
            Err(e) => {
                let _ = state.db.auth().delete_robot(robot.id).await;
                return hf_error_response(e);
            }
        }
    }

    let summary = robot_summary(&state, robot).await;
    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            actor_user_id: admin.actor_user_id,
            actor_token_prefix: admin.actor_token_prefix.clone(),
            client_ip: admin.client_ip.clone(),
            action: "robot.create".to_string(),
            status_code: 201,
            detail: json!({ "name": name, "issued_token": issued.is_some(), "actor": admin.username }),
            ..Default::default()
        })
        .await;
    (
        StatusCode::CREATED,
        Json(CreateRobotAccountResponse {
            robot: summary,
            token: issued,
        }),
    )
        .into_response()
}

async fn handle_delete_robot(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id_s): Path<String>,
) -> Response {
    let admin = match require_robot_admin(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Ok(id) = Uuid::parse_str(&id_s) else {
        return hf_error_response(NeoHubError::BadRequest("invalid robot uuid".into()));
    };
    let robot = match state.db.auth().get_user_by_id(id).await {
        Ok(Some(u)) if u.is_robot => u,
        Ok(_) => return hf_error_response(NeoHubError::NotFound(format!("robot {id} not found"))),
        Err(e) => return hf_error_response(e),
    };
    match state.db.auth().delete_robot(id).await {
        Ok(deleted) => {
            if deleted {
                let _ = state
                    .db
                    .audit()
                    .record(NewAuditEvent {
                        actor_user_id: admin.actor_user_id,
                        actor_token_prefix: admin.actor_token_prefix.clone(),
                        client_ip: admin.client_ip.clone(),
                        action: "robot.delete".to_string(),
                        status_code: 200,
                        detail: json!({ "name": robot.username, "robot_id": id.to_string() }),
                        ..Default::default()
                    })
                    .await;
            }
            Json(json!({ "deleted": deleted, "username": robot.username })).into_response()
        }
        Err(e) => hf_error_response(e),
    }
}

async fn handle_issue_robot_token(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id_s): Path<String>,
    Json(mut req): Json<IssueTokenRequest>,
) -> Response {
    let admin = match require_robot_admin(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Ok(id) = Uuid::parse_str(&id_s) else {
        return hf_error_response(NeoHubError::BadRequest("invalid robot uuid".into()));
    };
    let robot = match state.db.auth().get_user_by_id(id).await {
        Ok(Some(u)) if u.is_robot => u,
        Ok(_) => return hf_error_response(NeoHubError::NotFound(format!("robot {id} not found"))),
        Err(e) => return hf_error_response(e),
    };
    // The robot identity is taken from the path; ignore any client-provided user_id.
    req.user_id = None;
    if let Err(r) = sanitize_robot_scopes(&mut req.scopes) {
        return r;
    }
    let expires_at = req
        .ttl_seconds
        .filter(|&s| s > 0)
        .map(|s| Utc::now() + chrono::Duration::seconds(s));
    match issue_robot_token_inner(
        &state,
        &admin,
        robot.id,
        req.name.trim(),
        req.scopes,
        expires_at,
    )
    .await
    {
        Ok(resp) => (StatusCode::CREATED, Json(resp)).into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_revoke_robot_token(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((id_s, token_id_s)): Path<(String, String)>,
) -> Response {
    let admin = match require_robot_admin(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let (Ok(id), Ok(token_id)) = (Uuid::parse_str(&id_s), Uuid::parse_str(&token_id_s)) else {
        return hf_error_response(NeoHubError::BadRequest("invalid uuid".into()));
    };
    let robot = match state.db.auth().get_user_by_id(id).await {
        Ok(Some(u)) if u.is_robot => u,
        Ok(_) => return hf_error_response(NeoHubError::NotFound(format!("robot {id} not found"))),
        Err(e) => return hf_error_response(e),
    };
    let rec = match state.db.auth().get_token_by_id(token_id).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return hf_error_response(NeoHubError::NotFound(format!("token {token_id} not found")))
        }
        Err(e) => return hf_error_response(e),
    };
    if rec.user_id != Some(robot.id) {
        return hf_error_response(NeoHubError::BadRequest(
            "token does not belong to this robot".into(),
        ));
    }
    match state.db.auth().delete_token(token_id).await {
        Ok(revoked) => {
            if revoked {
                let _ = state
                    .db
                    .audit()
                    .record(NewAuditEvent {
                        actor_user_id: admin.actor_user_id,
                        actor_token_prefix: admin.actor_token_prefix.clone(),
                        client_ip: admin.client_ip.clone(),
                        action: "robot.token.revoke".to_string(),
                        status_code: 200,
                        detail: json!({
                            "robot": robot.username,
                            "token_id": token_id.to_string(),
                            "token_prefix": rec.token_prefix
                        }),
                        ..Default::default()
                    })
                    .await;
            }
            Json(json!({ "revoked": revoked })).into_response()
        }
        Err(e) => hf_error_response(e),
    }
}

/// Shared token issuance path for robots (`nh_r_` prefix marks robot tokens).
async fn issue_robot_token_inner(
    state: &HfAppState,
    admin: &RobotAdminActor,
    robot_id: Uuid,
    token_name: &str,
    scopes: TokenScopes,
    expires_at: Option<chrono::DateTime<Utc>>,
) -> neohub_types::Result<IssueTokenResponse> {
    let (plaintext, prefix, sha256) = auth::generate_token("r");
    let rec = state
        .db
        .auth()
        .create_token(
            Some(robot_id),
            token_name,
            &prefix,
            &sha256,
            &scopes,
            expires_at,
        )
        .await?;
    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            actor_user_id: admin.actor_user_id,
            actor_token_prefix: admin.actor_token_prefix.clone(),
            client_ip: admin.client_ip.clone(),
            action: "robot.token.issue".to_string(),
            status_code: 201,
            detail: json!({ "robot_id": robot_id.to_string(), "issued_prefix": prefix }),
            ..Default::default()
        })
        .await;
    Ok(IssueTokenResponse {
        id: rec.id,
        name: rec.name,
        token_prefix: rec.token_prefix,
        token: plaintext,
        expires_at: rec.expires_at,
        created_at: rec.created_at,
    })
}

async fn robot_summary(state: &HfAppState, robot: neohub_types::User) -> RobotAccountSummary {
    let token_count = state
        .db
        .auth()
        .count_tokens_for_user(robot.id)
        .await
        .unwrap_or(0);
    RobotAccountSummary {
        id: robot.id,
        name: robot.username,
        description: robot.description,
        is_robot: robot.is_robot,
        created_at: robot.created_at,
        token_count,
    }
}

// ── Self-service SSH public key management (session cookie auth) ──

#[derive(Deserialize)]
struct CreateSshKeyBody {
    name: Option<String>,
    public_key: String,
}

/// Verify a signed `neohub_session` cookie for any user (including non-admins).
///
/// Note: `web_auth::verify_session_from_headers` currently rejects payloads
/// where `a` (`is_admin`) is false; self-service endpoints must work for
/// non-admin users too, so verify the same HMAC-signed cookie format here.
/// `is_admin` from the cookie is never trusted — identity comes only from `u`
/// (username) and is looked up against active DB users.
fn self_session_username(state: &HfAppState, headers: &HeaderMap) -> Option<String> {
    use base64::Engine;
    use hmac::{Hmac, Mac};
    use sha2::{Digest, Sha256};

    let raw_cookie = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;
    let prefix = format!("{}=", crate::web_auth::SESSION_COOKIE_NAME);
    let raw = raw_cookie
        .split(';')
        .map(str::trim)
        .find_map(|part| part.strip_prefix(&prefix))?;
    let (payload_b64, sig_b64) = raw.split_once('.')?;
    let sig_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(sig_b64)
        .ok()?;

    let mut hasher = Sha256::new();
    hasher.update(b"neohub-web-session-v1:");
    hasher.update(state.config.auth.hmac_secret.as_bytes());
    hasher.update(b":");
    hasher.update(
        state
            .config
            .auth
            .admin_token
            .as_deref()
            .unwrap_or("")
            .as_bytes(),
    );
    let key = hasher.finalize();
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).ok()?;
    mac.update(payload_b64.as_bytes());
    mac.verify_slice(&sig_bytes).ok()?;

    let payload_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .ok()?;
    let payload: serde_json::Value = serde_json::from_slice(&payload_bytes).ok()?;
    let exp = payload.get("exp")?.as_i64()?;
    if exp <= chrono::Utc::now().timestamp() {
        return None;
    }
    payload.get("u")?.as_str().map(str::to_string)
}

async fn require_session_user(
    state: &HfAppState,
    headers: &HeaderMap,
) -> Result<neohub_types::User, Response> {
    let username = self_session_username(state, headers).ok_or_else(|| {
        hf_error_response(NeoHubError::Unauthorized("login session required".into()))
    })?;
    match state.db.auth().get_user_by_username(&username).await {
        Ok(Some(u)) if u.is_active => Ok(u),
        _ => Err(hf_error_response(NeoHubError::Unauthorized(
            "active database user session required".into(),
        ))),
    }
}

fn ssh_key_dto(rec: &neohub_db::repos::auth::SshKeyRecord) -> serde_json::Value {
    json!({
        "id": rec.id.to_string(),
        "name": rec.name,
        "fingerprint": rec.fingerprint,
        "public_key": rec.public_key,
        "created_at": rec.created_at,
    })
}

async fn handle_list_my_ssh_keys(State(state): State<HfAppState>, headers: HeaderMap) -> Response {
    let user = match require_session_user(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    match state.db.auth().list_ssh_keys_for_user(user.id).await {
        Ok(list) => {
            let items: Vec<serde_json::Value> = list.iter().map(ssh_key_dto).collect();
            Json(items).into_response()
        }
        Err(e) => hf_error_response(e),
    }
}

async fn handle_create_my_ssh_key(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Json(body): Json<CreateSshKeyBody>,
) -> Response {
    let user = match require_session_user(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let name = body.name.unwrap_or_default().trim().to_string();
    if name.len() > 100 {
        return hf_error_response(NeoHubError::BadRequest(
            "SSH key name must be at most 100 characters".into(),
        ));
    }
    let name = if name.is_empty() {
        "key".to_string()
    } else {
        name
    };
    let (normalized, fingerprint) = match crate::ssh_git::parse_openssh_public_key(&body.public_key)
    {
        Ok(v) => v,
        Err(e) => return hf_error_response(NeoHubError::BadRequest(e)),
    };

    match state
        .db
        .auth()
        .find_user_id_by_ssh_fingerprint(&fingerprint)
        .await
    {
        Ok(Some(_)) => {
            return hf_error_response(NeoHubError::Conflict(
                "SSH public key is already registered".into(),
            ));
        }
        Ok(None) => {}
        Err(e) => return hf_error_response(e),
    }

    if let Err(e) = state
        .db
        .auth()
        .create_ssh_key(user.id, &name, &normalized, &fingerprint)
        .await
    {
        return hf_error_response(e);
    }

    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            actor_user_id: Some(user.id),
            action: "ssh_key.create".to_string(),
            status_code: 200,
            detail: json!({ "name": name, "fingerprint": fingerprint }),
            ..Default::default()
        })
        .await;

    match state.db.auth().list_ssh_keys_for_user(user.id).await {
        Ok(list) => match list.iter().find(|k| k.fingerprint == fingerprint) {
            Some(rec) => (StatusCode::CREATED, Json(ssh_key_dto(rec))).into_response(),
            None => (
                StatusCode::CREATED,
                Json(json!({
                    "name": name,
                    "fingerprint": fingerprint,
                    "public_key": normalized,
                })),
            )
                .into_response(),
        },
        Err(e) => hf_error_response(e),
    }
}

async fn handle_delete_my_ssh_key(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let user = match require_session_user(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    match state.db.auth().delete_ssh_key_for_user(user.id, id).await {
        Ok(true) => {
            let _ = state
                .db
                .audit()
                .record(NewAuditEvent {
                    actor_user_id: Some(user.id),
                    action: "ssh_key.delete".to_string(),
                    status_code: 200,
                    detail: json!({ "key_id": id.to_string() }),
                    ..Default::default()
                })
                .await;
            Json(json!({ "deleted": true, "id": id.to_string() })).into_response()
        }
        Ok(false) => hf_error_response(NeoHubError::NotFound("SSH key not found".into())),
        Err(e) => hf_error_response(e),
    }
}

// Regression tests: robot create -> list -> token issue -> delete (cascade).
#[cfg(test)]
mod robot_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use neohub_db::{AccessTracker, Database};
    use neohub_hf_api::auth::hash_password;
    use neohub_storage::CasStore;
    use neohub_types::NeoHubConfig;
    use std::sync::Arc;
    use std::time::Duration;
    use tower::ServiceExt;

    async fn test_state() -> (HfAppState, tempfile::TempDir) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut cfg = NeoHubConfig::default();
        cfg.auth.admin_token = Some("nh_admin_secret_test".into());
        cfg.database.url = format!("sqlite://{}/meta.db?mode=rwc", tmp.path().display());
        cfg.storage.backend = "fs".into();
        cfg.storage.fs_root = tmp.path().join("cas").display().to_string();

        let db = Database::connect_and_migrate(&cfg.database.url, 4, 2)
            .await
            .expect("db");
        let cas = CasStore::from_config(&cfg.storage).expect("cas");
        let tracker = AccessTracker::spawn(db.clone(), Duration::from_secs(60));
        let state = HfAppState::new(Arc::new(cfg), db, cas, tracker);

        let admin_hash = hash_password("correct-horse").expect("hash");
        state
            .db
            .auth()
            .create_user("admin", None, &admin_hash, true)
            .await
            .expect("create admin");

        (state, tmp)
    }

    async fn send(
        state: &HfAppState,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, serde_json::Value) {
        send_raw(state, method, path, body, true).await
    }

    async fn send_unauth(
        state: &HfAppState,
        method: &str,
        path: &str,
    ) -> (StatusCode, serde_json::Value) {
        send_raw(state, method, path, None, false).await
    }

    async fn send_raw(
        state: &HfAppState,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
        with_admin_token: bool,
    ) -> (StatusCode, serde_json::Value) {
        let app = admin_router(state.clone());
        let mut builder = Request::builder().method(method).uri(path);
        if with_admin_token {
            builder = builder.header("authorization", "Bearer nh_admin_secret_test");
        }
        let req = match body {
            Some(b) => {
                builder = builder.header("content-type", "application/json");
                builder
                    .body(Body::from(b.to_string()))
                    .expect("request body")
            }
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

    fn admin_scopes() -> serde_json::Value {
        serde_json::json!({ "public_proxy_read": true })
    }

    #[tokio::test]
    async fn robot_endpoint_requires_admin() {
        let (state, _tmp) = test_state().await;
        let (status, _) = send_unauth(&state, "GET", "/api/v1/admin/robots").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn robot_lifecycle_create_list_issue_delete_cascade() {
        let (state, _tmp) = test_state().await;

        // 1. Create robot with an initial scoped token
        let (status, created) = send(
            &state,
            "POST",
            "/api/v1/admin/robots",
            Some(serde_json::json!({
                "name": "ci-bot",
                "description": "CI deploy bot",
                "scopes": admin_scopes()
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "create: {created}");
        let robot = &created["robot"];
        assert_eq!(robot["name"], "ci-bot");
        assert_eq!(robot["is_robot"], true);
        assert_eq!(robot["token_count"], 1);
        let robot_id = robot["id"].as_str().expect("robot id").to_string();
        let token = created["token"]["token"].as_str().expect("plaintext");
        assert!(token.starts_with("nh_r_"), "robot token prefix: {token}");
        assert_eq!(created["token"]["name"], "ci-bot");

        // 2. List robots
        let (status, list) = send(&state, "GET", "/api/v1/admin/robots", None).await;
        assert_eq!(status, StatusCode::OK);
        let arr = list.as_array().expect("robot list");
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["name"], "ci-bot");
        assert_eq!(arr[0]["description"], "CI deploy bot");
        assert_eq!(arr[0]["token_count"], 1);

        // 3. Issue a second token
        let (status, issued) = send(
            &state,
            "POST",
            &format!("/api/v1/admin/robots/{robot_id}/tokens"),
            Some(serde_json::json!({ "name": "ci-bot-second" })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "issue: {issued}");
        assert!(issued["token"].as_str().unwrap().starts_with("nh_r_"));
        let token2_id = issued["id"].as_str().expect("token id").to_string();

        // 4. Admin-scoped robot tokens are rejected
        let (status, _) = send(
            &state,
            "POST",
            &format!("/api/v1/admin/robots/{robot_id}/tokens"),
            Some(serde_json::json!({ "name": "bad", "scopes": { "is_admin": true } })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // 5. Revoke the second token
        let (status, revoked) = send(
            &state,
            "DELETE",
            &format!("/api/v1/admin/robots/{robot_id}/tokens/{token2_id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "revoke: {revoked}");
        assert_eq!(revoked["revoked"], true);

        // 6. Tokens from another owner cannot be revoked via robot endpoint
        let (_, stray) = send(
            &state,
            "POST",
            "/api/v1/admin/tokens",
            Some(serde_json::json!({ "name": "stray", "scopes": {} })),
        )
        .await;
        let stray_id = stray["id"].as_str().expect("stray token id").to_string();
        let (status, _) = send(
            &state,
            "DELETE",
            &format!("/api/v1/admin/robots/{robot_id}/tokens/{stray_id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // 7. Delete robot -> cascade removes its tokens
        let (status, deleted) = send(
            &state,
            "DELETE",
            &format!("/api/v1/admin/robots/{robot_id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "delete: {deleted}");
        assert_eq!(deleted["deleted"], true);

        let (_, list) = send(&state, "GET", "/api/v1/admin/robots", None).await;
        assert_eq!(list.as_array().expect("empty list").len(), 0);
        let tokens = state.db.auth().list_tokens().await.expect("list tokens");
        // Only the unrelated human token survives the cascade.
        assert_eq!(tokens.len(), 1, "robot tokens must cascade-delete");
    }

    #[tokio::test]
    async fn robot_password_hash_never_matches_and_login_rejected() {
        let (state, _tmp) = test_state().await;
        state
            .db
            .auth()
            .create_robot("svc-bot", None)
            .await
            .expect("create robot");

        // web_auth password login requires is_sys_admin -> robots cannot log in
        let res =
            crate::web_auth::authenticate_login(&state, "password", "svc-bot", "anything", "")
                .await;
        assert!(res.is_err(), "robots must not be able to password-login");

        // Direct password check also fails against the sentinel hash
        let user = state
            .db
            .auth()
            .get_user_by_username("svc-bot")
            .await
            .expect("robot")
            .expect("exists");
        assert!(user.is_robot);
        assert!(!user.is_sys_admin);
        assert!(!neohub_hf_api::auth::verify_password(
            "",
            &user.password_hash
        ));
        assert!(!neohub_hf_api::auth::verify_password(
            "anything",
            &user.password_hash
        ));
    }

    #[tokio::test]
    async fn self_service_ssh_key_rest_endpoints_enforce_session_and_ownership() {
        let (state, _tmp) = test_state().await;
        // Non-admin user alice with her own valid session cookie.
        state
            .db
            .auth()
            .create_user("alice", None, "!disabled-test", false)
            .await
            .unwrap();
        let admin_sc = crate::web_auth::sign_session_cookie(&state, "admin", true, false);
        let alice_sc = crate::web_auth::sign_session_cookie(&state, "alice", false, false);
        let cookie_pair = |sc: &str| sc.split(';').next().unwrap_or("").to_string();

        let send_with_cookie =
            |method: &str, path: String, cookie: String, body: Option<serde_json::Value>| {
                let app = admin_router(state.clone());
                let builder = Request::builder()
                    .method(method)
                    .uri(path)
                    .header("cookie", cookie);
                let req = if let Some(b) = body {
                    builder
                        .header("content-type", "application/json")
                        .body(Body::from(b.to_string()))
                        .unwrap()
                } else {
                    builder.body(Body::empty()).unwrap()
                };
                async move {
                    let resp = app.oneshot(req).await.unwrap();
                    let status = resp.status();
                    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                        .await
                        .unwrap();
                    let val = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
                    (status, val)
                }
            };

        // Unauthenticated GET is rejected with 401.
        let (st, _) = send_unauth(&state, "GET", "/api/v1/self/ssh-keys").await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // Invalid public key -> 400.
        let (st, _) = send_with_cookie(
            "POST",
            "/api/v1/self/ssh-keys".into(),
            cookie_pair(&admin_sc),
            Some(json!({ "name": "bad", "public_key": "not-a-key" })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Generate a real OpenSSH public key via ssh-keygen if available, else pure Rust host key.
        let host_key = crate::ssh_git::generate_ed25519_key().unwrap();
        let openssh_line = host_key.public_key().to_openssh().unwrap();

        // Valid POST -> 201 Created.
        let (st, created) = send_with_cookie(
            "POST",
            "/api/v1/self/ssh-keys".into(),
            cookie_pair(&admin_sc),
            Some(json!({ "name": "laptop", "public_key": openssh_line })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "body: {created}");
        let key_id = created["id"].as_str().unwrap().to_string();
        assert!(created["fingerprint"]
            .as_str()
            .unwrap()
            .starts_with("SHA256:"));

        // Duplicate fingerprint -> 409 Conflict.
        let (st, _) = send_with_cookie(
            "POST",
            "/api/v1/self/ssh-keys".into(),
            cookie_pair(&admin_sc),
            Some(json!({ "name": "dup", "public_key": openssh_line })),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);

        // Alice cannot see admin's key in her list and cannot delete it.
        let (st, alice_list) = send_with_cookie(
            "GET",
            "/api/v1/self/ssh-keys".into(),
            cookie_pair(&alice_sc),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(alice_list.as_array().unwrap().is_empty());
        let (st, _) = send_with_cookie(
            "DELETE",
            format!("/api/v1/self/ssh-keys/{key_id}"),
            cookie_pair(&alice_sc),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // Admin deletes her own key -> 200, list becomes empty.
        let (st, _) = send_with_cookie(
            "DELETE",
            format!("/api/v1/self/ssh-keys/{key_id}"),
            cookie_pair(&admin_sc),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let (_, admin_list) = send_with_cookie(
            "GET",
            "/api/v1/self/ssh-keys".into(),
            cookie_pair(&admin_sc),
            None,
        )
        .await;
        assert!(admin_list.as_array().unwrap().is_empty());
    }
}
