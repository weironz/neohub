use crate::auth;
use crate::lfs::request_base_url;
use crate::state::{hf_error_response, HfAppState};
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use chrono::Utc;
use neohub_db::repos::audit::NewAuditEvent;
use neohub_db::repos::repositories::NewTreeEntry;
use neohub_storage::{inspect_and_save_model_meta, write_bytes};
use neohub_types::{BlobState, NeoHubError, ProjectVisibility, RepoKind, SyncMode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::str::FromStr;
use tracing::{info, warn};

const LFS_SIZE_THRESHOLD_BYTES: u64 = 10 * 1024 * 1024; // 10 MiB

const LFS_EXTENSIONS: &[&str] = &[
    ".safetensors",
    ".bin",
    ".pt",
    ".pth",
    ".gguf",
    ".onnx",
    ".msgpack",
    ".h5",
    ".ot",
    ".parquet",
    ".arrow",
    ".tar",
    ".gz",
    ".zst",
    ".zip",
    ".npz",
    ".ckpt",
    ".pb",
    ".model",
    ".tiktoken",
];

fn should_use_lfs(path: &str, size: u64) -> bool {
    if size == 0 {
        // Empty files cannot be uploaded via LFS in HF clients
        return false;
    }
    if size > LFS_SIZE_THRESHOLD_BYTES {
        return true;
    }
    let lower = path.to_ascii_lowercase();
    LFS_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

#[derive(Debug, Deserialize)]
pub struct CreateRepoRequest {
    pub name: String,
    #[serde(default)]
    pub organization: Option<String>,
    #[serde(default)]
    pub private: Option<bool>,
    #[serde(default)]
    pub visibility: Option<String>,
    #[serde(rename = "type", default)]
    pub repo_type: Option<String>,
    #[serde(default)]
    pub exist_ok: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct DeleteRepoRequest {
    pub name: String,
    #[serde(default)]
    pub organization: Option<String>,
    #[serde(rename = "type", default)]
    pub repo_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PreuploadRequest {
    #[serde(default)]
    pub files: Vec<PreuploadFileReq>,
}

#[derive(Debug, Deserialize)]
pub struct PreuploadFileReq {
    pub path: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Serialize)]
pub struct PreuploadFileResp {
    pub path: String,
    #[serde(rename = "uploadMode")]
    pub upload_mode: &'static str,
    #[serde(rename = "shouldIgnore")]
    pub should_ignore: bool,
}

fn parse_repo_type(s: Option<&str>) -> std::result::Result<RepoKind, NeoHubError> {
    match s {
        None | Some("") => Ok(RepoKind::Model),
        Some(v) => RepoKind::from_str(v).map_err(NeoHubError::BadRequest),
    }
}

fn compute_commit_oid(seed: &str) -> String {
    let digest = hex::encode(Sha256::digest(seed.as_bytes()));
    digest[..40].to_string()
}

/// `POST /api/repos/create`
pub async fn handle_create_repo(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Json(req): Json<CreateRepoRequest>,
) -> Response {
    let kind = match parse_repo_type(req.repo_type.as_deref()) {
        Ok(k) => k,
        Err(e) => return hf_error_response(e),
    };
    let auth_ctx = match auth::extract_auth(&state, &headers).await {
        Ok(a) => a,
        Err(e) => return hf_error_response(e),
    };

    let (ns, name) = if let Some(org) = req.organization.as_deref().filter(|s| !s.is_empty()) {
        (org.to_string(), req.name.clone())
    } else if let Some((org, rname)) = req.name.split_once('/') {
        (org.to_string(), rname.to_string())
    } else {
        (
            auth_ctx.actor_username().unwrap_or("default").to_string(),
            req.name.clone(),
        )
    };
    if name.trim().is_empty() || ns.trim().is_empty() {
        return hf_error_response(NeoHubError::BadRequest(
            "namespace and repository name must be non-empty".into(),
        ));
    }

    let req_private = req.private.or_else(|| {
        req.visibility
            .as_deref()
            .map(|v| v.eq_ignore_ascii_case("private") || v.eq_ignore_ascii_case("protected"))
    });
    let default_vis = if req_private.unwrap_or(false) {
        ProjectVisibility::Private
    } else {
        ProjectVisibility::Public
    };
    let project = match auth::authorize_write(&state, &auth_ctx, &ns, default_vis).await {
        Ok(p) => p,
        Err(e) => return hf_error_response(e),
    };

    let base_url = request_base_url(&headers);
    let url = format!("{base_url}/{}{}/{}", kind.url_prefix(), project.name, name);

    if let Ok(Some(_)) = state
        .db
        .repos()
        .get_by_project_and_name(project.id, kind, &name)
        .await
    {
        if req.exist_ok == Some(true) {
            return (StatusCode::OK, Json(json!({ "url": url }))).into_response();
        }
        return hf_error_response(NeoHubError::Conflict(format!(
            "You already created this {} repo: {}/{}",
            kind.as_db_str(),
            project.name,
            name
        )));
    }

    let is_private = req_private.unwrap_or(project.visibility == ProjectVisibility::Private);
    let repo = match state
        .db
        .repos()
        .create_or_get(
            project.id,
            &name,
            kind,
            SyncMode::Hosted,
            None,
            None,
            is_private,
        )
        .await
    {
        Ok(r) => r,
        Err(e) => return hf_error_response(e),
    };

    let init_oid = compute_commit_oid(&format!(
        "init:{}:{}",
        repo.id,
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    if let Err(e) = state
        .db
        .repos()
        .upsert_revision(
            repo.id,
            "main",
            &init_oid,
            None,
            Some("Initial commit"),
            auth_ctx.actor_username(),
            true,
        )
        .await
    {
        return hf_error_response(e);
    }

    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            actor_user_id: auth_ctx.actor_user_id(),
            actor_token_prefix: auth_ctx.token_prefix.clone(),
            client_ip: auth_ctx.client_ip.clone(),
            action: "repo.create".to_string(),
            project_name: Some(project.name.clone()),
            repo_name: Some(name.clone()),
            revision_ref: Some("main".to_string()),
            status_code: 200,
            detail: json!({ "repo_type": kind.as_db_str(), "private": is_private }),
            ..Default::default()
        })
        .await;

    info!(repo = %format!("{}/{}", project.name, name), private = is_private, "created hosted repo");
    (StatusCode::OK, Json(json!({ "url": url }))).into_response()
}

/// `DELETE /api/repos/delete`
pub async fn handle_delete_repo(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Json(req): Json<DeleteRepoRequest>,
) -> Response {
    let kind = match parse_repo_type(req.repo_type.as_deref()) {
        Ok(k) => k,
        Err(e) => return hf_error_response(e),
    };
    let auth_ctx = match auth::extract_auth(&state, &headers).await {
        Ok(a) => a,
        Err(e) => return hf_error_response(e),
    };

    let (ns, name) = if let Some(org) = req.organization.as_deref().filter(|s| !s.is_empty()) {
        (org.to_string(), req.name.clone())
    } else if let Some((org, rname)) = req.name.split_once('/') {
        (org.to_string(), rname.to_string())
    } else {
        (
            auth_ctx.actor_username().unwrap_or("default").to_string(),
            req.name.clone(),
        )
    };

    if let Err(e) = auth::authorize_write(&state, &auth_ctx, &ns, ProjectVisibility::Private).await
    {
        return hf_error_response(e);
    }

    let repo = match state.db.repos().get_by_ns_name(&ns, kind, &name).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return hf_error_response(NeoHubError::NotFound(format!(
                "Repository not found: {ns}/{name}"
            )))
        }
        Err(e) => return hf_error_response(e),
    };

    if let Err(e) = state.db.repos().delete_repo(repo.id).await {
        return hf_error_response(e);
    }

    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            actor_user_id: auth_ctx.actor_user_id(),
            actor_token_prefix: auth_ctx.token_prefix.clone(),
            client_ip: auth_ctx.client_ip.clone(),
            action: "repo.delete".to_string(),
            project_name: Some(ns),
            repo_name: Some(name),
            status_code: 200,
            detail: json!({ "repo_type": kind.as_db_str() }),
            ..Default::default()
        })
        .await;

    StatusCode::OK.into_response()
}

