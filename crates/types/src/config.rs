use crate::error::{NeoHubError, Result};
use crate::models::UpstreamKind;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NeoHubConfig {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub database: DatabaseConfig,
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub gc: GcConfig,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default = "default_upstreams")]
    pub upstreams: Vec<UpstreamConfig>,
}

impl Default for NeoHubConfig {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            database: DatabaseConfig::default(),
            storage: StorageConfig::default(),
            gc: GcConfig::default(),
            auth: AuthConfig::default(),
            upstreams: default_upstreams(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    #[serde(default = "default_site_id")]
    pub site_id: String,
    #[serde(default = "default_data_listen")]
    pub data_listen: String,
    #[serde(default = "default_admin_listen")]
    pub admin_listen: String,
    #[serde(default = "default_metadata_ttl_secs")]
    pub metadata_ttl_secs: u64,
    #[serde(default = "default_worker_concurrency")]
    pub worker_concurrency: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            site_id: default_site_id(),
            data_listen: default_data_listen(),
            admin_listen: default_admin_listen(),
            metadata_ttl_secs: default_metadata_ttl_secs(),
            worker_concurrency: default_worker_concurrency(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseConfig {
    #[serde(default = "default_db_url")]
    pub url: String,
    #[serde(default = "default_pg_max_conns")]
    pub max_connections: u32,
    #[serde(default = "default_sqlite_read_pool")]
    pub sqlite_read_pool_size: u32,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            url: default_db_url(),
            max_connections: default_pg_max_conns(),
            sqlite_read_pool_size: default_sqlite_read_pool(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageConfig {
    #[serde(default = "default_storage_backend")]
    pub backend: String,
    #[serde(default = "default_fs_root")]
    pub fs_root: String,
    #[serde(default)]
    pub s3_endpoint: Option<String>,
    #[serde(default)]
    pub s3_bucket: Option<String>,
    #[serde(default = "default_s3_region")]
    pub s3_region: String,
    #[serde(default)]
    pub s3_access_key: Option<String>,
    #[serde(default)]
    pub s3_secret_key: Option<String>,
    #[serde(default)]
    pub local_cache_dir: Option<String>,
    #[serde(default)]
    pub local_cache_max_bytes: Option<u64>,
    #[serde(default)]
    pub max_capacity_bytes: Option<u64>,
    #[serde(default)]
    pub enable_s3_presigned_redirect: bool,
    #[serde(default = "default_chunk_size")]
    pub chunk_size_bytes: u64,
    #[serde(default = "default_upstream_chunk_concurrency")]
    pub upstream_chunk_concurrency: usize,
    #[serde(default = "default_high_watermark")]
    pub gc_high_watermark_pct: u8,
    #[serde(default = "default_low_watermark")]
    pub gc_low_watermark_pct: u8,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            backend: default_storage_backend(),
            fs_root: default_fs_root(),
            s3_endpoint: None,
            s3_bucket: None,
            s3_region: default_s3_region(),
            s3_access_key: None,
            s3_secret_key: None,
            local_cache_dir: None,
            local_cache_max_bytes: None,
            max_capacity_bytes: None,
            enable_s3_presigned_redirect: false,
            chunk_size_bytes: default_chunk_size(),
            upstream_chunk_concurrency: default_upstream_chunk_concurrency(),
            gc_high_watermark_pct: default_high_watermark(),
            gc_low_watermark_pct: default_low_watermark(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GcConfig {
    #[serde(default = "default_gc_interval_secs")]
    pub interval_secs: u64,
    #[serde(default = "default_orphan_ttl_secs")]
    pub orphan_staging_ttl_secs: u64,
}

impl Default for GcConfig {
    fn default() -> Self {
        Self {
            interval_secs: default_gc_interval_secs(),
            orphan_staging_ttl_secs: default_orphan_ttl_secs(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthConfig {
    #[serde(default)]
    pub admin_token: Option<String>,
    #[serde(default = "default_admin_username")]
    pub admin_username: String,
    #[serde(default)]
    pub admin_password: Option<String>,
    #[serde(default = "default_hmac_secret")]
    pub hmac_secret: String,
    #[serde(default = "default_allow_anon_public_read")]
    pub allow_anonymous_public_read: bool,
    #[serde(default = "default_allow_anon_proxy")]
    pub allow_anonymous_proxy_cache: bool,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            admin_token: None,
            admin_username: default_admin_username(),
            admin_password: None,
            hmac_secret: default_hmac_secret(),
            allow_anonymous_public_read: default_allow_anon_public_read(),
            allow_anonymous_proxy_cache: default_allow_anon_proxy(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpstreamConfig {
    pub name: String,
    #[serde(default)]
    pub kind: UpstreamKind,
    pub endpoint: String,
    #[serde(default = "default_upstream_priority")]
    pub priority: i32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub auth_token: Option<String>,
    #[serde(default = "default_upstream_concurrency")]
    pub concurrency_limit: i32,
}

fn default_site_id() -> String {
    "dc-east".to_string()
}
fn default_data_listen() -> String {
    "0.0.0.0:8080".to_string()
}
fn default_admin_listen() -> String {
    "0.0.0.0:8080".to_string()
}
fn default_metadata_ttl_secs() -> u64 {
    300
}
fn default_worker_concurrency() -> usize {
    4
}
fn default_db_url() -> String {
    "sqlite://./data/neohub/meta.db?mode=rwc".to_string()
}
fn default_pg_max_conns() -> u32 {
    32
}
fn default_sqlite_read_pool() -> u32 {
    32
}
fn default_storage_backend() -> String {
    "fs".to_string()
}
fn default_fs_root() -> String {
    "./data/neohub/cas".to_string()
}
fn default_s3_region() -> String {
    "us-east-1".to_string()
}
fn default_chunk_size() -> u64 {
    16 * 1024 * 1024
}
fn default_upstream_chunk_concurrency() -> usize {
    4
}
fn default_high_watermark() -> u8 {
    85
}
fn default_low_watermark() -> u8 {
    70
}
fn default_gc_interval_secs() -> u64 {
    300
}
fn default_orphan_ttl_secs() -> u64 {
    3600
}
fn default_admin_username() -> String {
    "admin".to_string()
}
fn default_hmac_secret() -> String {
    "neohub-dev-hmac-secret-change-in-production".to_string()
}
fn default_allow_anon_public_read() -> bool {
    true
}
fn default_allow_anon_proxy() -> bool {
    true
}
fn default_upstream_priority() -> i32 {
    100
}
fn default_upstream_concurrency() -> i32 {
    16
}
fn default_true() -> bool {
    true
}

fn default_upstreams() -> Vec<UpstreamConfig> {
    vec![UpstreamConfig {
        name: "hf-official".to_string(),
        kind: UpstreamKind::HuggingFace,
        endpoint: "https://huggingface.co".to_string(),
        priority: 100,
        enabled: true,
        auth_token: None,
        concurrency_limit: 16,
    }]
}

impl NeoHubConfig {
    /// Load configuration from optional TOML file, then apply `NEOHUB_*` / `DATABASE_URL` env overrides.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let mut cfg = if let Some(p) = path {
            let content = std::fs::read_to_string(p).map_err(|e| {
                NeoHubError::BadRequest(format!("failed to read config {}: {e}", p.display()))
            })?;
            toml::from_str::<Self>(&content).map_err(|e| {
                NeoHubError::BadRequest(format!("failed to parse config {}: {e}", p.display()))
            })?
        } else {
            Self::default()
        };

        cfg.apply_env();
        Ok(cfg)
    }

    pub fn apply_env(&mut self) {
        if let Ok(v) = std::env::var("NEOHUB_SITE_ID") {
            if !v.is_empty() {
                self.server.site_id = v;
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_DATA_LISTEN") {
            if !v.is_empty() {
                self.server.data_listen = v;
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_ADMIN_LISTEN") {
            if !v.is_empty() {
                self.server.admin_listen = v;
            }
        }
        if let Ok(v) = std::env::var("DATABASE_URL") {
            if !v.is_empty() {
                self.database.url = v;
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_DB_URL") {
            if !v.is_empty() {
                self.database.url = v;
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_STORAGE_BACKEND") {
            if !v.is_empty() {
                self.storage.backend = v;
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_STORAGE_FS_ROOT") {
            if !v.is_empty() {
                self.storage.fs_root = v;
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_S3_ENDPOINT") {
            if !v.is_empty() {
                self.storage.s3_endpoint = Some(v);
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_S3_BUCKET") {
            if !v.is_empty() {
                self.storage.s3_bucket = Some(v);
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_S3_REGION") {
            if !v.is_empty() {
                self.storage.s3_region = v;
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_S3_ACCESS_KEY") {
            if !v.is_empty() {
                self.storage.s3_access_key = Some(v);
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_S3_SECRET_KEY") {
            if !v.is_empty() {
                self.storage.s3_secret_key = Some(v);
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_ADMIN_TOKEN") {
            if !v.is_empty() {
                self.auth.admin_token = Some(v);
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_ADMIN_USERNAME") {
            if !v.trim().is_empty() {
                self.auth.admin_username = v.trim().to_string();
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_ADMIN_PASSWORD") {
            if !v.is_empty() {
                self.auth.admin_password = Some(v);
            }
        }
        if let Ok(v) = std::env::var("NEOHUB_HMAC_SECRET") {
            if !v.is_empty() {
                self.auth.hmac_secret = v;
            }
        }
        if let Ok(v) = std::env::var("HF_UPSTREAM_TOKEN") {
            if !v.is_empty() {
                for up in &mut self.upstreams {
                    if up.kind == UpstreamKind::HuggingFace && up.auth_token.is_none() {
                        up.auth_token = Some(v.clone());
                    }
                }
            }
        }
    }

    pub fn db_dialect(&self) -> &'static str {
        if self.database.url.starts_with("postgres://")
            || self.database.url.starts_with("postgresql://")
        {
            "postgres"
        } else {
            "sqlite"
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.storage.gc_low_watermark_pct >= self.storage.gc_high_watermark_pct {
            return Err(NeoHubError::BadRequest(
                "gc_low_watermark_pct must be < gc_high_watermark_pct".into(),
            ));
        }
        if self.storage.gc_high_watermark_pct > 100 {
            return Err(NeoHubError::BadRequest(
                "gc_high_watermark_pct must be <= 100".into(),
            ));
        }
        if self.storage.chunk_size_bytes == 0 {
            return Err(NeoHubError::BadRequest(
                "chunk_size_bytes must be > 0".into(),
            ));
        }
        Ok(())
    }
}
