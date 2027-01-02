use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

/// Generate a time-ordered RFC 9562 UUIDv7 identifier.
pub fn new_uuid_v7() -> Uuid {
    Uuid::now_v7()
}

/// Format UTC timestamp with fixed millisecond precision for SQLite lexicographical ordering.
pub fn format_ts_utc(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// Parse RFC 3339 UTC timestamp string stored in SQLite.
pub fn parse_ts_utc(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RepoKind {
    #[default]
    Model,
    Dataset,
    Space,
}

impl RepoKind {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Dataset => "dataset",
            Self::Space => "space",
        }
    }

    pub fn api_segment(self) -> &'static str {
        match self {
            Self::Model => "models",
            Self::Dataset => "datasets",
            Self::Space => "spaces",
        }
    }

    pub fn url_prefix(self) -> &'static str {
        match self {
            Self::Model => "",
            Self::Dataset => "datasets/",
            Self::Space => "spaces/",
        }
    }
}

impl fmt::Display for RepoKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_db_str())
    }
}

impl FromStr for RepoKind {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "model" | "models" => Ok(Self::Model),
            "dataset" | "datasets" => Ok(Self::Dataset),
            "space" | "spaces" => Ok(Self::Space),
            other => Err(format!("unknown repo kind: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    #[default]
    ProxyCache,
    Hosted,
    Mirror,
}

impl SyncMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProxyCache => "proxy_cache",
            Self::Hosted => "hosted",
            Self::Mirror => "mirror",
        }
    }
}

impl FromStr for SyncMode {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "proxy_cache" => Ok(Self::ProxyCache),
            "hosted" => Ok(Self::Hosted),
            "mirror" => Ok(Self::Mirror),
            other => Err(format!("unknown sync mode: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlobState {
    Downloading,
    Ready,
    Failed,
    Evicted,
}

impl BlobState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Downloading => "downloading",
            Self::Ready => "ready",
            Self::Failed => "failed",
            Self::Evicted => "evicted",
        }
    }
}

impl FromStr for BlobState {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "downloading" => Ok(Self::Downloading),
            "ready" => Ok(Self::Ready),
            "failed" => Ok(Self::Failed),
            "evicted" => Ok(Self::Evicted),
            other => Err(format!("unknown blob state: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheStatus {
    Ready,
    Partial,
    Downloading,
    Missing,
}

impl CacheStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Partial => "partial",
            Self::Downloading => "downloading",
            Self::Missing => "missing",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobType {
    Prewarm,
    ReplicatePull,
    ReplicatePush,
    BundleImport,
    Gc,
}

impl JobType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prewarm => "prewarm",
            Self::ReplicatePull => "replicate_pull",
            Self::ReplicatePush => "replicate_push",
            Self::BundleImport => "bundle_import",
            Self::Gc => "gc",
        }
    }
}

impl FromStr for JobType {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "prewarm" => Ok(Self::Prewarm),
            "replicate_pull" => Ok(Self::ReplicatePull),
            "replicate_push" => Ok(Self::ReplicatePush),
            "bundle_import" => Ok(Self::BundleImport),
            "gc" => Ok(Self::Gc),
            other => Err(format!("unknown job type: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

impl FromStr for JobStatus {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "running" => Ok(Self::Running),
            "succeeded" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(format!("unknown job status: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UpstreamKind {
    #[default]
    HuggingFace,
    ModelScope,
    NeoHub,
}

impl UpstreamKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HuggingFace => "huggingface",
            Self::ModelScope => "modelscope",
            Self::NeoHub => "neohub",
        }
    }
}

impl FromStr for UpstreamKind {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "huggingface" | "hf" => Ok(Self::HuggingFace),
            "modelscope" | "ms" => Ok(Self::ModelScope),
            "neohub" | "peer" => Ok(Self::NeoHub),
            other => Err(format!("unknown upstream kind: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UpstreamHealth {
    #[default]
    Healthy,
    Degraded,
    Down,
}

impl UpstreamHealth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Down => "down",
        }
    }
}

impl FromStr for UpstreamHealth {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "healthy" => Ok(Self::Healthy),
            "degraded" => Ok(Self::Degraded),
            "down" => Ok(Self::Down),
            other => Err(format!("unknown upstream health: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProjectVisibility {
    #[default]
    Public,
    Private,
}

impl ProjectVisibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
        }
    }
}

impl FromStr for ProjectVisibility {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "public" => Ok(Self::Public),
            "private" => Ok(Self::Private),
            other => Err(format!("unknown project visibility: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProjectKind {
    #[default]
    Proxy,
    Hosted,
}

impl ProjectKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proxy => "proxy",
            Self::Hosted => "hosted",
        }
    }
}

