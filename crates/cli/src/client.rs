use anyhow::{anyhow, Context, Result};
use neohub_types::{
    AccessTokenRecord, AuditEvent, CreateProjectRequest, CreateSyncJobRequest,
    CreateSyncJobResponse, DashboardStatsDto, GcReport, HealthResponse, HfRepoListItem,
    HfWhoamiResponse, IssueTokenRequest, IssueTokenResponse, Project, RepoKind, RepoStatusDto,
    Repository, SyncJob, UpsertUpstreamRequest, Upstream, UpstreamProbeResult,
};
use reqwest::{Client, Method, Response};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::time::Duration;
use url::Url;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct NeoHubClient {
    http: Client,
    base_url: Url,
    token: Option<String>,
}

impl NeoHubClient {
    pub fn new(endpoint: &str, token: Option<String>, timeout_secs: u64) -> Result<Self> {
        let trimmed = endpoint.trim().trim_end_matches('/');
        let base_url =
            Url::parse(trimmed).with_context(|| format!("invalid NeoHub endpoint: {endpoint}"))?;
        let http = Client::builder()
            .timeout(Duration::from_secs(timeout_secs.max(1)))
            .build()
            .context("failed to build HTTP client")?;
        let clean_token = token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        Ok(Self {
            http,
            base_url,
            token: clean_token,
        })
    }

    pub fn endpoint(&self) -> &str {
        self.base_url.as_str()
    }

    fn url_for(&self, segments: &[&str]) -> Result<Url> {
        let mut url = self.base_url.clone();
        {
            let mut segs = url
                .path_segments_mut()
                .map_err(|_| anyhow!("endpoint URL cannot be a base: {}", self.base_url))?;
            segs.pop_if_empty();
            for s in segments {
                segs.push(s);
            }
        }
        Ok(url)
    }

    fn request(&self, method: Method, url: Url) -> reqwest::RequestBuilder {
        let mut req = self.http.request(method, url);
        if let Some(tok) = &self.token {
            req = req.bearer_auth(tok);
        }
        req
    }

