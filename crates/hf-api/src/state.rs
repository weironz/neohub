use crate::upstream_client::UpstreamClient;
use neohub_db::{AccessTracker, Database};
use neohub_storage::{CasStore, InflightRegistry};
use neohub_types::{NeoHubConfig, NeoHubError, Result};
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
        Self {
            config,
            db,
            cas,
            inflight,
            upstream: UpstreamClient::new(),
            tracker,
            admin_token_sha256: Arc::new(RwLock::new(admin_hash)),
            hit_bytes: Arc::new(AtomicU64::new(0)),
            upstream_bytes: Arc::new(AtomicU64::new(0)),
            coalesced_total: Arc::new(AtomicU64::new(0)),
        }
    }

    pub async fn seed_default_upstreams(&self) -> Result<()> {
        for u in &self.config.upstreams {
            self.db
                .upstreams()
                .upsert(
                    &u.name,
                    u.kind,
                    &u.endpoint,
                    u.auth_token.as_deref(),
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
