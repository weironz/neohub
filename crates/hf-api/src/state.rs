use crate::token_crypto::{
    decrypt_upstream_token_with_key, derive_upstream_token_key, encrypt_upstream_token_with_key,
    upstream_auth_header_with_key,
};
use crate::upstream_client::UpstreamClient;
use neohub_db::{AccessTracker, Database};
use neohub_storage::{CasStore, InflightRegistry};
use neohub_types::{NeoHubConfig, NeoHubError, Result, Upstream};
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Clone)]
pub struct HfAppState {
    pub config: Arc<NeoHubConfig>,
    pub db: Database,
    pub cas: CasStore,
    pub inflight: InflightRegistry,
    pub upstream: UpstreamClient,
    pub tracker: AccessTracker,
    pub admin_token_sha256: Arc<RwLock<Option<String>>>,
    pub hit_bytes: Arc<AtomicU64>,
    pub upstream_bytes: Arc<AtomicU64>,
    pub coalesced_total: Arc<AtomicU64>,
}

impl HfAppState {
    pub fn new(
        config: Arc<NeoHubConfig>,
        db: Database,
        cas: CasStore,
        tracker: AccessTracker,
    ) -> Self {
        let admin_hash = config
            .auth
            .admin_token
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(sha256_hex);
        let inflight = InflightRegistry::new(
            config.storage.chunk_size_bytes,
            config.server.site_id.clone(),
        )
        .with_chunk_concurrency(config.storage.upstream_chunk_concurrency);
        let token_key = derive_upstream_token_key(
            &config.auth.hmac_secret,
            config.auth.admin_token.as_deref(),
        );
        Self {
            config,
            db,
            cas,
            inflight,
            upstream: UpstreamClient::new(token_key),
            tracker,
            admin_token_sha256: Arc::new(RwLock::new(admin_hash)),
            hit_bytes: Arc::new(AtomicU64::new(0)),
            upstream_bytes: Arc::new(AtomicU64::new(0)),
            coalesced_total: Arc::new(AtomicU64::new(0)),
        }
    }

    /// 256-bit key used to encrypt registry access tokens at rest.
    pub fn upstream_token_key(&self) -> [u8; 32] {
        derive_upstream_token_key(
            &self.config.auth.hmac_secret,
            self.config.auth.admin_token.as_deref(),
        )
    }

    /// Encrypt a registry access token for storage in `upstreams.auth_token_enc`.
    pub fn encrypt_upstream_token(&self, plaintext: &str) -> Result<String> {
        encrypt_upstream_token_with_key(&self.upstream_token_key(), plaintext)
    }

    /// Decrypt a stored registry access token (legacy plaintext passes through).
    pub fn decrypt_upstream_token(&self, stored: &str) -> Result<String> {
        decrypt_upstream_token_with_key(&self.upstream_token_key(), stored)
    }

    /// Build the `Authorization` header value for an upstream registry.
    pub fn upstream_auth_header(&self, upstream: &Upstream) -> Result<Option<String>> {
        upstream_auth_header_with_key(&self.upstream_token_key(), upstream)
    }

    pub async fn seed_default_upstreams(&self) -> Result<()> {
        for u in &self.config.upstreams {
            let encrypted = match u.auth_token.as_deref().filter(|t| !t.is_empty()) {
                Some(token) => Some(self.encrypt_upstream_token(token)?),
                None => None,
            };
            self.db
                .upstreams()
                .upsert(
                    &u.name,
                    u.kind,
                    &u.endpoint,
                    encrypted.as_deref(),
                    u.priority,
                    u.enabled,
                    u.concurrency_limit,
                )
                .await?;
        }
        Ok(())
    }
}

pub fn sha256_hex(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

pub fn hf_error_response(err: NeoHubError) -> axum::response::Response {
    use axum::response::IntoResponse;
    let status = axum::http::StatusCode::from_u16(err.status_code())
        .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
    let mut resp = (status, axum::Json(err.to_hf_json())).into_response();
    if let NeoHubError::RangeNotSatisfiable { total_size } = err {
        if let Ok(v) = axum::http::HeaderValue::from_str(&format!("bytes */{total_size}")) {
            resp.headers_mut()
                .insert(axum::http::header::CONTENT_RANGE, v);
        }
    }
    resp.headers_mut().insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        axum::http::HeaderValue::from_static("nosniff"),
    );
    resp
}