    async fn decode_response<T: DeserializeOwned>(&self, resp: Response) -> Result<T> {
        let status = resp.status();
        let body = resp.text().await.context("failed reading response body")?;
        if !status.is_success() {
            let msg = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| body.trim().to_string());
            return Err(anyhow!("HTTP {status}: {msg}"));
        }
        serde_json::from_str::<T>(&body)
            .with_context(|| format!("failed to parse JSON response: {}", truncate(&body, 300)))
    }

    pub async fn health(&self) -> Result<HealthResponse> {
        let url = self.url_for(&["healthz"])?;
        let resp = self.request(Method::GET, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn whoami(&self) -> Result<HfWhoamiResponse> {
        let url = self.url_for(&["api", "whoami-v2"])?;
        let resp = self.request(Method::GET, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn dashboard(&self) -> Result<DashboardStatsDto> {
        let url = self.url_for(&["api", "v1", "admin", "dashboard"])?;
        let resp = self.request(Method::GET, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn list_repos(
        &self,
        kind: Option<RepoKind>,
        search: Option<&str>,
        limit: Option<i64>,
    ) -> Result<Vec<Repository>> {
        let mut url = self.url_for(&["api", "v1", "admin", "repos"])?;
        {
            let mut q = url.query_pairs_mut();
            if let Some(k) = kind {
                q.append_pair("kind", k.as_db_str());
            }
            if let Some(s) = search.filter(|s| !s.is_empty()) {
                q.append_pair("search", s);
            }
            if let Some(l) = limit {
                q.append_pair("limit", &l.to_string());
            }
        }
        let resp = self.request(Method::GET, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn list_public_repos(
        &self,
        kind: RepoKind,
        search: Option<&str>,
        limit: Option<i64>,
    ) -> Result<Vec<HfRepoListItem>> {
        let mut url = self.url_for(&["api", kind.api_segment()])?;
        {
            let mut q = url.query_pairs_mut();
            if let Some(s) = search.filter(|s| !s.is_empty()) {
                q.append_pair("search", s);
            }
            if let Some(l) = limit {
                q.append_pair("limit", &l.to_string());
            }
        }
        let resp = self.request(Method::GET, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn repo_status(
        &self,
        ns: &str,
        repo: &str,
        revision: &str,
        repo_type: RepoKind,
    ) -> Result<RepoStatusDto> {
        let mut url = self.url_for(&["api", "v1", "admin", "repos", ns, repo, "status"])?;
        url.query_pairs_mut()
            .append_pair("revision", revision)
            .append_pair("repo_type", repo_type.as_db_str());
        let resp = self.request(Method::GET, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn set_repo_pin(
        &self,
        ns: &str,
        repo: &str,
        repo_type: RepoKind,
        pinned: bool,
    ) -> Result<Value> {
        let mut url = self.url_for(&["api", "v1", "admin", "repos", ns, repo, "pin"])?;
        url.query_pairs_mut()
            .append_pair("repo_type", repo_type.as_db_str());
        let method = if pinned { Method::POST } else { Method::DELETE };
        let resp = self.request(method, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn create_sync_job(
        &self,
        req: &CreateSyncJobRequest,
    ) -> Result<CreateSyncJobResponse> {
        let url = self.url_for(&["api", "v1", "admin", "sync-jobs"])?;
        let resp = self.request(Method::POST, url).json(req).send().await?;
        self.decode_response(resp).await
    }

    pub async fn list_sync_jobs(&self) -> Result<Vec<SyncJob>> {
        let url = self.url_for(&["api", "v1", "admin", "sync-jobs"])?;
        let resp = self.request(Method::GET, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn get_sync_job(&self, id: Uuid) -> Result<SyncJob> {
        let id_s = id.to_string();
        let url = self.url_for(&["api", "v1", "admin", "sync-jobs", &id_s])?;
        let resp = self.request(Method::GET, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn cancel_sync_job(&self, id: Uuid) -> Result<Value> {
        let id_s = id.to_string();
        let url = self.url_for(&["api", "v1", "admin", "sync-jobs", &id_s, "cancel"])?;
        let resp = self.request(Method::POST, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn retry_sync_job(&self, id: Uuid) -> Result<Value> {
        let id_s = id.to_string();
        let url = self.url_for(&["api", "v1", "admin", "sync-jobs", &id_s, "retry"])?;
        let resp = self.request(Method::POST, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn list_projects(&self) -> Result<Vec<Project>> {
        let url = self.url_for(&["api", "v1", "admin", "projects"])?;
        let resp = self.request(Method::GET, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn create_project(&self, req: &CreateProjectRequest) -> Result<Project> {
        let url = self.url_for(&["api", "v1", "admin", "projects"])?;
        let resp = self.request(Method::POST, url).json(req).send().await?;
        self.decode_response(resp).await
    }

    pub async fn list_tokens(&self) -> Result<Vec<AccessTokenRecord>> {
        let url = self.url_for(&["api", "v1", "admin", "tokens"])?;
        let resp = self.request(Method::GET, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn issue_token(&self, req: &IssueTokenRequest) -> Result<IssueTokenResponse> {
        let url = self.url_for(&["api", "v1", "admin", "tokens"])?;
        let resp = self.request(Method::POST, url).json(req).send().await?;
        self.decode_response(resp).await
    }

    pub async fn revoke_token(&self, id: Uuid) -> Result<Value> {
        let id_s = id.to_string();
        let url = self.url_for(&["api", "v1", "admin", "tokens", &id_s])?;
        let resp = self.request(Method::DELETE, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn list_upstreams(&self) -> Result<Vec<Upstream>> {
        let url = self.url_for(&["api", "v1", "admin", "upstreams"])?;
        let resp = self.request(Method::GET, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn upsert_upstream(&self, req: &UpsertUpstreamRequest) -> Result<Upstream> {
        let url = self.url_for(&["api", "v1", "admin", "upstreams"])?;
        let resp = self.request(Method::POST, url).json(req).send().await?;
        self.decode_response(resp).await
    }

    pub async fn probe_upstream(&self, id: Uuid) -> Result<UpstreamProbeResult> {
        let id_s = id.to_string();
        let url = self.url_for(&["api", "v1", "admin", "upstreams", &id_s, "probe"])?;
        let resp = self.request(Method::POST, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn run_gc(&self) -> Result<GcReport> {
        let url = self.url_for(&["api", "v1", "admin", "gc", "run"])?;
        let resp = self.request(Method::POST, url).send().await?;
        self.decode_response(resp).await
    }

    pub async fn list_audit_events(
        &self,
        action: Option<&str>,
        project: Option<&str>,
        limit: Option<i64>,
    ) -> Result<Vec<AuditEvent>> {
        let mut url = self.url_for(&["api", "v1", "admin", "audit"])?;
        {
            let mut q = url.query_pairs_mut();
            if let Some(a) = action.filter(|s| !s.is_empty()) {
                q.append_pair("action", a);
            }
            if let Some(p) = project.filter(|s| !s.is_empty()) {
                q.append_pair("project", p);
            }
            if let Some(l) = limit {
                q.append_pair("limit", &l.to_string());
            }
        }
        let resp = self.request(Method::GET, url).send().await?;
        self.decode_response(resp).await
    }
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        s
    } else {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        &s[..end]
    }
}
