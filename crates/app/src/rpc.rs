use dioxus::prelude::*;
#[cfg(feature = "server")]
use neohub_types::RepoKind;
use neohub_types::{
    AuditEvent, CreateSyncJobRequest, DashboardStatsDto, Project, Repository, SyncJob, Upstream,
    UpstreamProbeResult,
};
use serde::{Deserialize, Serialize};
#[cfg(feature = "server")]
use uuid::Uuid;

#[cfg(feature = "server")]
#[derive(Clone)]
pub struct UiContext {
    pub state: neohub_hf_api::HfAppState,
}

#[cfg(feature = "server")]
static UI_CTX: std::sync::OnceLock<UiContext> = std::sync::OnceLock::new();

#[cfg(feature = "server")]
pub fn init_ui_context(ctx: UiContext) {
    let _ = UI_CTX.set(ctx);
}

#[cfg(feature = "server")]
fn get_ctx() -> Result<&'static UiContext, ServerFnError> {
    UI_CTX
        .get()
        .ok_or_else(|| ServerFnError::new("missing NeoHub UI server context"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoDetailDto {
    pub repo: Repository,
    pub files: Vec<RepoFileDto>,
    pub readme_html: Option<String>,
    pub commit_oid: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoFileDto {
    pub file_path: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub is_lfs: bool,
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateUpstreamInput {
    pub name: String,
    pub kind: String,
    pub endpoint_url: String,
    pub priority: i32,
    pub is_enabled: bool,
    pub auth_token: Option<String>,
}

#[get("/api/ui/dashboard")]
pub async fn fetch_dashboard() -> Result<DashboardStatsDto, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let st = &ctx.state;
        let (total_repos, pinned_repos) = st
            .db
            .repos()
            .count_summary()
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        let (ready_blobs, used_bytes, _staging, _pinned) = st
            .db
            .blobs()
            .storage_totals()
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        let capacity = st.cas.capacity_bytes().max(1);
        let used_pct = (used_bytes as f64 / capacity as f64 * 100.0).min(100.0);
        let (pending_jobs, running_jobs) = st
            .db
            .sync_jobs()
            .status_counts()
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;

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
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[get("/api/ui/repos")]
pub async fn fetch_repos(
    kind: Option<String>,
    search: Option<String>,
) -> Result<Vec<Repository>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        use std::str::FromStr;
        let ctx = get_ctx()?;
        let repo_kind = kind
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "all")
            .and_then(|s| RepoKind::from_str(s).ok());
        ctx.state
            .db
            .repos()
            .list(repo_kind, search.as_deref(), 100)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[get("/api/ui/repo-detail")]
pub async fn fetch_repo_detail(
    repo_type: String,
    ns: String,
    repo: String,
) -> Result<RepoDetailDto, ServerFnError> {
    #[cfg(feature = "server")]
    {
        use std::str::FromStr;
        let ctx = get_ctx()?;
        let kind = RepoKind::from_str(&repo_type).unwrap_or(RepoKind::Model);
        let r = ctx
            .state
            .db
            .repos()
            .get_by_ns_name(&ns, kind, &repo)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?
            .ok_or_else(|| ServerFnError::new("repository not found"))?;
        let rev = ctx
            .state
            .db
            .repos()
            .get_revision(r.id, &r.default_branch)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        let (commit_oid, entries) = match rev {
            Some(rv) => (
                Some(rv.commit_oid),
                ctx.state
                    .db
                    .repos()
                    .list_tree_entries(rv.id)
                    .await
                    .unwrap_or_default(),
            ),
            None => (None, vec![]),
        };
        let mut readme_html = None;
        let mut files = Vec::with_capacity(entries.len());
        for e in entries {
            let ready = e.storage_state == Some(neohub_types::BlobState::Ready);
            if ready && e.file_path.eq_ignore_ascii_case("README.md") && readme_html.is_none() {
                if let Ok(bytes) =
                    neohub_storage::read_small_blob(&ctx.state.cas, &e.blob_sha256, 512 * 1024)
                        .await
                {
                    let md = String::from_utf8_lossy(&bytes);
                    readme_html = Some(render_markdown_safe(&md));
                }
            }
            files.push(RepoFileDto {
                file_path: e.file_path,
                size_bytes: e.size_bytes,
                sha256: e.blob_sha256,
                is_lfs: e.is_lfs,
                ready,
            });
        }
        Ok(RepoDetailDto {
            repo: r,
            files,
            readme_html,
            commit_oid,
        })
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[cfg(feature = "server")]
fn render_markdown_safe(md: &str) -> String {
    use pulldown_cmark::{html, Options, Parser};
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    let parser = Parser::new_ext(md, opts);
    let mut out = String::new();
    html::push_html(&mut out, parser);
    // Strip raw <script> tags as basic defense-in-depth
    out.replace("<script", "&lt;script")
        .replace("</script>", "&lt;/script&gt;")
}

#[post("/api/ui/repo-pin")]
pub async fn toggle_repo_pin(repo_id: String, pinned: bool) -> Result<(), ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let id = Uuid::parse_str(&repo_id).map_err(|e| ServerFnError::new(e.to_string()))?;
        ctx.state
            .db
            .repos()
            .set_pinned(id, pinned)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[get("/api/ui/sync-jobs")]
pub async fn fetch_sync_jobs() -> Result<Vec<SyncJob>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        ctx.state
            .db
            .sync_jobs()
            .list(100)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/prewarm")]
pub async fn trigger_prewarm(req: CreateSyncJobRequest) -> Result<SyncJob, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let payload = neohub_types::SyncJobPayload {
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
        ctx.state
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
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/sync-job-cancel")]
pub async fn cancel_sync_job(job_id: String) -> Result<bool, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let id = Uuid::parse_str(&job_id).map_err(|e| ServerFnError::new(e.to_string()))?;
        ctx.state
            .db
            .sync_jobs()
            .cancel(id)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/sync-job-retry")]
pub async fn retry_sync_job(job_id: String) -> Result<bool, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let id = Uuid::parse_str(&job_id).map_err(|e| ServerFnError::new(e.to_string()))?;
        ctx.state
            .db
            .sync_jobs()
            .retry(id)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[get("/api/ui/upstreams")]
pub async fn fetch_upstreams() -> Result<Vec<Upstream>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        ctx.state
            .db
            .upstreams()
            .list_all()
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/upstreams")]
pub async fn save_upstream(input: CreateUpstreamInput) -> Result<Upstream, ServerFnError> {
    #[cfg(feature = "server")]
    {
        use std::str::FromStr;
        let ctx = get_ctx()?;
        let kind = neohub_types::UpstreamKind::from_str(&input.kind)
            .unwrap_or(neohub_types::UpstreamKind::HuggingFace);
        ctx.state
            .db
            .upstreams()
            .upsert(
                &input.name,
                kind,
                &input.endpoint_url,
                input.auth_token.as_deref().filter(|s| !s.is_empty()),
                input.priority,
                input.is_enabled,
                16,
            )
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[post("/api/ui/upstream-probe")]
pub async fn probe_upstream(id: String) -> Result<UpstreamProbeResult, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let uid = Uuid::parse_str(&id).map_err(|e| ServerFnError::new(e.to_string()))?;
        let up = ctx
            .state
            .db
            .upstreams()
            .get_by_id(uid)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?
            .ok_or_else(|| ServerFnError::new("upstream not found"))?;
        let start = std::time::Instant::now();
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        let res = client.get(&up.endpoint_url).send().await;
        let latency_ms = start.elapsed().as_millis() as u64;
        let (healthy, status_code, error) = match res {
            Ok(r) => (r.status().as_u16() < 500, Some(r.status().as_u16()), None),
            Err(e) => (false, None, Some(e.to_string())),
        };
        let health = if healthy {
            neohub_types::UpstreamHealth::Healthy
        } else {
            neohub_types::UpstreamHealth::Down
        };
        let _ = ctx.state.db.upstreams().set_health(uid, health).await;
        Ok(UpstreamProbeResult {
            name: up.name,
            endpoint_url: up.endpoint_url,
            healthy,
            latency_ms,
            status_code,
            error,
        })
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[get("/api/ui/projects")]
pub async fn fetch_projects() -> Result<Vec<Project>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        ctx.state
            .db
            .projects()
            .list_all()
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[get("/api/ui/audit")]
pub async fn fetch_audit_events(action: Option<String>) -> Result<Vec<AuditEvent>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        ctx.state
            .db
            .audit()
            .list(action.as_deref(), None, 100)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenSummaryDto {
    pub id: String,
    pub name: String,
    pub token_prefix: String,
    pub is_admin: bool,
    pub public_proxy_read: bool,
    pub created_at: String,
}

#[get("/api/ui/tokens")]
pub async fn fetch_tokens() -> Result<Vec<TokenSummaryDto>, ServerFnError> {
    #[cfg(feature = "server")]
    {
        let ctx = get_ctx()?;
        let tokens = ctx
            .state
            .db
            .auth()
            .list_tokens()
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        Ok(tokens
            .into_iter()
            .map(|t| TokenSummaryDto {
                id: t.id.to_string(),
                name: t.name,
                token_prefix: t.token_prefix,
                is_admin: t.scopes.is_admin,
                public_proxy_read: t.scopes.public_proxy_read,
                created_at: neohub_types::format_ts_utc(t.created_at),
            })
            .collect())
    }
    #[cfg(not(feature = "server"))]
    {
        unreachable!()
    }
}