/// `POST /api/{repo_type}/{ns}/{repo}/preupload/{rev}`
pub async fn handle_preupload(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((repo_type_s, ns, repo_name, _rev)): Path<(String, String, String, String)>,
    Json(req): Json<PreuploadRequest>,
) -> Response {
    let kind = match RepoKind::from_str(&repo_type_s) {
        Ok(k) => k,
        Err(e) => return hf_error_response(NeoHubError::BadRequest(e)),
    };
    let auth_ctx = match auth::extract_auth(&state, &headers).await {
        Ok(a) => a,
        Err(e) => return hf_error_response(e),
    };
    if let Err(e) = auth::authorize_write(&state, &auth_ctx, &ns, ProjectVisibility::Private).await
    {
        return hf_error_response(e);
    }
    match state.db.repos().get_by_ns_name(&ns, kind, &repo_name).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return hf_error_response(NeoHubError::NotFound(format!(
                "Repository not found: {ns}/{repo_name}"
            )))
        }
        Err(e) => return hf_error_response(e),
    }

    let files: Vec<PreuploadFileResp> = req
        .files
        .into_iter()
        .map(|f| PreuploadFileResp {
            upload_mode: if should_use_lfs(&f.path, f.size) {
                "lfs"
            } else {
                "regular"
            },
            path: f.path,
            should_ignore: false,
        })
        .collect();
    Json(json!({ "files": files })).into_response()
}