impl FromStr for ProjectKind {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "proxy" => Ok(Self::Proxy),
            "hosted" => Ok(Self::Hosted),
            other => Err(format!("unknown project kind: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectRole {
    Owner,
    Admin,
    Maintainer,
    Developer,
    Viewer,
    Guest,
}

impl ProjectRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Maintainer => "maintainer",
            Self::Developer => "developer",
            Self::Viewer => "viewer",
            Self::Guest => "guest",
        }
    }

    pub fn rank(self) -> u8 {
        match self {
            Self::Guest | Self::Viewer => 1,
            Self::Developer => 2,
            Self::Maintainer => 3,
            Self::Admin => 4,
            Self::Owner => 5,
        }
    }

    pub fn can_read(self) -> bool {
        self.rank() >= 1
    }

    pub fn can_write(self) -> bool {
        self.rank() >= 2
    }

    pub fn can_manage(self) -> bool {
        self.rank() >= 3
    }
}

impl FromStr for ProjectRole {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "owner" => Ok(Self::Owner),
            "admin" => Ok(Self::Admin),
            "maintainer" => Ok(Self::Maintainer),
            "developer" => Ok(Self::Developer),
            "viewer" => Ok(Self::Viewer),
            "guest" => Ok(Self::Guest),
            other => Err(format!("unknown project role: {other}")),
        }
    }
}

/// Automatically extracted model architecture & VRAM sizing metadata (pure Rust parser output).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ModelInspectMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shard_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub architecture: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_parameters: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameter_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dominant_dtype: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dtype_bytes: BTreeMap<String, u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight_size_gb: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_vram_gb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_gpu_spec: Option<String>,
}

/// Scoped Access Token permissions stored as JSON.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TokenScopes {
    #[serde(default)]
    pub is_admin: bool,
    #[serde(default)]
    pub public_proxy_read: bool,
    #[serde(default)]
    pub global: Vec<String>,
    #[serde(default)]
    pub projects: BTreeMap<String, Vec<String>>,
}

impl TokenScopes {
    pub fn admin() -> Self {
        Self {
            is_admin: true,
            public_proxy_read: true,
            global: vec!["read".into(), "write".into(), "admin".into()],
            projects: BTreeMap::new(),
        }
    }

    pub fn can_read_public(&self) -> bool {
        self.is_admin || self.public_proxy_read || self.global.iter().any(|s| s == "read")
    }

    pub fn can_read_project(&self, project: &str) -> bool {
        if self.is_admin || self.global.iter().any(|s| s == "read" || s == "admin") {
            return true;
        }
        self.projects
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(project))
            .is_some_and(|(_, perms)| {
                perms
                    .iter()
                    .any(|p| p == "read" || p == "write" || p == "admin")
            })
    }

    pub fn can_write_project(&self, project: &str) -> bool {
        if self.is_admin || self.global.iter().any(|s| s == "write" || s == "admin") {
            return true;
        }
        self.projects
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(project))
            .is_some_and(|(_, perms)| perms.iter().any(|p| p == "write" || p == "admin"))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncJobPayload {
    #[serde(default)]
    pub namespace: Option<String>,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub repo_type: Option<RepoKind>,
    #[serde(default)]
    pub allow_patterns: Vec<String>,
    #[serde(default)]
    pub ignore_patterns: Vec<String>,
    #[serde(default)]
    pub pin: bool,
    #[serde(default)]
    pub source_upstream: Option<String>,
    #[serde(default)]
    pub target_upstream: Option<String>,
    #[serde(default)]
    pub bundle_path: Option<String>,
    /// Optional destination project override for replicate jobs:
    /// pull → local project name; push → remote destination organization.
    /// `None` keeps the source namespace (legacy behaviour).
    #[serde(default)]
    pub target_project: Option<String>,
    /// Optional transfer bandwidth cap in kilobits per second (None/<=0 = unlimited).
    #[serde(default)]
    pub bandwidth_kbps: Option<i64>,
    /// Whether an existing destination repository/revision may be overwritten.
    /// `None` preserves legacy jobs, which always overwrite.
    #[serde(default)]
    pub is_overwrite: Option<bool>,
}

