use crate::models::{
    CacheStatus, JobStatus, JobType, ModelInspectMeta, ProjectKind, ProjectVisibility, RepoKind,
    TokenScopes, UpstreamKind,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub site_id: String,
    pub db_dialect: String,
    pub storage_backend: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSyncJobRequest {
    pub job_type: JobType,
    #[serde(default)]
    pub repo_type: RepoKind,
    pub namespace: String,
    pub repo: String,
    #[serde(default = "default_revision")]
    pub revision: String,
    #[serde(default)]
    pub allow_patterns: Vec<String>,
    #[serde(default)]
    pub ignore_patterns: Vec<String>,
    #[serde(default)]
    pub pin: bool,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub source_upstream: Option<String>,
    #[serde(default)]
    pub target_upstream: Option<String>,
    #[serde(default)]
    pub bundle_path: Option<String>,
}

fn default_revision() -> String {
    "main".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSyncJobResponse {
    pub job_id: Uuid,
    pub status: JobStatus,
    pub resolved_commit_oid: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoStatusDto {
    pub namespace: String,
    pub repo: String,
    pub repo_type: RepoKind,
    pub requested_revision: String,
    pub commit_oid: Option<String>,
    pub cache_status: CacheStatus,
    pub is_pinned: bool,
    pub cached_bytes: u64,
    pub total_bytes: u64,
    pub progress_pct: f64,
    pub files_ready: u64,
    pub files_total: u64,
    pub model_meta: ModelInspectMeta,
    pub last_synced_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueTokenRequest {
    pub name: String,
    #[serde(default)]
    pub ttl_seconds: Option<i64>,
    #[serde(default)]
    pub scopes: TokenScopes,
    #[serde(default)]
    pub user_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueTokenResponse {
    pub id: Uuid,
    pub name: String,
    pub token_prefix: String,
    pub token: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

// ── Robot Accounts (CI / automation machine identities) ──

/// A robot is a `users` row with `is_robot = 1`; it authenticates exclusively
/// via scoped access tokens (`nh_r_*`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RobotAccountSummary {
    pub id: Uuid,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub is_robot: bool,
    pub created_at: DateTime<Utc>,
    pub token_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRobotAccountRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// When present, an initial scoped token is issued atomically with the
    /// robot account and returned once in the response (plaintext shown once).
    #[serde(default)]
    pub scopes: Option<TokenScopes>,
    /// Name for the initial token; defaults to the robot's name.
    #[serde(default)]
    pub token_name: Option<String>,
    /// TTL for the initial token in seconds (omit = non-expiring).
    #[serde(default)]
    pub ttl_seconds: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRobotAccountResponse {
    pub robot: RobotAccountSummary,
    /// Plaintext of the optionally issued initial token — shown exactly once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<IssueTokenResponse>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardStatsDto {
    pub site_id: String,
    pub db_dialect: String,
    pub storage_backend: String,
    pub total_repos: u64,
    pub pinned_repos: u64,
    pub total_blobs_ready: u64,
    pub storage_used_bytes: u64,
    pub storage_capacity_bytes: u64,
    pub storage_used_pct: f64,
    pub gc_high_watermark_pct: u8,
    pub gc_low_watermark_pct: u8,
    pub cache_hit_bytes_total: u64,
    pub upstream_fetch_bytes_total: u64,
    pub singleflight_coalesced_total: u64,
    pub active_transfers: u64,
    pub cache_hit_ratio_pct: f64,
    pub pending_jobs: u64,
    pub running_jobs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GcReport {
    pub evicted_blobs: u64,
    pub evicted_bytes: u64,
    pub removed_staging_files: u64,
    pub used_bytes_before: u64,
    pub used_bytes_after: u64,
    pub capacity_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpstreamProbeResult {
    pub name: String,
    pub endpoint_url: String,
    pub healthy: bool,
    pub latency_ms: u64,
    pub status_code: Option<u16>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateProjectRequest {
    pub name: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default = "default_project_visibility")]
    pub visibility: ProjectVisibility,
    #[serde(default = "default_project_kind")]
    pub kind: ProjectKind,
    #[serde(default)]
    pub quota_limit_bytes: Option<i64>,
}

fn default_project_visibility() -> ProjectVisibility {
    ProjectVisibility::Private
}

fn default_project_kind() -> ProjectKind {
    ProjectKind::Hosted
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertUpstreamRequest {
    pub name: String,
    #[serde(default)]
    pub kind: UpstreamKind,
    pub endpoint_url: String,
    #[serde(default)]
    pub auth_token: Option<String>,
    #[serde(default = "default_upstream_priority")]
    pub priority: i32,
    #[serde(default = "default_upstream_enabled")]
    pub is_enabled: bool,
    #[serde(default = "default_upstream_concurrency")]
    pub concurrency_limit: i32,
}

fn default_upstream_priority() -> i32 {
    100
}

fn default_upstream_enabled() -> bool {
    true
}

fn default_upstream_concurrency() -> i32 {
    16
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundleManifest {
    pub version: u32,
    pub exported_at: DateTime<Utc>,
    pub repo_type: RepoKind,
    pub namespace: String,
    pub repo: String,
    pub revision: String,
    pub commit_oid: String,
    pub model_meta: ModelInspectMeta,
    pub files: Vec<BundleFileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundleFileEntry {
    pub file_path: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub is_lfs: bool,
}

// ── Hugging Face Protocol DTOs ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfWhoamiResponse {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    pub name: String,
    pub fullname: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(rename = "emailVerified")]
    pub email_verified: bool,
    #[serde(rename = "isPro")]
    pub is_pro: bool,
    #[serde(rename = "canPay")]
    pub can_pay: bool,
    pub orgs: Vec<HfWhoamiOrg>,
    pub auth: HfWhoamiAuth,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfWhoamiOrg {
    pub name: String,
    #[serde(rename = "roleInOrg")]
    pub role_in_org: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfWhoamiAuth {
    #[serde(rename = "accessToken")]
    pub access_token: HfAccessTokenInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfAccessTokenInfo {
    #[serde(rename = "displayName")]
    pub display_name: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfSibling {
    pub rfilename: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lfs: Option<HfLfsPointer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfLfsPointer {
    pub oid: String,
    pub size: i64,
    #[serde(rename = "pointerSize")]
    pub pointer_size: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfRepoInfo {
    pub id: String,
    #[serde(rename = "modelId", skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    pub sha: String,
    pub private: bool,
    pub disabled: bool,
    pub gated: bool,
    pub downloads: i64,
    pub likes: i64,
    pub tags: Vec<String>,
    #[serde(rename = "cardData", skip_serializing_if = "Option::is_none")]
    pub card_data: Option<serde_json::Value>,
    pub siblings: Vec<HfSibling>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub safetensors: Option<serde_json::Value>,
    #[serde(rename = "createdAt", skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(rename = "lastModified", skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    #[serde(rename = "usedStorage")]
    pub used_storage: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfTreeEntry {
    pub oid: String,
    pub path: String,
    #[serde(rename = "type")]
    pub entry_type: String,
    pub size: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lfs: Option<HfLfsPointer>,
    #[serde(rename = "lastCommit", skip_serializing_if = "Option::is_none")]
    pub last_commit: Option<HfTreeLastCommit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfTreeLastCommit {
    pub id: String,
    pub title: String,
    pub date: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfRepoListItem {
    pub id: String,
    #[serde(rename = "modelId", skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    pub private: bool,
    pub downloads: i64,
    pub likes: i64,
    #[serde(rename = "trendingScore")]
    pub trending_score: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfTreeSize {
    pub path: String,
    pub size: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfGitRefInfo {
    pub name: String,
    #[serde(rename = "ref")]
    pub git_ref: String,
    #[serde(rename = "targetCommit")]
    pub target_commit: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfGitRefs {
    pub branches: Vec<HfGitRefInfo>,
    pub converts: Vec<HfGitRefInfo>,
    pub tags: Vec<HfGitRefInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfCommitAuthor {
    pub user: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfCommitInfo {
    pub id: String,
    pub title: String,
    pub message: String,
    pub authors: Vec<HfCommitAuthor>,
    pub date: String,
}
