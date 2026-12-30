use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::Utc;
use neohub_db::repos::audit::NewAuditEvent;
use neohub_hf_api::auth::{self, AuthContext};
use neohub_hf_api::{hf_error_response, HfAppState};
use neohub_storage::run_gc_cycle;
use neohub_types::{
    BlobState, CacheStatus, CreateSyncJobRequest, CreateSyncJobResponse, IssueTokenRequest,
    IssueTokenResponse, NeoHubError, RepoKind, RepoStatusDto, SyncJobPayload, UpstreamKind,
};
use serde::Deserialize;
use serde_json::json;
use std::str::FromStr;
use std::time::Duration;
use uuid::Uuid;

pub fn admin_router(state: HfAppState) -> Router {
    Router::new()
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
            "/api/v1/admin/repos/{ns}/{repo}/status",
            get(handle_repo_status),
        )
        .route(
            "/api/v1/admin/repos/{ns}/{repo}/pin",
            post(handle_pin_repo).delete(handle_unpin_repo),
        )
        .route(
            "/api/v1/admin/tokens",
            get(handle_list_tokens).post(handle_issue_token),
        )
        .route("/api/v1/admin/tokens/{id}", delete(handle_revoke_token))
        .route("/api/v1/admin/gc/run", post(handle_gc_run))
        .route(
            "/api/v1/admin/upstreams",
            get(handle_list_upstreams).post(handle_upsert_upstream),
        )
        .route(
            "/api/v1/admin/upstreams/{id}/probe",
            post(handle_probe_upstream),
        )
        .with_state(state)
}

async fn require_admin(state: &HfAppState, headers: &HeaderMap) -> Result<AuthContext, Response> {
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
    let repo = match state.db.repos().get_by_ns_name(&ns, kind, &repo_name).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return Json(RepoStatusDto {
                namespace: ns,
                repo: repo_name,
                repo_type: kind,
                requested_revision: q.revision,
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
            })
            .into_response();
        }
        Err(e) => return hf_error_response(e),
    };

    let rev = state
        .db
        .repos()
        .get_revision(repo.id, &q.revision)
        .await
        .ok()
        .flatten();
    let Some(rv) = rev else {
        return Json(RepoStatusDto {
            namespace: ns,
            repo: repo_name,
            repo_type: kind,
            requested_revision: q.revision,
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
        })
        .into_response();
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

    Json(RepoStatusDto {
        namespace: ns,
        repo: repo_name,
        repo_type: kind,
        requested_revision: q.revision,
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
    .into_response()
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

#[derive(Debug, Deserialize)]
struct UpsertUpstreamBody {
    name: String,
    #[serde(default)]
    kind: UpstreamKind,
    endpoint_url: String,
    #[serde(default)]
    auth_token: Option<String>,
    #[serde(default = "default_prio")]
    priority: i32,
    #[serde(default = "default_true")]
    is_enabled: bool,
    #[serde(default = "default_conc")]
    concurrency_limit: i32,
}

fn default_prio() -> i32 {
    100
}
fn default_true() -> bool {
    true
}
fn default_conc() -> i32 {
    16
}

async fn handle_upsert_upstream(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Json(req): Json<UpsertUpstreamBody>,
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
