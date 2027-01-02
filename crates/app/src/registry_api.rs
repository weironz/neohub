//! Registry (upstream) management REST API aligned with MatrixHub "仓库管理".
//!
//! Routes (all gated by `require_admin_or_session`, same-origin admin session
//! cookie or admin token accepted):
//! - `GET    /api/v1/admin/registries`
//! - `POST   /api/v1/admin/registries`
//! - `GET    /api/v1/admin/registries/{id}`
//! - `PUT    /api/v1/admin/registries/{id}`
//! - `DELETE /api/v1/admin/registries/{id}`
//! - `POST   /api/v1/admin/registries/ping` (connection test, never persists)
//!
//! Secrets: `upstreams.auth_token_enc` is stored AES-256-GCM encrypted
//! (`enc:v1:...`, see `neohub_hf_api::token_crypto`) and transparently decrypted
//! by the data plane and probes. Legacy plaintext rows still decrypt as-is and
//! are re-encrypted on next save. Secrets are never returned by any endpoint —
//! only `has_token: bool` is exposed.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use neohub_hf_api::{hf_error_response, HfAppState};
use neohub_types::{NeoHubError, Upstream, UpstreamKind};
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use std::time::{Duration, Instant};
use uuid::Uuid;

use crate::api_auth::require_admin_or_session;

const MAX_NAME_CHARS: usize = 50;
const MAX_DESC_CHARS: usize = 50;
const MAX_USERNAME_CHARS: usize = 128;
const MAX_URL_CHARS: usize = 512;
const PROBE_TIMEOUT_SECS: u64 = 5;
const DEFAULT_PRIORITY: i32 = 100;
const DEFAULT_CONCURRENCY: i32 = 16;

pub(crate) fn routes() -> Router<HfAppState> {
    Router::new()
        .route(
            "/api/v1/admin/registries",
            get(list_registries).post(create_registry),
        )
        .route("/api/v1/admin/registries/ping", post(ping_registry))
        .route(
            "/api/v1/admin/registries/{id}",
            get(get_registry)
                .put(update_registry)
                .delete(delete_registry),
        )
}

/// Public representation of a registry. Deliberately excludes the stored
/// access key (plaintext or ciphertext) — only `has_token` is exposed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegistryDto {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub kind: String,
    pub endpoint_url: String,
    pub username: Option<String>,
    pub has_token: bool,
    pub insecure: bool,
    pub priority: i32,
    pub is_enabled: bool,
    pub health_status: String,
    pub concurrency_limit: i32,
    pub created_at: String,
    pub updated_at: String,
}

