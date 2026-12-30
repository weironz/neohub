use crate::auth;
use crate::state::{hf_error_response, HfAppState};
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use futures::StreamExt;
use hmac::{Hmac, Mac};
use neohub_storage::{open_blob_stream, write_stream_verified, ByteRange};
use neohub_types::{BlobState, NeoHubError, ProjectVisibility, RepoKind, Result};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tracing::{debug, info};

type HmacSha256 = Hmac<Sha256>;

const LFS_MEDIA_TYPE: &str = "application/vnd.git-lfs+json";
const LFS_ACTION_TTL_SECS: i64 = 3600;

pub fn request_base_url(headers: &HeaderMap) -> String {
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("http");
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1:8080");
    format!("{proto}://{host}")
}

pub fn sign_lfs_url(
    secret: &str,
    action: &str,
    oid: &str,
    size: u64,
    project: &str,
    exp: i64,
) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    let msg = format!("{action}:{oid}:{size}:{project}:{exp}");
    mac.update(msg.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

pub fn verify_lfs_sig(
    secret: &str,
    action: &str,
    oid: &str,
    size: u64,
    project: &str,
    exp: i64,
    sig: &str,
) -> Result<()> {
    if Utc::now().timestamp() > exp {
        return Err(NeoHubError::Forbidden("LFS signed URL expired".into()));
    }
    let expected = sign_lfs_url(secret, action, oid, size, project, exp);
    let sig_bytes = hex::decode(sig.trim())
        .map_err(|_| NeoHubError::Forbidden("invalid LFS signature encoding".into()))?;
    let exp_bytes = hex::decode(&expected)
        .map_err(|_| NeoHubError::Internal("invalid expected signature".into()))?;
    if sig_bytes.len() != exp_bytes.len()
        || sig_bytes
            .iter()
            .zip(exp_bytes.iter())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            != 0
    {
        return Err(NeoHubError::Forbidden("invalid LFS URL signature".into()));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct LfsBatchRequest {
    pub operation: String,
    #[serde(default)]
    pub objects: Vec<LfsBatchObjectReq>,
}

#[derive(Debug, Deserialize)]
pub struct LfsBatchObjectReq {
    pub oid: String,
    pub size: u64,
}

#[derive(Debug, Serialize)]
pub struct LfsBatchResponse {
    pub transfer: &'static str,
    pub objects: Vec<LfsBatchObjectResp>,
}

#[derive(Debug, Serialize)]
pub struct LfsBatchObjectResp {
    pub oid: String,
    pub size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authenticated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actions: Option<LfsActions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<LfsObjectError>,
}

#[derive(Debug, Serialize)]
pub struct LfsActions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upload: Option<LfsActionTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify: Option<LfsActionTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download: Option<LfsActionTarget>,
}

#[derive(Debug, Serialize)]
pub struct LfsActionTarget {
    pub href: String,
    pub expires_in: i64,
}

#[derive(Debug, Serialize)]
pub struct LfsObjectError {
    pub code: u16,
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub struct LfsSignedQuery {
    pub exp: i64,
    pub size: u64,
    #[serde(default)]
    pub project: String,
    pub sig: String,
}

pub async fn handle_model_lfs_batch(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((ns, repo)): Path<(String, String)>,
    Json(req): Json<LfsBatchRequest>,
) -> Response {
    handle_batch_inner(&state, &headers, RepoKind::Model, &ns, &repo, req).await
}

pub async fn handle_dataset_lfs_batch(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((ns, repo)): Path<(String, String)>,
    Json(req): Json<LfsBatchRequest>,
) -> Response {
    handle_batch_inner(&state, &headers, RepoKind::Dataset, &ns, &repo, req).await
}

pub async fn handle_space_lfs_batch(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((ns, repo)): Path<(String, String)>,
    Json(req): Json<LfsBatchRequest>,
) -> Response {
    handle_batch_inner(&state, &headers, RepoKind::Space, &ns, &repo, req).await
}

async fn handle_batch_inner(
    state: &HfAppState,
    headers: &HeaderMap,
    kind: RepoKind,
    ns: &str,
    raw_repo: &str,
    req: LfsBatchRequest,
) -> Response {
    let repo_name = raw_repo.strip_suffix(".git").unwrap_or(raw_repo);
    let auth_ctx = match auth::extract_auth(state, headers).await {
        Ok(a) => a,
        Err(e) => return hf_error_response(e),
    };
    let repo_opt = state
        .db
        .repos()
        .get_by_ns_name(ns, kind, repo_name)
        .await
        .ok()
        .flatten();
    let base_url = request_base_url(headers);
    let exp = Utc::now().timestamp() + LFS_ACTION_TTL_SECS;
    let secret = &state.config.auth.hmac_secret;

    let mut resp_objects = Vec::with_capacity(req.objects.len());

    match req.operation.as_str() {
        "upload" => {
            let project =
                match auth::authorize_write(state, &auth_ctx, ns, ProjectVisibility::Private).await
                {
                    Ok(p) => p,
                    Err(e) => return hf_error_response(e),
                };
            let mut missing_bytes: i64 = 0;
            let mut states = Vec::with_capacity(req.objects.len());
            for obj in &req.objects {
                let oid = obj.oid.to_ascii_lowercase();
                if oid.len() != 64 || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
                    states.push((oid, obj.size, None, Some("invalid sha256 oid")));
                    continue;
                }
                let exists = state
                    .db
                    .blobs()
                    .get(&oid)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|b| {
                        b.storage_state == BlobState::Ready && b.size_bytes == obj.size as i64
                    })
                    && state.cas.exists(&oid).await.unwrap_or(false);
                if !exists {
                    missing_bytes = missing_bytes.saturating_add(obj.size as i64);
                }
                states.push((oid, obj.size, Some(exists), None));
            }
            if let Err(e) = auth::check_project_quota(state, &project, missing_bytes).await {
                return hf_error_response(e);
            }
            let encoded_proj =
                percent_encoding::utf8_percent_encode(ns, percent_encoding::NON_ALPHANUMERIC);
            for (oid, size, exists_opt, err_msg) in states {
                if let Some(msg) = err_msg {
                    resp_objects.push(LfsBatchObjectResp {
                        oid,
                        size,
                        authenticated: None,
                        actions: None,
                        error: Some(LfsObjectError {
                            code: 422,
                            message: msg.to_string(),
                        }),
                    });
                    continue;
                }
                if exists_opt == Some(true) {
                    // CAS DEDUP HIT: omit `actions` so client skips uploading bytes completely.
                    debug!(repo = %format!("{ns}/{repo_name}"), %oid, size, "LFS CAS dedup hit");
                    resp_objects.push(LfsBatchObjectResp {
                        oid,
                        size,
                        authenticated: None,
                        actions: None,
                        error: None,
                    });
                } else {
                    let up_sig = sign_lfs_url(secret, "upload", &oid, size, ns, exp);
                    let vr_sig = sign_lfs_url(secret, "verify", &oid, size, ns, exp);
                    let upload_href = format!(
                        "{base_url}/api/internal/lfs/objects/{oid}?exp={exp}&size={size}&project={encoded_proj}&sig={up_sig}"
                    );
                    let verify_href = format!(
                        "{base_url}/api/internal/lfs/verify/{oid}?exp={exp}&size={size}&project={encoded_proj}&sig={vr_sig}"
                    );
                    resp_objects.push(LfsBatchObjectResp {
                        oid,
                        size,
                        authenticated: Some(true),
                        actions: Some(LfsActions {
                            upload: Some(LfsActionTarget {
                                href: upload_href,
                                expires_in: LFS_ACTION_TTL_SECS,
                            }),
                            verify: Some(LfsActionTarget {
                                href: verify_href,
                                expires_in: LFS_ACTION_TTL_SECS,
                            }),
                            download: None,
                        }),
                        error: None,
                    });
                }
            }
        }
        "download" => {
            if let Err(e) = auth::authorize_read(state, &auth_ctx, ns, repo_opt.as_ref()).await {
                return hf_error_response(e);
            }
            let encoded_proj =
                percent_encoding::utf8_percent_encode(ns, percent_encoding::NON_ALPHANUMERIC);
            for obj in req.objects {
                let oid = obj.oid.to_ascii_lowercase();
                let exists = state
                    .db
                    .blobs()
                    .get(&oid)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|b| b.storage_state == BlobState::Ready)
                    && state.cas.exists(&oid).await.unwrap_or(false);
                if exists {
                    let dl_sig = sign_lfs_url(secret, "download", &oid, obj.size, ns, exp);
                    let dl_href = format!(
                        "{base_url}/api/internal/lfs/objects/{oid}?exp={exp}&size={}&project={encoded_proj}&sig={dl_sig}",
                        obj.size
                    );
                    resp_objects.push(LfsBatchObjectResp {
                        oid,
                        size: obj.size,
                        authenticated: Some(true),
                        actions: Some(LfsActions {
                            upload: None,
                            verify: None,
                            download: Some(LfsActionTarget {
                                href: dl_href,
                                expires_in: LFS_ACTION_TTL_SECS,
                            }),
                        }),
                        error: None,
                    });
                } else {
                    resp_objects.push(LfsBatchObjectResp {
                        oid,
                        size: obj.size,
                        authenticated: None,
                        actions: None,
                        error: Some(LfsObjectError {
                            code: 404,
                            message: "Object does not exist".into(),
                        }),
                    });
                }
            }
        }
        other => {
            return hf_error_response(NeoHubError::BadRequest(format!(
                "unsupported LFS operation '{other}'"
            )));
        }
    }

    let mut resp = (
        StatusCode::OK,
        Json(LfsBatchResponse {
            transfer: "basic",
            objects: resp_objects,
        }),
    )
        .into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(LFS_MEDIA_TYPE),
    );
    resp
}