/// `POST /api/{repo_type}/{ns}/{repo}/commit/{rev}` (`application/x-ndjson`)
pub async fn handle_commit(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((repo_type_s, ns, repo_name, rev_name)): Path<(String, String, String, String)>,
    body: Body,
) -> Response {
    let kind = match RepoKind::from_str(&repo_type_s) {
        Ok(k) => k,
        Err(e) => return hf_error_response(NeoHubError::BadRequest(e)),
    };
    let auth_ctx = match auth::extract_auth(&state, &headers).await {
        Ok(a) => a,
        Err(e) => return hf_error_response(e),
    };
    let project =
        match auth::authorize_write(&state, &auth_ctx, &ns, ProjectVisibility::Private).await {
            Ok(p) => p,
            Err(e) => return hf_error_response(e),
        };
    let repo = match state.db.repos().get_by_ns_name(&ns, kind, &repo_name).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return hf_error_response(NeoHubError::NotFound(format!(
                "Repository not found: {ns}/{repo_name}"
            )))
        }
        Err(e) => return hf_error_response(e),
    };

    // NDJSON commit payloads contain inline small files + LFS pointer references (never large weights).
    // Cap metadata payload at 128 MiB for safety.
    let body_bytes = match axum::body::to_bytes(body, 128 * 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => {
            return hf_error_response(NeoHubError::BadRequest(format!(
                "failed to read commit NDJSON body: {e}"
            )))
        }
    };
    let body_str = match std::str::from_utf8(&body_bytes) {
        Ok(s) => s,
        Err(e) => {
            return hf_error_response(NeoHubError::BadRequest(format!(
                "commit NDJSON must be valid UTF-8: {e}"
            )))
        }
    };

    let existing_rev = state
        .db
        .repos()
        .get_revision(repo.id, &rev_name)
        .await
        .ok()
        .flatten();
    let mut tree_map: BTreeMap<String, NewTreeEntry> = BTreeMap::new();
    let mut old_total_bytes: i64 = 0;
    if let Some(rv) = &existing_rev {
        if let Ok(entries) = state.db.repos().list_tree_entries(rv.id).await {
            for e in entries {
                old_total_bytes = old_total_bytes.saturating_add(e.size_bytes.max(0));
                tree_map.insert(
                    e.file_path.clone(),
                    NewTreeEntry {
                        file_path: e.file_path,
                        size_bytes: e.size_bytes,
                        blob_sha256: e.blob_sha256,
                        is_lfs: e.is_lfs,
                        upstream_etag: e.upstream_etag,
                    },
                );
            }
        }
    }

    let mut summary = "Upload files".to_string();
    let mut parent_oid = existing_rev.as_ref().map(|r| r.commit_oid.clone());
    let mut bytes_added: i64 = 0;

    for (line_no, raw_line) in body_str.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let item: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                return hf_error_response(NeoHubError::BadRequest(format!(
                    "invalid NDJSON at line {}: {e}",
                    line_no + 1
                )))
            }
        };
        let key = item.get("key").and_then(|v| v.as_str()).unwrap_or("");
        let val = item.get("value").unwrap_or(&Value::Null);

        match key {
            "header" => {
                if let Some(s) = val.get("summary").and_then(|v| v.as_str()) {
                    if !s.is_empty() {
                        summary = s.to_string();
                    }
                }
                if let Some(p) = val.get("parentCommit").and_then(|v| v.as_str()) {
                    if !p.is_empty() {
                        parent_oid = Some(p.to_string());
                    }
                }
            }
            "file" => {
                let path = val
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim_start_matches('/')
                    .to_string();
                if path.is_empty() {
                    return hf_error_response(NeoHubError::BadRequest(
                        "file entry missing path".into(),
                    ));
                }
                let content = val.get("content").and_then(|v| v.as_str()).unwrap_or("");
                let encoding = val
                    .get("encoding")
                    .and_then(|v| v.as_str())
                    .unwrap_or("utf-8");
                let raw = if encoding.eq_ignore_ascii_case("base64") {
                    match base64::engine::general_purpose::STANDARD.decode(content) {
                        Ok(b) => b,
                        Err(e) => {
                            return hf_error_response(NeoHubError::BadRequest(format!(
                                "invalid base64 for '{path}': {e}"
                            )))
                        }
                    }
                } else {
                    content.as_bytes().to_vec()
                };
                let (sha, sz) = match write_bytes(&state.cas, &raw).await {
                    Ok(v) => v,
                    Err(e) => return hf_error_response(e),
                };
                let mime = mime_guess::from_path(&path).first_or_octet_stream();
                if let Err(e) = state
                    .db
                    .blobs()
                    .mark_ready(&sha, sz as i64, Some(mime.as_ref()))
                    .await
                {
                    return hf_error_response(e);
                }
                bytes_added = bytes_added.saturating_add(sz as i64);
                tree_map.insert(
                    path.clone(),
                    NewTreeEntry {
                        file_path: path,
                        size_bytes: sz as i64,
                        blob_sha256: sha.clone(),
                        is_lfs: false,
                        upstream_etag: Some(sha),
                    },
                );
            }
            "lfsFile" => {
                let path = val
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim_start_matches('/')
                    .to_string();
                let oid = val
                    .get("oid")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if path.is_empty() || oid.len() != 64 {
                    return hf_error_response(NeoHubError::BadRequest(
                        "lfsFile entry missing valid path/oid".into(),
                    ));
                }
                let blob = match state.db.blobs().get(&oid).await {
                    Ok(Some(b)) if b.storage_state == BlobState::Ready => b,
                    Ok(_) => {
                        return hf_error_response(NeoHubError::BadRequest(format!(
                            "LFS blob {oid} for '{path}' not uploaded or not ready"
                        )))
                    }
                    Err(e) => return hf_error_response(e),
                };
                if !state.cas.exists(&oid).await.unwrap_or(false) {
                    return hf_error_response(NeoHubError::BadRequest(format!(
                        "LFS blob {oid} missing from CAS storage"
                    )));
                }
                bytes_added = bytes_added.saturating_add(blob.size_bytes.max(0));
                tree_map.insert(
                    path.clone(),
                    NewTreeEntry {
                        file_path: path,
                        size_bytes: blob.size_bytes.max(0),
                        blob_sha256: oid.clone(),
                        is_lfs: true,
                        upstream_etag: Some(oid),
                    },
                );
            }
            "deletedFile" => {
                if let Some(p) = val.get("path").and_then(|v| v.as_str()) {
                    tree_map.remove(p.trim_start_matches('/'));
                }
            }
            "deletedFolder" => {
                if let Some(p) = val.get("path").and_then(|v| v.as_str()) {
                    let folder = p.trim_matches('/');
                    let prefix = format!("{folder}/");
                    tree_map.retain(|k, _| k != folder && !k.starts_with(&prefix));
                }
            }
            _ => {}
        }
    }

    let entries: Vec<NewTreeEntry> = tree_map.into_values().collect();
    let new_total_bytes: i64 = entries.iter().map(|e| e.size_bytes.max(0)).sum();
    let net_delta = (new_total_bytes - old_total_bytes).max(0);
    if let Err(e) = auth::check_project_quota(&state, &project, net_delta).await {
        return hf_error_response(e);
    }

    let mut seed = format!(
        "{}:{}:{}:{}",
        repo.id,
        parent_oid.as_deref().unwrap_or(""),
        Utc::now().timestamp_nanos_opt().unwrap_or(0),
        summary
    );
    for e in &entries {
        seed.push('|');
        seed.push_str(&e.file_path);
        seed.push(':');
        seed.push_str(&e.blob_sha256);
    }
    let commit_oid = compute_commit_oid(&seed);

    let rev = match state
        .db
        .repos()
        .upsert_revision(
            repo.id,
            &rev_name,
            &commit_oid,
            parent_oid.as_deref(),
            Some(&summary),
            auth_ctx.actor_username(),
            true,
        )
        .await
    {
        Ok(r) => r,
        Err(e) => return hf_error_response(e),
    };

    if let Err(e) = state
        .db
        .repos()
        .replace_tree_entries(rev.id, repo.id, &entries, repo.is_pinned)
        .await
    {
        return hf_error_response(e);
    }

    // Header-only pure-Rust model inspection (<5ms) so VRAM metadata is immediately available.
    if let Err(e) = inspect_and_save_model_meta(&state.db, &state.cas, repo.id, rev.id).await {
        warn!(repo = %format!("{ns}/{repo_name}"), error = %e, "post-commit model inspect skipped");
    }

    let _ = state
        .db
        .audit()
        .record(NewAuditEvent {
            actor_user_id: auth_ctx.actor_user_id(),
            actor_token_prefix: auth_ctx.token_prefix.clone(),
            client_ip: auth_ctx.client_ip.clone(),
            action: "repo.push".to_string(),
            project_name: Some(ns.clone()),
            repo_name: Some(repo_name.clone()),
            revision_ref: Some(rev_name),
            bytes_transferred: bytes_added,
            status_code: 200,
            detail: json!({
                "commit_oid": commit_oid,
                "files": entries.len(),
                "summary": summary
            }),
            ..Default::default()
        })
        .await;

    let base_url = request_base_url(&headers);
    let commit_url = format!(
        "{base_url}/{}{ns}/{repo_name}/commit/{commit_oid}",
        kind.url_prefix()
    );
    info!(repo = %format!("{ns}/{repo_name}"), %commit_oid, files = entries.len(), "committed repo revision");

    (
        StatusCode::OK,
        Json(json!({
            "commitUrl": commit_url,
            "commitOid": commit_oid,
            "commitMessage": summary,
            "success": true
        })),
    )
        .into_response()
}
