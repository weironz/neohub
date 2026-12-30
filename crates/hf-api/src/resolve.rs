use crate::auth;
use crate::state::{hf_error_response, HfAppState};
use crate::upstream_client::{normalize_commit_oid, quote_etag, strip_quotes};
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use neohub_db::repos::audit::NewAuditEvent;
use neohub_db::repos::repositories::NewTreeEntry;
use neohub_storage::{open_blob_stream, write_stream_verified, ByteRange};
use neohub_types::{BlobState, NeoHubError, RepoKind, Result, SyncMode};
use std::str::FromStr;
use std::time::{Duration, Instant};
use tracing::{debug, warn};

pub async fn handle_model_resolve(
    State(state): State<HfAppState>,
    method: Method,
    headers: HeaderMap,
    Path((ns, repo, rev, file_path)): Path<(String, String, String, String)>,
) -> Response {
    let is_head = method == Method::HEAD;
    match resolve_inner(
        &state,
        RepoKind::Model,
        &ns,
        &repo,
        &rev,
        &file_path,
        &headers,
        is_head,
    )
    .await
    {
        Ok(resp) => resp,
        Err(e) => hf_error_response(e),
    }
}

pub async fn handle_dataset_resolve(
    State(state): State<HfAppState>,
    method: Method,
    headers: HeaderMap,
    Path((ns, repo, rev, file_path)): Path<(String, String, String, String)>,
) -> Response {
    let is_head = method == Method::HEAD;
    match resolve_inner(
        &state,
        RepoKind::Dataset,
        &ns,
        &repo,
        &rev,
        &file_path,
        &headers,
        is_head,
    )
    .await
    {
        Ok(resp) => resp,
        Err(e) => hf_error_response(e),
    }
}

pub async fn handle_space_resolve(
    State(state): State<HfAppState>,
    method: Method,
    headers: HeaderMap,
    Path((ns, repo, rev, file_path)): Path<(String, String, String, String)>,
) -> Response {
    let is_head = method == Method::HEAD;
    match resolve_inner(
        &state,
        RepoKind::Space,
        &ns,
        &repo,
        &rev,
        &file_path,
        &headers,
        is_head,
    )
    .await
    {
        Ok(resp) => resp,
        Err(e) => hf_error_response(e),
    }
}

pub async fn handle_typed_resolve(
    State(state): State<HfAppState>,
    method: Method,
    headers: HeaderMap,
    Path((repo_type_s, ns, repo, rev, file_path)): Path<(String, String, String, String, String)>,
) -> Response {
    let kind = match RepoKind::from_str(&repo_type_s) {
        Ok(k) => k,
        Err(e) => return hf_error_response(NeoHubError::BadRequest(e)),
    };
    let is_head = method == Method::HEAD;
    match resolve_inner(
        &state, kind, &ns, &repo, &rev, &file_path, &headers, is_head,
    )
    .await
    {
        Ok(resp) => resp,
        Err(e) => hf_error_response(e),
    }
}

#[allow(clippy::too_many_arguments)]
async fn resolve_inner(
    state: &HfAppState,
    kind: RepoKind,
    ns: &str,
    repo_name: &str,
    rev_name: &str,
    file_path: &str,
    req_headers: &HeaderMap,
    is_head: bool,
) -> Result<Response> {
    let started = Instant::now();
    let file_path = file_path.trim_start_matches('/');
    let range_str = req_headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let full_repo = format!("{ns}/{repo_name}");

    // 0. Authenticate & authorize read access BEFORE serving CAS or touching upstream.
    let auth_ctx = auth::extract_auth(state, req_headers).await?;
    let existing_repo = state.db.repos().get_by_ns_name(ns, kind, repo_name).await?;
    auth::authorize_read(state, &auth_ctx, ns, existing_repo.as_ref()).await?;

    let resp = resolve_authorized(
        state,
        kind,
        ns,
        repo_name,
        rev_name,
        file_path,
        range_str,
        is_head,
        existing_repo,
        &full_repo,
    )
    .await?;

    if !is_head {
        let mode = resp
            .headers()
            .get("x-neohub-cache")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let bytes = resp
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let status_code = resp.status().as_u16() as i32;
        let duration_ms = started.elapsed().as_millis() as i64;
        let db_audit = state.db.clone();
        let ns_c = ns.to_string();
        let repo_c = repo_name.to_string();
        let rev_c = rev_name.to_string();
        let fp_c = file_path.to_string();
        tokio::spawn(async move {
            let _ = db_audit
                .audit()
                .record(NewAuditEvent {
                    actor_user_id: auth_ctx.actor_user_id(),
                    actor_token_prefix: auth_ctx.token_prefix,
                    client_ip: auth_ctx.client_ip,
                    action: "repo.pull".to_string(),
                    project_name: Some(ns_c),
                    repo_name: Some(repo_c),
                    revision_ref: Some(rev_c),
                    bytes_transferred: bytes,
                    cache_hit_mode: mode,
                    status_code,
                    duration_ms,
                    detail: serde_json::json!({ "file_path": fp_c }),
                })
                .await;
        });
    }
    Ok(resp)
}