// ── Domain Entities ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: Uuid,
    pub username: String,
    pub email: Option<String>,
    #[serde(default, skip_serializing)]
    pub password_hash: String,
    pub is_sys_admin: bool,
    pub is_active: bool,
    /// Machine identity flag: users with `is_robot = true` are CI/automation
    /// identities; they cannot log in (no usable password hash) and are
    /// managed via scoped access tokens only.
    #[serde(default)]
    pub is_robot: bool,
    /// Free-form label describing the account's purpose (robots only; NULL for humans).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessTokenRecord {
    pub id: Uuid,
    pub user_id: Option<Uuid>,
    pub name: String,
    pub token_prefix: String,
    #[serde(default, skip_serializing)]
    pub token_sha256: String,
    pub scopes: TokenScopes,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    pub display_name: String,
    pub visibility: ProjectVisibility,
    pub kind: ProjectKind,
    pub quota_limit_bytes: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectMember {
    pub project_id: Uuid,
    pub user_id: Uuid,
    pub username: Option<String>,
    pub role: ProjectRole,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Upstream {
    pub id: Uuid,
    pub name: String,
    pub kind: UpstreamKind,
    pub endpoint_url: String,
    #[serde(default, skip_serializing)]
    pub auth_token_enc: Option<String>,
    pub priority: i32,
    pub is_enabled: bool,
    pub health_status: UpstreamHealth,
    pub concurrency_limit: i32,
    /// Free-form description shown in the registry management table.
    #[serde(default)]
    pub description: Option<String>,
    /// Basic-auth username paired with `auth_token_enc` as the access secret.
    #[serde(default)]
    pub username: Option<String>,
    /// When true, remote TLS certificates are NOT verified (self-signed peers).
    #[serde(default)]
    pub insecure: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncPolicyType {
    Pull,
    Push,
}

impl SyncPolicyType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pull => "pull",
            Self::Push => "push",
        }
    }
}

impl FromStr for SyncPolicyType {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "pull" => Ok(Self::Pull),
            "push" => Ok(Self::Push),
            other => Err(format!("unknown sync policy type: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncTriggerType {
    Manual,
    Scheduled,
}

impl SyncTriggerType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Scheduled => "scheduled",
        }
    }
}

impl FromStr for SyncTriggerType {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "manual" => Ok(Self::Manual),
            "scheduled" => Ok(Self::Scheduled),
            other => Err(format!("unknown sync trigger type: {other}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncPolicy {
    pub id: Uuid,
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
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_status: Option<String>,
    pub last_message: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Repository {
    pub id: Uuid,
    pub project_id: Uuid,
    pub project_name: String,
    pub name: String,
    pub repo_type: RepoKind,
    pub sync_mode: SyncMode,
    pub upstream_id: Option<Uuid>,
    pub upstream_repo_path: Option<String>,
    pub default_branch: String,
    pub description: Option<String>,
    pub model_meta: ModelInspectMeta,
    pub total_size_bytes: i64,
    pub download_count: i64,
    pub is_pinned: bool,
    pub is_private: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Revision {
    pub id: Uuid,
    pub repository_id: Uuid,
    pub ref_name: String,
    pub commit_oid: String,
    pub parent_commit_oid: Option<String>,
    pub commit_message: Option<String>,
    pub author_name: Option<String>,
    pub is_complete: bool,
    pub upstream_synced_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeEntry {
    pub id: Uuid,
    pub revision_id: Uuid,
    pub file_path: String,
    pub size_bytes: i64,
    pub blob_sha256: String,
    pub is_lfs: bool,
    pub upstream_etag: Option<String>,
    pub storage_state: Option<BlobState>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Blob {
    pub sha256: String,
    pub size_bytes: i64,
    pub storage_state: BlobState,
    pub chunk_size_bytes: i32,
    pub total_chunks: i32,
    pub completed_chunks: i32,
    pub ref_count: i64,
    pub pin_count: i64,
    pub content_media_type: Option<String>,
    pub owner_instance_id: Option<String>,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub last_accessed_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlobChunk {
    pub blob_sha256: String,
    pub chunk_index: i32,
    pub offset_bytes: i64,
    pub length_bytes: i32,
    pub blake3_hex: Option<String>,
    pub completed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncJob {
    pub id: Uuid,
    pub job_type: JobType,
    pub repository_id: Option<Uuid>,
    pub target_revision: Option<String>,
    pub payload: SyncJobPayload,
    pub status: JobStatus,
    pub priority: i32,
    pub progress_bytes: i64,
    pub total_bytes: i64,
    pub worker_id: Option<String>,
    pub attempts: i32,
    pub max_attempts: i32,
    pub next_run_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub heartbeat_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    pub id: Uuid,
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
    pub created_at: DateTime<Utc>,
}

/// Format bytes in human-readable form for UI display.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;
    let b = bytes as f64;
    if b >= TIB {
        format!("{:.2} TiB", b / TIB)
    } else if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Format parameter counts (e.g. 671B, 72B, 0.5B).
pub fn format_params(params: u64) -> String {
    if params >= 1_000_000_000 {
        let b = params as f64 / 1_000_000_000.0;
        if b >= 10.0 {
            format!("{b:.0}B")
        } else {
            format!("{b:.1}B")
        }
    } else if params >= 1_000_000 {
        format!("{:.0}M", params as f64 / 1_000_000.0)
    } else if params >= 1_000 {
        format!("{:.0}K", params as f64 / 1_000.0)
    } else {
        format!("{params}")
    }
}