/// Streaming zero-buffer LFS object upload: `PUT /api/internal/lfs/objects/{oid}`.
/// Authenticated strictly by HMAC query signature (HF clients do not attach Bearer tokens to PUT URLs).
pub async fn handle_lfs_put(
    State(state): State<HfAppState>,
    Path(oid): Path<String>,
    Query(q): Query<LfsSignedQuery>,
    body: Body,
) -> Response {
    let oid = oid.to_ascii_lowercase();
    if let Err(e) = verify_lfs_sig(
        &state.config.auth.hmac_secret,
        "upload",
        &oid,
        q.size,
        &q.project,
        q.exp,
        &q.sig,
    ) {
        return hf_error_response(e);
    }

    if !q.project.is_empty() {
        if let Ok(Some(proj)) = state.db.projects().get_by_name(&q.project).await {
            if let Err(e) = auth::check_project_quota(&state, &proj, q.size as i64).await {
                return hf_error_response(e);
            }
        }
    }

    let stream = body
        .into_data_stream()
        .map(|r| r.map_err(|e| e.to_string()));
    let (stored_sha, stored_size) =
        match write_stream_verified(&state.cas, stream, Some(&oid), Some(q.size)).await {
            Ok(v) => v,
            Err(e) => return hf_error_response(e),
        };

    if let Err(e) = state
        .db
        .blobs()
        .mark_ready(
            &stored_sha,
            stored_size as i64,
            Some("application/octet-stream"),
        )
        .await
    {
        return hf_error_response(e);
    }
    info!(%stored_sha, stored_size, project = %q.project, "LFS object uploaded");
    StatusCode::OK.into_response()
}