#[allow(clippy::too_many_arguments)]
async fn resolve_authorized(
    state: &HfAppState,
    kind: RepoKind,
    ns: &str,
    repo_name: &str,
    rev_name: &str,
    file_path: &str,
    range_str: Option<&str>,
    is_head: bool,
    existing_repo: Option<neohub_types::Repository>,
    full_repo: &str,
) -> Result<Response> {
    // 1. Check local DB for cached/hosted blob first (fast path — zero upstream roundtrips!)
    if let Some(repo) = &existing_repo {
        if let Some(rev) = state.db.repos().get_revision(repo.id, rev_name).await? {
            if let Some(entry) = state.db.repos().get_tree_entry(rev.id, file_path).await? {
                if let Some(blob) = state.db.blobs().get(&entry.blob_sha256).await? {
                    if blob.storage_state == BlobState::Ready
                        && state.cas.exists(&blob.sha256).await.unwrap_or(false)
                    {
                        debug!(repo = %full_repo, path = %file_path, "CAS HIT");
                        state.tracker.record_blob_hit(blob.sha256.clone());
                        state.tracker.record_repo_download(repo.id);
                        return serve_cas_blob(
                            state,
                            &blob.sha256,
                            blob.size_bytes.max(0) as u64,
                            &rev.commit_oid,
                            file_path,
                            range_str,
                            is_head,
                            "HIT",
                        )
                        .await;
                    }
                }
                if repo.sync_mode == SyncMode::Hosted {
                    return Err(NeoHubError::NotFound(format!(
                        "blob missing for hosted file {file_path}"
                    )));
                }
            } else if repo.sync_mode == SyncMode::Hosted {
                return Err(NeoHubError::NotFound(format!(
                    "file {file_path} not found in {full_repo}@{rev_name}"
                )));
            }
            // Also check sibling revisions sharing the exact same immutable commit_oid (e.g. main vs sha)
            if repo.sync_mode != SyncMode::Hosted {
                for other_rev in state
                    .db
                    .repos()
                    .list_revisions(repo.id)
                    .await
                    .unwrap_or_default()
                {
                    if other_rev.id == rev.id || other_rev.commit_oid != rev.commit_oid {
                        continue;
                    }
                    if let Some(entry) = state
                        .db
                        .repos()
                        .get_tree_entry(other_rev.id, file_path)
                        .await?
                    {
                        if let Some(blob) = state.db.blobs().get(&entry.blob_sha256).await? {
                            if blob.storage_state == BlobState::Ready
                                && state.cas.exists(&blob.sha256).await.unwrap_or(false)
                            {
                                state.tracker.record_blob_hit(blob.sha256.clone());
                                state.tracker.record_repo_download(repo.id);
                                return serve_cas_blob(
                                    state,
                                    &blob.sha256,
                                    blob.size_bytes.max(0) as u64,
                                    &rev.commit_oid,
                                    file_path,
                                    range_str,
                                    is_head,
                                    "HIT",
                                )
                                .await;
                            }
                        }
                    }
                }
            }
        } else if repo.sync_mode == SyncMode::Hosted {
            return Err(NeoHubError::NotFound(format!(
                "revision {rev_name} not found in {full_repo}"
            )));
        }
    }

    // 2. Cache MISS: pull from priority-ordered enabled upstreams with Xet cross-origin redirect handling.
    let upstreams = state.db.upstreams().list_enabled().await?;
    if upstreams.is_empty() {
        return Err(NeoHubError::NotFound(format!(
            "file {file_path} not cached and no upstreams configured"
        )));
    }

    let mut last_err = None;
    for up in &upstreams {
        // First issue a HEAD or direct GET to capture Hop-1 X-Repo-Commit / X-Linked-Etag / X-Linked-Size
        let up_res = state
            .upstream
            .resolve_file(
                up,
                kind,
                full_repo,
                rev_name,
                file_path,
                if is_head { range_str } else { None },
                is_head,
            )
            .await;

        let upstream_resp = match up_res {
            Ok(r) => r,
            Err(NeoHubError::NotFound(m)) => return Err(NeoHubError::NotFound(m)),
            Err(e) => {
                warn!(upstream = %up.name, repo = %full_repo, path = %file_path, error = %e, "upstream resolve failed");
                last_err = Some(e);
                continue;
            }
        };

        let meta = upstream_resp.meta;
        let commit_oid = normalize_commit_oid(
            meta.commit_oid.as_deref(),
            &format!("{full_repo}:{rev_name}"),
        );
        let etag_raw = meta
            .linked_etag
            .as_deref()
            .or(meta.etag.as_deref())
            .map(strip_quotes);
        let expected_sha256 = etag_raw
            .as_deref()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(|s| s.to_ascii_lowercase());
        let expected_size = meta.linked_size.or(meta.content_length);

        // If Hop 1 revealed a SHA-256 already ready in our local CAS, reuse immediately!
        if let Some(sha) = &expected_sha256 {
            if let Some(blob) = state.db.blobs().get(sha).await? {
                if blob.storage_state == BlobState::Ready
                    && state.cas.exists(sha).await.unwrap_or(false)
                {
                    let total_sz = blob.size_bytes.max(0) as u64;
                    persist_tree_mapping(
                        state,
                        ns,
                        repo_name,
                        kind,
                        up.id,
                        rev_name,
                        &commit_oid,
                        file_path,
                        sha,
                        total_sz as i64,
                        etag_raw.as_deref(),
                    )
                    .await?;
                    state.tracker.record_blob_hit(sha.clone());
                    return serve_cas_blob(
                        state,
                        sha,
                        total_sz,
                        &commit_oid,
                        file_path,
                        range_str,
                        is_head,
                        "HIT",
                    )
                    .await;
                }
            }
        }

        if is_head {
            let size = expected_size.unwrap_or(0);
            let etag = expected_sha256.clone().or(etag_raw).unwrap_or_else(|| {
                normalize_commit_oid(None, &format!("{commit_oid}:{file_path}"))
            });
            let mut resp = Response::new(Body::empty());
            *resp.status_mut() = meta.status;
            attach_hf_headers(
                resp.headers_mut(),
                file_path,
                &commit_oid,
                &etag,
                size,
                "MISS",
            );
            if let Ok(v) = HeaderValue::from_str(&size.to_string()) {
                resp.headers_mut().insert(header::CONTENT_LENGTH, v);
            }
            if let Some(ct) = meta.content_type {
                if let Ok(v) = HeaderValue::from_str(&ct) {
                    resp.headers_mut().insert(header::CONTENT_TYPE, v);
                }
            }
            return Ok(resp);
        }

        // Multi-chunk Singleflight + 16 MiB Chunk Bitmap stream-through path with chunk-level failover
        if let (Some(sha), Some(total_sz)) = (expected_sha256.clone(), expected_size) {
            if total_sz > state.inflight.chunk_size() {
                drop(upstream_resp.stream);
                let upstream_client = state.upstream.clone();
                let all_ups = upstreams.clone();
                let db_ref = state.db.clone();
                let full_repo_c = full_repo.to_string();
                let rev_c = rev_name.to_string();
                let path_c = file_path.to_string();
                let site_id_c = state.config.server.site_id.clone();
                let up_bytes_c = state.upstream_bytes.clone();
                let fetcher = std::sync::Arc::new(
                    move |start: u64, end: u64| -> neohub_storage::BoxChunkFuture {
                        let client = upstream_client.clone();
                        let ups = all_ups.clone();
                        let db = db_ref.clone();
                        let repo_ref = full_repo_c.clone();
                        let rev_ref = rev_c.clone();
                        let fp_ref = path_c.clone();
                        let site_ref = site_id_c.clone();
                        let ub_ref = up_bytes_c.clone();
                        Box::pin(async move {
                            let range_hdr = format!("bytes={start}-{end}");
                            let expected_len = (end - start + 1) as usize;
                            let mut last_chunk_err = None;
                            for cand in &ups {
                                let resp = match client
                                    .resolve_file(
                                        cand,
                                        kind,
                                        &repo_ref,
                                        &rev_ref,
                                        &fp_ref,
                                        Some(&range_hdr),
                                        false,
                                    )
                                    .await
                                {
                                    Ok(r) => r,
                                    Err(e) => {
                                        warn!(upstream = %cand.name, error = %e, "chunk fetch failed; trying next upstream");
                                        let _ = db
                                            .upstreams()
                                            .set_health(
                                                cand.id,
                                                neohub_types::UpstreamHealth::Degraded,
                                            )
                                            .await;
                                        last_chunk_err = Some(e);
                                        continue;
                                    }
                                };
                                let Some(mut s) = resp.stream else {
                                    last_chunk_err =
                                        Some(NeoHubError::Upstream("empty chunk stream".into()));
                                    continue;
                                };
                                let mut buf = bytes::BytesMut::with_capacity(expected_len);
                                let mut read_err = None;
                                while let Some(item) = s.next().await {
                                    match item {
                                        Ok(b) => buf.extend_from_slice(&b),
                                        Err(e) => {
                                            read_err = Some(NeoHubError::Upstream(e.to_string()));
                                            break;
                                        }
                                    }
                                }
                                if let Some(err) = read_err {
                                    let _ = db
                                        .upstreams()
                                        .set_health(cand.id, neohub_types::UpstreamHealth::Degraded)
                                        .await;
                                    last_chunk_err = Some(err);
                                    continue;
                                }
                                let out = if resp.meta.status == StatusCode::OK
                                    && buf.len() > expected_len
                                {
                                    buf.freeze().slice((start as usize)..=(end as usize))
                                } else {
                                    buf.freeze()
                                };
                                ub_ref.fetch_add(
                                    out.len() as u64,
                                    std::sync::atomic::Ordering::Relaxed,
                                );
                                metrics::counter!(
                                    "neohub_upstream_fetch_bytes_total",
                                    "site" => site_ref,
                                    "upstream" => cand.name.clone(),
                                    "status" => "ok"
                                )
                                .increment(out.len() as u64);
                                return Ok(out);
                            }
                            Err(last_chunk_err.unwrap_or_else(|| {
                                NeoHubError::Upstream("all upstreams failed for chunk".into())
                            }))
                        })
                    },
                );

                let (transfer, coalesced) = state
                    .inflight
                    .get_or_spawn(
                        sha.clone(),
                        Some(sha.clone()),
                        total_sz,
                        meta.content_type.clone(),
                        state.cas.clone(),
                        state.db.clone(),
                        fetcher,
                    )
                    .await?;

                if coalesced {
                    state
                        .coalesced_total
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    metrics::counter!(
                        "neohub_singleflight_coalesced_total",
                        "site" => state.config.server.site_id.clone()
                    )
                    .increment(1);
                }

                let _ = persist_tree_mapping(
                    state,
                    ns,
                    repo_name,
                    kind,
                    up.id,
                    rev_name,
                    &commit_oid,
                    file_path,
                    &sha,
                    total_sz as i64,
                    etag_raw.as_deref(),
                )
                .await;

                let parsed_range = match range_str {
                    Some(rs) => ByteRange::parse_header(rs, total_sz)?,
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
                if coalesced {
                    state
                        .hit_bytes
                        .fetch_add(content_len, std::sync::atomic::Ordering::Relaxed);
                    metrics::counter!(
                        "neohub_cache_hit_bytes_total",
                        "site" => state.config.server.site_id.clone(),
                        "mode" => "stream_through"
                    )
                    .increment(content_len);
                }
                let cache_hdr = if coalesced { "STREAM" } else { "MISS" };
                let body = Body::from_stream(
                    transfer.subscribe_range_stream(state.cas.clone(), parsed_range),
                );
                let mut resp = Response::new(body);
                *resp.status_mut() = status;
                attach_hf_headers(
                    resp.headers_mut(),
                    file_path,
                    &commit_oid,
                    &sha,
                    total_sz,
                    cache_hdr,
                );
                let mime = mime_guess::from_path(file_path).first_or_octet_stream();
                if let Ok(v) = HeaderValue::from_str(mime.as_ref()) {
                    resp.headers_mut().insert(header::CONTENT_TYPE, v);
                }
                if let Ok(v) = HeaderValue::from_str(&content_len.to_string()) {
                    resp.headers_mut().insert(header::CONTENT_LENGTH, v);
                }
                if let Some(cr) = content_range {
                    if let Ok(v) = HeaderValue::from_str(&cr) {
                        resp.headers_mut().insert(header::CONTENT_RANGE, v);
                    }
                }
                return Ok(resp);
            }
        }

        // Direct single-stream path into CAS staging (for small single-chunk blobs or unknown size)
        let Some(stream) = upstream_resp.stream else {
            return Err(NeoHubError::Upstream("missing upstream body stream".into()));
        };

        let (stored_sha, stored_size) = write_stream_verified(
            &state.cas,
            stream.map(|r| r.map_err(|e| e.to_string())),
            expected_sha256.as_deref(),
            expected_size,
        )
        .await?;

        state
            .upstream_bytes
            .fetch_add(stored_size, std::sync::atomic::Ordering::Relaxed);
        metrics::counter!("neohub_upstream_fetch_bytes_total", "site" => state.config.server.site_id.clone(), "upstream" => up.name.clone(), "status" => "ok")
            .increment(stored_size);

        state
            .db
            .blobs()
            .mark_ready(
                &stored_sha,
                stored_size as i64,
                meta.content_type.as_deref(),
            )
            .await?;

        persist_tree_mapping(
            state,
            ns,
            repo_name,
            kind,
            up.id,
            rev_name,
            &commit_oid,
            file_path,
            &stored_sha,
            stored_size as i64,
            etag_raw.as_deref(),
        )
        .await?;

        return serve_cas_blob(
            state,
            &stored_sha,
            stored_size,
            &commit_oid,
            file_path,
            range_str,
            false,
            "MISS",
        )
        .await;
    }

    Err(last_err.unwrap_or_else(|| {
        NeoHubError::Upstream(format!("all upstreams failed for {full_repo}/{file_path}"))
    }))
}

#[allow(clippy::too_many_arguments)]
async fn serve_cas_blob(
    state: &HfAppState,
    sha256: &str,
    total_size: u64,
    commit_oid: &str,
    file_path: &str,
    range_str: Option<&str>,
    is_head: bool,
    cache_status: &str,
) -> Result<Response> {
    // Optional S3 307 presigned URL offload for ready blobs
    if state.cas.s3_presigned_enabled() {
        if let Some(url) = state
            .cas
            .presign_get(sha256, Duration::from_secs(900))
            .await?
        {
            if cache_status == "HIT" && !is_head {
                metrics::counter!("neohub_cache_hit_bytes_total", "site" => state.config.server.site_id.clone(), "mode" => "hit")
                    .increment(total_size);
            }
            let mut resp = StatusCode::TEMPORARY_REDIRECT.into_response();
            attach_hf_headers(
                resp.headers_mut(),
                file_path,
                commit_oid,
                sha256,
                total_size,
                cache_status,
            );
            if let Ok(loc) = HeaderValue::from_str(&url) {
                resp.headers_mut().insert(header::LOCATION, loc);
            }
            return Ok(resp);
        }
    }

    let parsed_range = match range_str {
        Some(rs) => ByteRange::parse_header(rs, total_size)?,
        None => None,
    };

    let (status, content_len, content_range) = match parsed_range {
        Some(r) => (
            StatusCode::PARTIAL_CONTENT,
            r.len(),
            Some(r.content_range_header(total_size)),
        ),
        None => (StatusCode::OK, total_size, None),
    };

    if cache_status == "HIT" && !is_head {
        state
            .hit_bytes
            .fetch_add(content_len, std::sync::atomic::Ordering::Relaxed);
        metrics::counter!("neohub_cache_hit_bytes_total", "site" => state.config.server.site_id.clone(), "mode" => "hit")
            .increment(content_len);
    }

    let body = if is_head {
        Body::empty()
    } else {
        let s = open_blob_stream(&state.cas, sha256, parsed_range, total_size).await?;
        Body::from_stream(s)
    };

    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    attach_hf_headers(
        resp.headers_mut(),
        file_path,
        commit_oid,
        sha256,
        total_size,
        cache_status,
    );
    let mime = mime_guess::from_path(file_path).first_or_octet_stream();
    if let Ok(v) = HeaderValue::from_str(mime.as_ref()) {
        resp.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    if let Ok(v) = HeaderValue::from_str(&content_len.to_string()) {
        resp.headers_mut().insert(header::CONTENT_LENGTH, v);
    }
    if let Some(cr) = content_range {
        if let Ok(v) = HeaderValue::from_str(&cr) {
            resp.headers_mut().insert(header::CONTENT_RANGE, v);
        }
    }
    Ok(resp)
}

pub fn attach_hf_headers(
    headers: &mut HeaderMap,
    file_path: &str,
    commit_oid: &str,
    etag_raw: &str,
    total_size: u64,
    cache_status: &str,
) {
    let quoted = quote_etag(etag_raw);
    if let Ok(v) = HeaderValue::from_str(&quoted) {
        headers.insert(header::ETAG, v.clone());
        headers.insert("x-linked-etag", v);
    }
    if let Ok(v) = HeaderValue::from_str(commit_oid) {
        headers.insert("x-repo-commit", v);
    }
    if let Ok(v) = HeaderValue::from_str(&total_size.to_string()) {
        headers.insert("x-linked-size", v);
    }
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Ok(v) = HeaderValue::from_str(cache_status) {
        headers.insert("x-neohub-cache", v);
    }
    let filename = file_path.rsplit('/').next().unwrap_or(file_path);
    let clean_name = filename.replace('"', "");
    if let Ok(v) = HeaderValue::from_str(&format!("inline; filename=\"{clean_name}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
}

#[allow(clippy::too_many_arguments)]
async fn persist_tree_mapping(
    state: &HfAppState,
    ns: &str,
    repo_name: &str,
    kind: RepoKind,
    upstream_id: uuid::Uuid,
    rev_name: &str,
    commit_oid: &str,
    file_path: &str,
    sha256: &str,
    size_bytes: i64,
    upstream_etag: Option<&str>,
) -> Result<()> {
    let full = format!("{ns}/{repo_name}");
    let project = state.db.projects().ensure_proxy_project(ns).await?;
    let repo = state
        .db
        .repos()
        .create_or_get(
            project.id,
            repo_name,
            kind,
            SyncMode::ProxyCache,
            Some(upstream_id),
            Some(&full),
            false,
        )
        .await?;
    let rev = state
        .db
        .repos()
        .upsert_revision(repo.id, rev_name, commit_oid, None, None, None, false)
        .await?;
    let is_lfs = size_bytes > 10 * 1024 * 1024
        || file_path.ends_with(".safetensors")
        || file_path.ends_with(".gguf")
        || file_path.ends_with(".bin");
    state
        .db
        .repos()
        .upsert_tree_entry(
            rev.id,
            &NewTreeEntry {
                file_path: file_path.to_string(),
                size_bytes,
                blob_sha256: sha256.to_string(),
                is_lfs,
                upstream_etag: upstream_etag.map(|s| s.to_string()),
            },
        )
        .await?;
    state
        .db
        .blobs()
        .adjust_ref_and_pin(sha256, 1, i64::from(repo.is_pinned))
        .await?;
    Ok(())
}