impl RegistryDto {
    fn from_upstream(u: &Upstream) -> Self {
        Self {
            id: u.id,
            name: u.name.clone(),
            description: u.description.clone(),
            kind: u.kind.as_str().to_string(),
            endpoint_url: u.endpoint_url.clone(),
            username: u.username.clone(),
            has_token: u.auth_token_enc.as_deref().is_some_and(|s| !s.is_empty()),
            insecure: u.insecure,
            priority: u.priority,
            is_enabled: u.is_enabled,
            health_status: u.health_status.as_str().to_string(),
            concurrency_limit: u.concurrency_limit,
            created_at: u.created_at.to_rfc3339(),
            updated_at: u.updated_at.to_rfc3339(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct RegistryRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub endpoint_url: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(
        default,
        alias = "auth_token",
        alias = "access_key",
        alias = "secret_key"
    )]
    pub token: Option<String>,
    #[serde(default)]
    pub insecure: Option<bool>,
    #[serde(default)]
    pub priority: Option<i32>,
    #[serde(default)]
    pub is_enabled: Option<bool>,
    #[serde(default)]
    pub concurrency_limit: Option<i32>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PingRequest {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub endpoint_url: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(
        default,
        alias = "auth_token",
        alias = "access_key",
        alias = "secret_key"
    )]
    pub token: Option<String>,
    #[serde(default)]
    pub insecure: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeResponse {
    pub healthy: bool,
    pub latency_ms: u64,
    pub message: Option<String>,
}

#[derive(Debug, Clone)]
struct ValidatedRegistry {
    name: String,
    kind: UpstreamKind,
    endpoint_url: String,
    description: Option<String>,
    username: Option<String>,
    auth_token_enc: Option<String>,
    insecure: bool,
    priority: i32,
    is_enabled: bool,
    concurrency_limit: i32,
}

// ── validation helpers (pure, unit-tested) ──────────────────────────────

/// Registry name: 1..=50 chars, must start with an ASCII alphanumeric and may
/// then contain `[A-Za-z0-9._ -]` (MatrixHub-compatible safe rule).
fn validate_name(raw: Option<&str>) -> Result<String, NeoHubError> {
    let trimmed = raw.unwrap_or("").trim();
    if trimmed.is_empty() {
        return Err(NeoHubError::BadRequest("registry name is required".into()));
    }
    let count = trimmed.chars().count();
    if count > MAX_NAME_CHARS {
        return Err(NeoHubError::BadRequest(format!(
            "registry name must be at most {MAX_NAME_CHARS} characters"
        )));
    }
    let mut chars = trimmed.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' '));
    if !first_ok || !rest_ok {
        return Err(NeoHubError::BadRequest(
            "registry name must start with a letter or digit and contain only letters, digits, '.', '_', '-' or spaces".into(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Endpoint base URL: must start with `http://` or `https://`, carry a
/// non-empty host and contain no whitespace. Trailing slashes are stripped.
fn validate_endpoint(raw: Option<&str>) -> Result<String, NeoHubError> {
    let trimmed = raw.unwrap_or("").trim();
    if trimmed.is_empty() {
        return Err(NeoHubError::BadRequest("endpoint_url is required".into()));
    }
    if trimmed.chars().count() > MAX_URL_CHARS {
        return Err(NeoHubError::BadRequest(format!(
            "endpoint_url must be at most {MAX_URL_CHARS} characters"
        )));
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        &trimmed[trimmed.len() - r.len()..]
    } else if let Some(r) = lower.strip_prefix("http://") {
        &trimmed[trimmed.len() - r.len()..]
    } else {
        return Err(NeoHubError::BadRequest(
            "endpoint_url must start with http:// or https://".into(),
        ));
    };
    if trimmed.chars().any(char::is_whitespace) {
        return Err(NeoHubError::BadRequest(
            "endpoint_url must not contain whitespace".into(),
        ));
    }
    let host_part = rest.split('/').next().unwrap_or("");
    if host_part.is_empty() || host_part.starts_with(':') || host_part == "." {
        return Err(NeoHubError::BadRequest(
            "endpoint_url must include a host".into(),
        ));
    }
    Ok(trimmed.trim_end_matches('/').to_string())
}

fn validate_kind(raw: Option<&str>) -> Result<UpstreamKind, NeoHubError> {
    let trimmed = raw.unwrap_or("").trim();
    if trimmed.is_empty() {
        return Err(NeoHubError::BadRequest("kind is required".into()));
    }
    let kind = UpstreamKind::from_str(trimmed)
        .map_err(|_| NeoHubError::BadRequest(format!("unknown registry kind: {trimmed}")))?;
    Ok(kind)
}

fn normalize_optional_text(raw: Option<&str>) -> Option<String> {
    let trimmed = raw.unwrap_or("").trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn validate_description(raw: Option<&str>) -> Result<Option<String>, NeoHubError> {
    let val = normalize_optional_text(raw);
    if let Some(d) = &val {
        if d.chars().count() > MAX_DESC_CHARS {
            return Err(NeoHubError::BadRequest(format!(
                "description must be at most {MAX_DESC_CHARS} characters"
            )));
        }
    }
    Ok(val)
}

fn validate_username(raw: Option<&str>) -> Result<Option<String>, NeoHubError> {
    let val = normalize_optional_text(raw);
    if let Some(u) = &val {
        if u.chars().count() > MAX_USERNAME_CHARS {
            return Err(NeoHubError::BadRequest(format!(
                "username must be at most {MAX_USERNAME_CHARS} characters"
            )));
        }
    }
    Ok(val)
}

/// Empty / missing token means "keep the stored credential" (`None`).
fn normalize_secret(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn validate_concurrency(v: i32) -> Result<i32, NeoHubError> {
    if !(1..=1024).contains(&v) {
        return Err(NeoHubError::BadRequest(
            "concurrency_limit must be between 1 and 1024".into(),
        ));
    }
    Ok(v)
}

fn validate_create(req: &RegistryRequest) -> Result<ValidatedRegistry, NeoHubError> {
    Ok(ValidatedRegistry {
        name: validate_name(req.name.as_deref())?,
        kind: validate_kind(req.kind.as_deref())?,
        endpoint_url: validate_endpoint(req.endpoint_url.as_deref())?,
        description: validate_description(req.description.as_deref())?,
        username: validate_username(req.username.as_deref())?,
        auth_token_enc: normalize_secret(req.token.as_deref()),
        insecure: req.insecure.unwrap_or(false),
        priority: req.priority.unwrap_or(DEFAULT_PRIORITY),
        is_enabled: req.is_enabled.unwrap_or(true),
        concurrency_limit: validate_concurrency(
            req.concurrency_limit.unwrap_or(DEFAULT_CONCURRENCY),
        )?,
    })
}

fn validate_update(
    req: &RegistryRequest,
    existing: &Upstream,
) -> Result<ValidatedRegistry, NeoHubError> {
    Ok(ValidatedRegistry {
        name: validate_name(req.name.as_deref())?,
        kind: match req.kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(k) => validate_kind(Some(k))?,
            None => existing.kind,
        },
        endpoint_url: validate_endpoint(req.endpoint_url.as_deref())?,
        description: validate_description(req.description.as_deref())?,
        username: validate_username(req.username.as_deref())?,
        // None keeps the stored secret via COALESCE in `update_by_id`.
        auth_token_enc: normalize_secret(req.token.as_deref()),
        insecure: req.insecure.unwrap_or(existing.insecure),
        priority: req.priority.unwrap_or(existing.priority),
        is_enabled: req.is_enabled.unwrap_or(existing.is_enabled),
        concurrency_limit: validate_concurrency(
            req.concurrency_limit.unwrap_or(existing.concurrency_limit),
        )?,
    })
}

fn parse_id(id_s: &str) -> Result<Uuid, NeoHubError> {
    Uuid::parse_str(id_s.trim())
        .map_err(|_| NeoHubError::BadRequest(format!("invalid registry id: {id_s}")))
}

fn probe_url(kind: UpstreamKind, endpoint_url: &str) -> String {
    let base = endpoint_url.trim_end_matches('/');
    match kind {
        UpstreamKind::NeoHub => format!("{base}/healthz"),
        UpstreamKind::HuggingFace => format!("{base}/api/models?limit=1"),
        UpstreamKind::ModelScope => format!("{base}/api/v1/models?PageSize=1&PageNumber=1"),
    }
}

// ── handlers ────────────────────────────────────────────────────────────

async fn list_registries(State(state): State<HfAppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_admin_or_session(&state, &headers).await {
        return r;
    }
    match state.db.upstreams().list_all().await {
        Ok(list) => {
            let dtos: Vec<RegistryDto> = list.iter().map(RegistryDto::from_upstream).collect();
            Json(dtos).into_response()
        }
        Err(e) => hf_error_response(e),
    }
}

async fn get_registry(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id_s): Path<String>,
) -> Response {
    if let Err(r) = require_admin_or_session(&state, &headers).await {
        return r;
    }
    let id = match parse_id(&id_s) {
        Ok(id) => id,
        Err(e) => return hf_error_response(e),
    };
    match state.db.upstreams().get_by_id(id).await {
        Ok(Some(u)) => Json(RegistryDto::from_upstream(&u)).into_response(),
        Ok(None) => hf_error_response(NeoHubError::NotFound("registry not found".into())),
        Err(e) => hf_error_response(e),
    }
}

async fn create_registry(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Json(req): Json<RegistryRequest>,
) -> Response {
    if let Err(r) = require_admin_or_session(&state, &headers).await {
        return r;
    }
    let v = match validate_create(&req) {
        Ok(v) => v,
        Err(e) => return hf_error_response(e),
    };
    // Names are unique: reject duplicates explicitly (the DB UNIQUE constraint
    // still guards races and maps to Conflict).
    match state.db.upstreams().get_by_name(&v.name).await {
        Ok(Some(_)) => {
            return hf_error_response(NeoHubError::Conflict(format!(
                "registry '{}' already exists",
                v.name
            )))
        }
        Ok(None) => {}
        Err(e) => return hf_error_response(e),
    }
    let encrypted_token = match v.auth_token_enc.as_deref() {
        Some(plain) => match state.encrypt_upstream_token(plain) {
            Ok(ct) => Some(ct),
            Err(e) => return hf_error_response(e),
        },
        None => None,
    };
    match state
        .db
        .upstreams()
        .upsert_registry(
            &v.name,
            v.kind,
            &v.endpoint_url,
            v.description.as_deref(),
            v.username.as_deref(),
            encrypted_token.as_deref(),
            v.insecure,
            v.priority,
            v.is_enabled,
            v.concurrency_limit,
        )
        .await
    {
        Ok(u) => (StatusCode::CREATED, Json(RegistryDto::from_upstream(&u))).into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn update_registry(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id_s): Path<String>,
    Json(req): Json<RegistryRequest>,
) -> Response {
    if let Err(r) = require_admin_or_session(&state, &headers).await {
        return r;
    }
    let id = match parse_id(&id_s) {
        Ok(id) => id,
        Err(e) => return hf_error_response(e),
    };
    let existing = match state.db.upstreams().get_by_id(id).await {
        Ok(Some(u)) => u,
        Ok(None) => return hf_error_response(NeoHubError::NotFound("registry not found".into())),
        Err(e) => return hf_error_response(e),
    };
    let v = match validate_update(&req, &existing) {
        Ok(v) => v,
        Err(e) => return hf_error_response(e),
    };
    if v.name != existing.name {
        match state.db.upstreams().get_by_name(&v.name).await {
            Ok(Some(other)) if other.id != id => {
                return hf_error_response(NeoHubError::Conflict(format!(
                    "registry '{}' already exists",
                    v.name
                )))
            }
            Ok(_) => {}
            Err(e) => return hf_error_response(e),
        }
    }
    let encrypted_token = match v.auth_token_enc.as_deref() {
        Some(plain) => match state.encrypt_upstream_token(plain) {
            Ok(ct) => Some(ct),
            Err(e) => return hf_error_response(e),
        },
        None => None,
    };
    match state
        .db
        .upstreams()
        .update_by_id(
            id,
            &v.name,
            v.kind,
            &v.endpoint_url,
            v.description.as_deref(),
            v.username.as_deref(),
            encrypted_token.as_deref(),
            v.insecure,
            v.priority,
            v.is_enabled,
            v.concurrency_limit,
        )
        .await
    {
        Ok(Some(u)) => Json(RegistryDto::from_upstream(&u)).into_response(),
        Ok(None) => hf_error_response(NeoHubError::NotFound("registry not found".into())),
        Err(e) => hf_error_response(e),
    }
}

async fn delete_registry(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id_s): Path<String>,
) -> Response {
    if let Err(r) = require_admin_or_session(&state, &headers).await {
        return r;
    }
    let id = match parse_id(&id_s) {
        Ok(id) => id,
        Err(e) => return hf_error_response(e),
    };
    match state.db.upstreams().delete(id).await {
        Ok(true) => (StatusCode::OK, Json(serde_json::json!({ "deleted": true }))).into_response(),
        Ok(false) => hf_error_response(NeoHubError::NotFound("registry not found".into())),
        Err(e) => hf_error_response(e),
    }
}

async fn ping_registry(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Json(req): Json<PingRequest>,
) -> Response {
    if let Err(r) = require_admin_or_session(&state, &headers).await {
        return r;
    }
    match ping_impl(&state, &req).await {
        Ok(res) => Json(res).into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn ping_impl(state: &HfAppState, req: &PingRequest) -> Result<ProbeResponse, NeoHubError> {
    let existing = match req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(id_s) => {
            let id = parse_id(id_s)?;
            Some(
                state
                    .db
                    .upstreams()
                    .get_by_id(id)
                    .await?
                    .ok_or_else(|| NeoHubError::NotFound("registry not found".into()))?,
            )
        }
        None => None,
    };

    let kind = match req.kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(k) => validate_kind(Some(k))?,
        None => existing
            .as_ref()
            .map(|u| u.kind)
            .unwrap_or(UpstreamKind::HuggingFace),
    };
    let endpoint_raw = req
        .endpoint_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| existing.as_ref().map(|u| u.endpoint_url.clone()))
        .ok_or_else(|| NeoHubError::BadRequest("endpoint_url is required".into()))?;
    let endpoint = validate_endpoint(Some(&endpoint_raw))?;

    // Form semantics: explicit empty username clears it; missing falls back to
    // the stored row. Empty token always falls back to the stored secret.
    let username: Option<String> = match req.username.as_deref() {
        Some(s) => normalize_optional_text(Some(s)),
        None => existing.as_ref().and_then(|u| u.username.clone()),
    };
    let token: Option<String> = match normalize_secret(req.token.as_deref()) {
        Some(t) => Some(t),
        None => match existing.as_ref().and_then(|u| u.auth_token_enc.as_deref()) {
            Some(stored) => match state.decrypt_upstream_token(stored) {
                Ok(plain) if !plain.is_empty() => Some(plain),
                Ok(_) => None,
                Err(e) => return Err(e),
            },
            None => None,
        },
    };
    let insecure = req
        .insecure
        .or_else(|| existing.as_ref().map(|u| u.insecure))
        .unwrap_or(false);

    Ok(probe_connection(
        kind,
        &endpoint,
        username.as_deref(),
        token.as_deref(),
        insecure,
    )
    .await)
}

/// Lightweight, non-persisting connectivity probe. Supports self-signed peers
/// (`insecure` → `danger_accept_invalid_certs`) and credentials (Basic when a
/// username is present, otherwise Bearer), with a 5s overall timeout.
async fn probe_connection(
    kind: UpstreamKind,
    endpoint_url: &str,
    username: Option<&str>,
    token: Option<&str>,
    insecure: bool,
) -> ProbeResponse {
    use base64::Engine as _;

    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(PROBE_TIMEOUT_SECS))
        .connect_timeout(Duration::from_secs(PROBE_TIMEOUT_SECS))
        .danger_accept_invalid_certs(insecure)
        .user_agent(concat!("neohub/", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return ProbeResponse {
                healthy: false,
                latency_ms: 0,
                message: Some(format!("failed to build HTTP client: {e}")),
            }
        }
    };

    let url = probe_url(kind, endpoint_url);
    let mut req = client.get(&url);
    if let Some(tok) = token.map(str::trim).filter(|s| !s.is_empty()) {
        let auth = match username.map(str::trim).filter(|s| !s.is_empty()) {
            Some(user) => {
                let encoded =
                    base64::engine::general_purpose::STANDARD.encode(format!("{user}:{tok}"));
                format!("Basic {encoded}")
            }
            None => format!("Bearer {tok}"),
        };
        req = req.header(reqwest::header::AUTHORIZATION, auth);
    }

    let start = Instant::now();
    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            let latency_ms = start.elapsed().as_millis() as u64;
            let healthy = status.as_u16() < 400;
            ProbeResponse {
                healthy,
                latency_ms,
                message: (!healthy).then(|| format!("HTTP {}", status.as_u16())),
            }
        }
        Err(e) => ProbeResponse {
            healthy: false,
            latency_ms: start.elapsed().as_millis() as u64,
            message: Some(e.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use neohub_types::UpstreamHealth;

    fn sample_upstream() -> Upstream {
        Upstream {
            id: Uuid::now_v7(),
            name: "hf-main".into(),
            kind: UpstreamKind::HuggingFace,
            endpoint_url: "https://huggingface.co".into(),
            auth_token_enc: Some("hf_super_secret".into()),
            priority: 100,
            is_enabled: true,
            health_status: UpstreamHealth::Healthy,
            concurrency_limit: 16,
            description: Some("primary".into()),
            username: Some("bot".into()),
            insecure: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn dto_never_exposes_secret_and_reports_has_token() {
        let mut u = sample_upstream();
        let dto = RegistryDto::from_upstream(&u);
        assert!(dto.has_token);
        assert_eq!(dto.kind, "huggingface");
        assert_eq!(dto.health_status, "healthy");
        assert_eq!(dto.username.as_deref(), Some("bot"));
        assert_eq!(dto.description.as_deref(), Some("primary"));

        let json = serde_json::to_value(&dto).unwrap();
        let obj = json.as_object().unwrap();
        assert!(obj.get("auth_token_enc").is_none());
        assert!(obj.get("token").is_none());
        assert_eq!(obj.get("has_token"), Some(&serde_json::json!(true)));
        let dumped = serde_json::to_string(&dto).unwrap();
        assert!(!dumped.contains("hf_super_secret"));

        // Empty stored token → has_token false.
        u.auth_token_enc = Some(String::new());
        assert!(!RegistryDto::from_upstream(&u).has_token);
        u.auth_token_enc = None;
        assert!(!RegistryDto::from_upstream(&u).has_token);
    }

    #[test]
    fn name_validation_rules() {
        assert_eq!(validate_name(Some("  hf-main  ")).unwrap(), "hf-main");
        assert_eq!(validate_name(Some("a")).unwrap(), "a");
        assert_eq!(
            validate_name(Some("Team Registry_1.0-beta")).unwrap(),
            "Team Registry_1.0-beta"
        );
        // 50 chars ok, 51 rejected.
        let fifty = "a".repeat(50);
        assert_eq!(validate_name(Some(&fifty)).unwrap(), fifty);
        let fifty_one = "a".repeat(51);
        assert!(matches!(
            validate_name(Some(&fifty_one)),
            Err(NeoHubError::BadRequest(_))
        ));
        // Empty / whitespace.
        assert!(validate_name(None).is_err());
        assert!(validate_name(Some("   ")).is_err());
        // Bad leading char / illegal chars.
        assert!(validate_name(Some("-leading")).is_err());
        assert!(validate_name(Some(".dot")).is_err());
        assert!(validate_name(Some("bad/name")).is_err());
        assert!(validate_name(Some("中文名")).is_err());
    }

    #[test]
    fn endpoint_validation_rules() {
        assert_eq!(
            validate_endpoint(Some("https://huggingface.co/")).unwrap(),
            "https://huggingface.co"
        );
        assert_eq!(
            validate_endpoint(Some(" http://10.0.0.5:18080 ")).unwrap(),
            "http://10.0.0.5:18080"
        );
        assert_eq!(
            validate_endpoint(Some("HTTP://Example.COM/base/")).unwrap(),
            "HTTP://Example.COM/base"
        );
        assert!(validate_endpoint(Some("ftp://example.com")).is_err());
        assert!(validate_endpoint(Some("example.com")).is_err());
        assert!(validate_endpoint(Some("https://")).is_err());
        assert!(validate_endpoint(Some("https:///path")).is_err());
        assert!(validate_endpoint(None).is_err());
        assert!(validate_endpoint(Some("   ")).is_err());
        assert!(validate_endpoint(Some("https://exa mple.com")).is_err());
        assert!(validate_endpoint(Some("https://:8080")).is_err());
    }

    #[test]
    fn kind_validation_rules() {
        assert_eq!(
            validate_kind(Some("huggingface")).unwrap(),
            UpstreamKind::HuggingFace
        );
        assert_eq!(
            validate_kind(Some("modelscope")).unwrap(),
            UpstreamKind::ModelScope
        );
        assert_eq!(validate_kind(Some("neohub")).unwrap(), UpstreamKind::NeoHub);
        assert_eq!(
            validate_kind(Some(" NeoHub ")).unwrap(),
            UpstreamKind::NeoHub
        );
        assert!(validate_kind(Some("unknown")).is_err());
        assert!(validate_kind(Some("")).is_err());
        assert!(validate_kind(None).is_err());
    }

    #[test]
    fn create_request_defaults_and_validation() {
        let req = RegistryRequest {
            name: Some(" hf-main ".into()),
            kind: Some("huggingface".into()),
            endpoint_url: Some("https://huggingface.co/".into()),
            ..Default::default()
        };
        let v = validate_create(&req).unwrap();
        assert_eq!(v.name, "hf-main");
        assert_eq!(v.kind, UpstreamKind::HuggingFace);
        assert_eq!(v.endpoint_url, "https://huggingface.co");
        assert_eq!(v.description, None);
        assert_eq!(v.username, None);
        assert_eq!(v.auth_token_enc, None);
        assert!(!v.insecure);
        assert_eq!(v.priority, 100);
        assert!(v.is_enabled);
        assert_eq!(v.concurrency_limit, 16);

        // Empty token normalizes to None (keep existing on upsert).
        let req2 = RegistryRequest {
            token: Some("   ".into()),
            username: Some("  ".into()),
            description: Some(" desc ".into()),
            insecure: Some(true),
            priority: Some(7),
            is_enabled: Some(false),
            concurrency_limit: Some(4),
            ..req
        };
        let v2 = validate_create(&req2).unwrap();
        assert_eq!(v2.auth_token_enc, None);
        assert_eq!(v2.username, None);
        assert_eq!(v2.description.as_deref(), Some("desc"));
        assert!(v2.insecure);
        assert_eq!(v2.priority, 7);
        assert!(!v2.is_enabled);
        assert_eq!(v2.concurrency_limit, 4);

        // Missing required fields.
        assert!(validate_create(&RegistryRequest::default()).is_err());
        let bad_url = RegistryRequest {
            name: Some("x".into()),
            kind: Some("neohub".into()),
            endpoint_url: Some("not-a-url".into()),
            ..Default::default()
        };
        assert!(validate_create(&bad_url).is_err());
        let too_long_desc = RegistryRequest {
            name: Some("x".into()),
            kind: Some("neohub".into()),
            endpoint_url: Some("http://peer:18080".into()),
            description: Some("d".repeat(51)),
            ..Default::default()
        };
        assert!(validate_create(&too_long_desc).is_err());
        let bad_conc = RegistryRequest {
            name: Some("x".into()),
            kind: Some("neohub".into()),
            endpoint_url: Some("http://peer:18080".into()),
            concurrency_limit: Some(0),
            ..Default::default()
        };
        assert!(validate_create(&bad_conc).is_err());
    }

    #[test]
    fn update_request_falls_back_to_existing_and_clears_fields() {
        let existing = sample_upstream();
        let req = RegistryRequest {
            name: Some("hf-renamed".into()),
            kind: None,
            endpoint_url: Some("https://huggingface.co".into()),
            description: None,
            username: None,
            token: None,
            insecure: None,
            priority: None,
            is_enabled: None,
            concurrency_limit: None,
        };
        let v = validate_update(&req, &existing).unwrap();
        assert_eq!(v.name, "hf-renamed");
        // kind falls back to existing, other optional knobs keep existing values.
        assert_eq!(v.kind, existing.kind);
        assert!(v.description.is_none());
        assert!(v.username.is_none());
        // token None keeps the stored secret on update (COALESCE).
        assert_eq!(v.auth_token_enc, None);
        assert_eq!(v.priority, existing.priority);
        assert_eq!(v.is_enabled, existing.is_enabled);
        assert_eq!(v.concurrency_limit, existing.concurrency_limit);
        assert!(!v.insecure);

        // Non-empty token is passed through verbatim.
        let req2 = RegistryRequest {
            token: Some("new-secret".into()),
            insecure: Some(true),
            ..req
        };
        let v2 = validate_update(&req2, &existing).unwrap();
        assert_eq!(v2.auth_token_enc.as_deref(), Some("new-secret"));
        assert!(v2.insecure);

        // Invalid name/url still rejected.
        let bad = RegistryRequest {
            name: Some("-bad".into()),
            endpoint_url: Some("https://huggingface.co".into()),
            ..Default::default()
        };
        assert!(validate_update(&bad, &existing).is_err());
        let bad_url = RegistryRequest {
            name: Some("ok".into()),
            endpoint_url: Some("javascript:alert(1)".into()),
            ..Default::default()
        };
        assert!(validate_update(&bad_url, &existing).is_err());
    }

    #[test]
    fn routes_build_without_conflict_between_ping_and_id() {
        // Static `/registries/ping` and dynamic `/registries/{id}` must coexist
        // in the Axum 0.8 router (static route wins at match time).
        let _router: Router<HfAppState> = routes();
    }

    #[test]
    fn probe_url_and_response_shapes() {
        assert_eq!(
            probe_url(UpstreamKind::NeoHub, "http://peer:18080/"),
            "http://peer:18080/healthz"
        );
        assert_eq!(
            probe_url(UpstreamKind::HuggingFace, "https://huggingface.co"),
            "https://huggingface.co/api/models?limit=1"
        );
        assert_eq!(
            probe_url(UpstreamKind::ModelScope, "https://modelscope.cn/"),
            "https://modelscope.cn/api/v1/models?PageSize=1&PageNumber=1"
        );

        let resp = ProbeResponse {
            healthy: true,
            latency_ms: 42,
            message: None,
        };
        let json = serde_json::to_value(&resp).unwrap();
        assert_eq!(json["healthy"], serde_json::json!(true));
        assert_eq!(json["latency_ms"], serde_json::json!(42));
        assert_eq!(json["message"], serde_json::Value::Null);
    }

    #[tokio::test]
    async fn registry_rest_encrypts_token_at_rest_and_preserves_on_update() {
        use axum::body::Body;
        use axum::http::Request;
        use neohub_db::{AccessTracker, Database};
        use neohub_storage::CasStore;
        use tower::ServiceExt;

        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = neohub_types::NeoHubConfig::default();
        cfg.auth.admin_token = Some("nh_admin_reg_enc_test".into());
        cfg.database.url = format!("sqlite://{}/meta.db?mode=rwc", tmp.path().display());
        cfg.storage.backend = "fs".into();
        cfg.storage.fs_root = tmp.path().join("cas").display().to_string();
        let db = Database::connect_and_migrate(&cfg.database.url, 4, 2)
            .await
            .unwrap();
        let cas = CasStore::from_config(&cfg.storage).unwrap();
        let tracker = AccessTracker::spawn(db.clone(), Duration::from_secs(60));
        let state = HfAppState::new(std::sync::Arc::new(cfg), db, cas, tracker);

        let app = routes().with_state(state.clone());
        let req = Request::builder()
            .method("POST")
            .uri("/api/v1/admin/registries")
            .header("authorization", "Bearer nh_admin_reg_enc_test")
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({
                    "name": "enc-peer",
                    "kind": "huggingface",
                    "endpoint_url": "http://127.0.0.1:19997",
                    "token": "hf_plain_secret_123"
                })
                .to_string(),
            ))
            .map_err(|e| e.to_string())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let body_text = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(
            !body_text.contains("hf_plain_secret_123"),
            "plaintext leaked in response: {body_text}"
        );
        let dto: serde_json::Value = serde_json::from_str(&body_text).unwrap();
        assert_eq!(dto["has_token"], serde_json::json!(true));
        let id = dto["id"].as_str().unwrap();

        let stored = state
            .db
            .upstreams()
            .get_by_name("enc-peer")
            .await
            .unwrap()
            .unwrap();
        let stored_token = stored.auth_token_enc.clone().unwrap();
        assert!(
            stored_token.starts_with("enc:v1:"),
            "expected ciphertext prefix, got {stored_token}"
        );
        assert_eq!(
            state.decrypt_upstream_token(&stored_token).unwrap(),
            "hf_plain_secret_123"
        );

        // Update description without passing token -> keeps ciphertext via COALESCE.
        let upd = Request::builder()
            .method("PUT")
            .uri(format!("/api/v1/admin/registries/{id}"))
            .header("authorization", "Bearer nh_admin_reg_enc_test")
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({
                    "name": "enc-peer",
                    "kind": "huggingface",
                    "endpoint_url": "http://127.0.0.1:19997",
                    "description": "updated"
                })
                .to_string(),
            ))
            .unwrap();
        let resp = app.oneshot(upd).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let after = state
            .db
            .upstreams()
            .get_by_name("enc-peer")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after.auth_token_enc.as_deref(), Some(stored_token.as_str()));
        assert_eq!(
            state
                .decrypt_upstream_token(after.auth_token_enc.as_deref().unwrap())
                .unwrap(),
            "hf_plain_secret_123"
        );
    }
}