/// Verify that an uploaded LFS object is `Ready` in CAS and matches its expected size.
pub async fn handle_lfs_verify(
    State(state): State<HfAppState>,
    Path(oid): Path<String>,
    Query(q): Query<LfsSignedQuery>,
) -> Response {
    let oid = oid.to_ascii_lowercase();
    if let Err(e) = verify_lfs_sig(
        &state.config.auth.hmac_secret,
        "verify",
        &oid,
        q.size,
        &q.project,
        q.exp,
        &q.sig,
    ) {
        return hf_error_response(e);
    }
    let blob = match state.db.blobs().get(&oid).await {
        Ok(Some(b)) => b,
        Ok(None) => return hf_error_response(NeoHubError::NotFound("LFS object not found".into())),
        Err(e) => return hf_error_response(e),
    };
    if blob.storage_state != BlobState::Ready
        || blob.size_bytes != q.size as i64
        || !state.cas.exists(&oid).await.unwrap_or(false)
    {
        return hf_error_response(NeoHubError::Unprocessable(
            "LFS object incomplete or size mismatch".into(),
        ));
    }
    StatusCode::OK.into_response()
}

/// Stream an LFS object back via signed internal URL with RFC 9110 Range support.
pub async fn handle_lfs_get(
    State(state): State<HfAppState>,
    Path(oid): Path<String>,
    Query(q): Query<LfsSignedQuery>,
    headers: HeaderMap,
) -> Response {
    let oid = oid.to_ascii_lowercase();
    if let Err(e) = verify_lfs_sig(
        &state.config.auth.hmac_secret,
        "download",
        &oid,
        q.size,
        &q.project,
        q.exp,
        &q.sig,
    ) {
        return hf_error_response(e);
    }
    let blob = match state.db.blobs().get(&oid).await {
        Ok(Some(b)) if b.storage_state == BlobState::Ready => b,
        Ok(_) => return hf_error_response(NeoHubError::NotFound("LFS object not found".into())),
        Err(e) => return hf_error_response(e),
    };
    let total_sz = blob.size_bytes.max(0) as u64;
    let range_str = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let parsed_range = match range_str {
        Some(rs) => match ByteRange::parse_header(rs, total_sz) {
            Ok(r) => r,
            Err(e) => return hf_error_response(e),
        },
        None => None,
    };
    let (status, content_len, content_range) = match parsed_range {
        Some(r) => (
            StatusCode::PARTIAL_CONTENT,
            r.len(),
            Some(r.content_range_header(total_sz)),
        ),
        None => (StatusCode::OK, total_sz, None),
    };
    let stream = match open_blob_stream(&state.cas, &oid, parsed_range, total_sz).await {
        Ok(s) => s,
        Err(e) => return hf_error_response(e),
    };
    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = status;
    resp.headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Ok(v) = HeaderValue::from_str(&content_len.to_string()) {
        resp.headers_mut().insert(header::CONTENT_LENGTH, v);
    }
    if let Some(cr) = content_range {
        if let Ok(v) = HeaderValue::from_str(&cr) {
            resp.headers_mut().insert(header::CONTENT_RANGE, v);
        }
    }
    resp
}
