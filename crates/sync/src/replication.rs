use crate::failover::FailoverChunkFetcher;
use crate::prewarm::{build_globset, should_include};
use crate::ratelimit::{throttle_stream, RateLimiter};
use base64::Engine;
use futures::StreamExt;
use neohub_db::repos::repositories::NewTreeEntry;
use neohub_hf_api::metadata::parse_upstream_tree;
use neohub_hf_api::upstream_client::{normalize_commit_oid, strip_quotes};
use neohub_hf_api::HfAppState;
use neohub_storage::{inspect_and_save_model_meta, open_blob_stream, write_stream_verified};
use neohub_types::{
    BlobState, NeoHubError, ProjectKind, ProjectVisibility, RepoKind, Result, SyncJob, SyncMode,
    UpstreamKind,
};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tracing::{debug, info};

const INLINE_PUSH_MAX_BYTES: i64 = 64 * 1024; // 64 KiB

/// Pull a repository snapshot incrementally from a peer NeoHub upstream (or named upstream).
/// Diffs remote tree SHA-256 digests against local ready CAS and transfers ONLY missing blobs.
pub async fn run_replicate_pull(state: &HfAppState, job: &SyncJob) -> Result<u64> {
    let ns = job
        .payload
        .namespace
        .as_deref()
        .ok_or_else(|| NeoHubError::BadRequest("replicate_pull missing namespace".into()))?;
    let repo_name = job
        .payload
        .repo
        .as_deref()
        .ok_or_else(|| NeoHubError::BadRequest("replicate_pull missing repo".into()))?;
    let kind = job.payload.repo_type.unwrap_or(RepoKind::Model);
    let rev_name = job.target_revision.as_deref().unwrap_or("main");
    let full_id = format!("{ns}/{repo_name}");
    let local_ns = job
        .payload
        .target_project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ns);
    let local_full_id = format!("{local_ns}/{repo_name}");
    let limiter = RateLimiter::from_kbps(job.payload.bandwidth_kbps);

    // is_overwrite = Some(false): keep an already-completed local revision.
    if job.payload.is_overwrite == Some(false) {
        if let Some(existing_repo) = state
            .db
            .repos()
            .get_by_ns_name(local_ns, kind, repo_name)
            .await?
        {
            let complete = state
                .db
                .repos()
                .get_revision(existing_repo.id, rev_name)
                .await?
                .is_some_and(|r| r.is_complete);
            if complete {
                info!(
                    local_repo = %local_full_id,
                    rev = %rev_name,
                    "replicate_pull skipped existing complete revision (is_overwrite=false)"
                );
                return Ok(0);
            }
        }
    }

    let allow = build_globset(&job.payload.allow_patterns)?;
    let ignore = build_globset(&job.payload.ignore_patterns)?;

    let upstreams = state.db.upstreams().list_enabled().await?;
    let peer = if let Some(src_name) = job.payload.source_upstream.as_deref() {
        upstreams
            .iter()
            .find(|u| u.name == src_name)
            .cloned()
            .ok_or_else(|| {
                NeoHubError::NotFound(format!("source upstream '{src_name}' not found"))
            })?
    } else {
        upstreams
            .iter()
            .find(|u| u.kind == UpstreamKind::NeoHub)
            .or_else(|| upstreams.first())
            .cloned()
            .ok_or_else(|| NeoHubError::Upstream("no enabled peer upstream configured".into()))?
    };

    let info_val = state
        .upstream
        .fetch_repo_info(&peer, kind, &full_id, Some(rev_name))
        .await?;
    let commit_oid = normalize_commit_oid(
        info_val.get("sha").and_then(|v| v.as_str()),
        &format!("{full_id}:{rev_name}"),
    );

    let tree_val = state
        .upstream
        .fetch_tree(&peer, kind, &full_id, &commit_oid, true)
        .await?;
    let items = tree_val
        .as_array()
        .ok_or_else(|| NeoHubError::Upstream("peer tree response was not an array".into()))?;
    let parsed = parse_upstream_tree(items);

    let selected: Vec<_> = parsed
        .into_iter()
        .filter(|e| should_include(&e.file_path, allow.as_ref(), ignore.as_ref()))
        .collect();
    let total_bytes: u64 = selected.iter().map(|e| e.size_bytes.max(0) as u64).sum();

    let project = if local_ns == ns {
        state.db.projects().ensure_proxy_project(ns).await?
    } else {
        state
            .db
            .projects()
            .create_or_get(
                local_ns,
                local_ns,
                ProjectVisibility::Public,
                ProjectKind::Hosted,
                None,
            )
            .await?
    };
    let repo = state
        .db
        .repos()
        .create_or_get(
            project.id,
            repo_name,
            kind,
            SyncMode::Mirror,
            Some(peer.id),
            Some(&full_id),
            false,
        )
        .await?;
    let rev = state
        .db
        .repos()
        .upsert_revision(
            repo.id,
            rev_name,
            &commit_oid,
            None,
            Some("Replicated from peer"),
            Some(&peer.name),
            false,
        )
        .await?;

    let mut final_entries = Vec::with_capacity(selected.len());
    let mut transferred_bytes = 0u64;
    let mut progress_bytes = 0u64;

    for entry in &selected {
        let already_ready = entry.blob_sha256.len() == 64
            && state
                .db
                .blobs()
                .get(&entry.blob_sha256)
                .await?
                .is_some_and(|b| b.storage_state == BlobState::Ready)
            && state.cas.exists(&entry.blob_sha256).await.unwrap_or(false);

        if already_ready {
            debug!(repo = %full_id, file = %entry.file_path, sha = %entry.blob_sha256, "replicate_pull CAS dedup skip");
            final_entries.push(entry.clone());
            progress_bytes += entry.size_bytes.max(0) as u64;
            let _ = state
                .db
                .sync_jobs()
                .heartbeat(job.id, progress_bytes as i64, total_bytes as i64)
                .await;
            continue;
        }

        let sz_u64 = entry.size_bytes.max(0) as u64;
        if entry.blob_sha256.len() == 64 && sz_u64 > state.inflight.chunk_size() {
            let fetcher = Arc::new(
                FailoverChunkFetcher::new(
                    state.clone(),
                    vec![peer.clone()],
                    kind,
                    full_id.clone(),
                    commit_oid.clone(),
                    entry.file_path.clone(),
                )
                .with_rate_limiter(limiter.clone()),
            );
            let (transfer, _) = state
                .inflight
                .get_or_spawn(
                    entry.blob_sha256.clone(),
                    Some(entry.blob_sha256.clone()),
                    sz_u64,
                    None,
                    state.cas.clone(),
                    state.db.clone(),
                    fetcher,
                )
                .await?;
            // Drain stream to wait for leader completion & promotion
            let mut s = transfer.subscribe_range_stream(state.cas.clone(), None);
            while let Some(chunk) = s.next().await {
                chunk.map_err(|e| NeoHubError::Upstream(e.to_string()))?;
            }
            transferred_bytes += sz_u64;
            progress_bytes += sz_u64;
            final_entries.push(entry.clone());
        } else {
            let resp = state
                .upstream
                .resolve_file(
                    &peer,
                    kind,
                    &full_id,
                    &commit_oid,
                    &entry.file_path,
                    None,
                    false,
                )
                .await?;
            let meta = resp.meta;
            let etag_raw = meta
                .linked_etag
                .as_deref()
                .or(meta.etag.as_deref())
                .map(strip_quotes);
            let expected_sha = (entry.blob_sha256.len() == 64)
                .then_some(entry.blob_sha256.as_str())
                .or_else(|| {
                    etag_raw
                        .as_deref()
                        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                });
            let expected_sz = meta.linked_size.or(meta.content_length);
            let stream = resp
                .stream
                .ok_or_else(|| NeoHubError::Upstream("missing peer stream body".into()))?;
            let stream = throttle_stream(
                stream.map(|r| r.map_err(|e| e.to_string())),
                limiter.clone(),
            );
            let (stored_sha, stored_sz) =
                write_stream_verified(&state.cas, stream, expected_sha, expected_sz).await?;
            state
                .db
                .blobs()
                .mark_ready(&stored_sha, stored_sz as i64, meta.content_type.as_deref())
                .await?;
            state.upstream_bytes.fetch_add(stored_sz, Ordering::Relaxed);
            metrics::counter!(
                "neohub_upstream_fetch_bytes_total",
                "site" => state.config.server.site_id.clone(),
                "upstream" => peer.name.clone(),
                "status" => "ok"
            )
            .increment(stored_sz);
            transferred_bytes += stored_sz;
            progress_bytes += stored_sz;
            final_entries.push(NewTreeEntry {
                file_path: entry.file_path.clone(),
                size_bytes: stored_sz as i64,
                blob_sha256: stored_sha,
                is_lfs: entry.is_lfs,
                upstream_etag: etag_raw,
            });
        }

        let _ = state
            .db
            .sync_jobs()
            .heartbeat(job.id, progress_bytes as i64, total_bytes as i64)
            .await;
    }

    state
        .db
        .repos()
        .replace_tree_entries(rev.id, repo.id, &final_entries, repo.is_pinned)
        .await?;
    state.db.repos().set_revision_complete(rev.id, true).await?;
    let _ = inspect_and_save_model_meta(&state.db, &state.cas, repo.id, rev.id).await;
    if job.payload.pin {
        state.db.repos().set_pinned(repo.id, true).await?;
    }

    info!(
        repo = %full_id,
        local_repo = %local_full_id,
        peer = %peer.name,
        files = final_entries.len(),
        transferred_bytes,
        "replicate_pull completed"
    );
    Ok(transferred_bytes)
}

/// Push a local repository revision incrementally to a peer NeoHub upstream via:
/// `POST /api/repos/create` -> Git LFS Batch (dedup!) -> streaming `PUT` for missing blobs -> Commit NDJSON.
pub async fn run_replicate_push(state: &HfAppState, job: &SyncJob) -> Result<u64> {
    let ns = job
        .payload
        .namespace
        .as_deref()
        .ok_or_else(|| NeoHubError::BadRequest("replicate_push missing namespace".into()))?;
    let repo_name = job
        .payload
        .repo
        .as_deref()
        .ok_or_else(|| NeoHubError::BadRequest("replicate_push missing repo".into()))?;
    let target_name =
        job.payload.target_upstream.as_deref().ok_or_else(|| {
            NeoHubError::BadRequest("replicate_push missing target_upstream".into())
        })?;
    let kind = job.payload.repo_type.unwrap_or(RepoKind::Model);
    let rev_name = job.target_revision.as_deref().unwrap_or("main");

    let target = state
        .db
        .upstreams()
        .get_by_name(target_name)
        .await?
        .ok_or_else(|| {
            NeoHubError::NotFound(format!("target upstream '{target_name}' not found"))
        })?;

    let repo = state
        .db
        .repos()
        .get_by_ns_name(ns, kind, repo_name)
        .await?
        .ok_or_else(|| NeoHubError::NotFound(format!("local repo '{ns}/{repo_name}' not found")))?;
    let rev = state
        .db
        .repos()
        .get_revision(repo.id, rev_name)
        .await?
        .ok_or_else(|| {
            NeoHubError::NotFound(format!(
                "revision '{rev_name}' not found in {ns}/{repo_name}"
            ))
        })?;
    let entries = state.db.repos().list_tree_entries(rev.id).await?;
    let total_bytes: u64 = entries.iter().map(|e| e.size_bytes.max(0) as u64).sum();

    let dst_ns = job
        .payload
        .target_project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ns);
    let dst_full_id = format!("{dst_ns}/{repo_name}");
    let limiter = RateLimiter::from_kbps(job.payload.bandwidth_kbps);

    // is_overwrite = Some(false): skip when the remote already has this branch.
    if job.payload.is_overwrite == Some(false) {
        match state
            .upstream
            .fetch_repo_info(&target, kind, &dst_full_id, Some(rev_name))
            .await
        {
            Ok(info)
                if info
                    .get("sha")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| !s.is_empty()) =>
            {
                info!(
                    repo = %format!("{ns}/{repo_name}"),
                    remote = %dst_full_id,
                    "replicate_push skipped existing remote revision (is_overwrite=false)"
                );
                return Ok(0);
            }
            Ok(_) => {}
            Err(NeoHubError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }

    let base = target.endpoint_url.trim_end_matches('/');
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .danger_accept_invalid_certs(target.insecure)
        .build()
        .map_err(|e| NeoHubError::Internal(e.to_string()))?;

    let auth_header = state.upstream_auth_header(&target)?;

    // 1. Ensure destination repo exists
    let mut create_req = client
        .post(format!("{base}/api/repos/create"))
        .json(&json!({
            "name": repo_name,
            "organization": dst_ns,
            "private": repo.is_private,
            "type": kind.as_db_str(),
            "exist_ok": true
        }));
    if let Some(ah) = &auth_header {
        create_req = create_req.header(reqwest::header::AUTHORIZATION, ah);
    }
    let create_resp = create_req
        .send()
        .await
        .map_err(|e| NeoHubError::Upstream(format!("peer create_repo failed: {e}")))?;
    if !create_resp.status().is_success() {
        return Err(NeoHubError::Upstream(format!(
            "peer create_repo returned HTTP {}",
            create_resp.status()
        )));
    }

    // 2. Partition entries into LFS vs inline regular
    let mut lfs_entries = Vec::new();
    let mut regular_entries = Vec::new();
    for e in &entries {
        if e.storage_state != Some(BlobState::Ready) {
            return Err(NeoHubError::BadRequest(format!(
                "local file '{}' blob {} is not ready",
                e.file_path, e.blob_sha256
            )));
        }
        if e.is_lfs || e.size_bytes > INLINE_PUSH_MAX_BYTES {
            lfs_entries.push(e);
        } else {
            regular_entries.push(e);
        }
    }

    let mut pushed_bytes = 0u64;

    // 3. LFS Batch dedup + streaming PUT only missing blobs
    if !lfs_entries.is_empty() {
        let mut uniq_objs: std::collections::BTreeMap<String, u64> =
            std::collections::BTreeMap::new();
        for e in &lfs_entries {
            uniq_objs.insert(e.blob_sha256.clone(), e.size_bytes.max(0) as u64);
        }
        let batch_objects: Vec<Value> = uniq_objs
            .iter()
            .map(|(oid, sz)| json!({ "oid": oid, "size": sz }))
            .collect();
        let batch_url = format!(
            "{base}/{}{dst_ns}/{repo_name}.git/info/lfs/objects/batch",
            kind.url_prefix()
        );
        let mut batch_req = client
            .post(&batch_url)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/vnd.git-lfs+json",
            )
            .json(&json!({
                "operation": "upload",
                "objects": batch_objects
            }));
        if let Some(ah) = &auth_header {
            batch_req = batch_req.header(reqwest::header::AUTHORIZATION, ah);
        }
        let batch_resp = batch_req
            .send()
            .await
            .map_err(|e| NeoHubError::Upstream(format!("peer LFS batch failed: {e}")))?;
        if !batch_resp.status().is_success() {
            return Err(NeoHubError::Upstream(format!(
                "peer LFS batch returned HTTP {}",
                batch_resp.status()
            )));
        }
        let batch_json: Value = batch_resp
            .json()
            .await
            .map_err(|e| NeoHubError::Upstream(format!("invalid peer LFS batch JSON: {e}")))?;

        if let Some(objs) = batch_json.get("objects").and_then(|v| v.as_array()) {
            for obj in objs {
                let oid = obj.get("oid").and_then(|v| v.as_str()).unwrap_or("");
                let size = obj.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                let Some(actions) = obj.get("actions") else {
                    debug!(%oid, "replicate_push LFS CAS dedup hit on peer");
                    continue;
                };
                if let Some(up_href) = actions
                    .get("upload")
                    .and_then(|u| u.get("href"))
                    .and_then(|v| v.as_str())
                {
                    let stream = open_blob_stream(&state.cas, oid, None, size).await?;
                    let body = reqwest::Body::wrap_stream(throttle_stream(
                        stream,
                        limiter.clone(),
                    ));
                    let put_resp = client
                        .put(up_href)
                        .header(reqwest::header::CONTENT_LENGTH, size)
                        .body(body)
                        .send()
                        .await
                        .map_err(|e| NeoHubError::Upstream(format!("peer LFS PUT failed: {e}")))?;
                    if !put_resp.status().is_success() {
                        return Err(NeoHubError::Upstream(format!(
                            "peer LFS PUT returned HTTP {}",
                            put_resp.status()
                        )));
                    }
                    pushed_bytes += size;
                }
                if let Some(vr_href) = actions
                    .get("verify")
                    .and_then(|u| u.get("href"))
                    .and_then(|v| v.as_str())
                {
                    let vr_resp = client.post(vr_href).send().await.map_err(|e| {
                        NeoHubError::Upstream(format!("peer LFS verify failed: {e}"))
                    })?;
                    if !vr_resp.status().is_success() {
                        return Err(NeoHubError::Upstream(format!(
                            "peer LFS verify returned HTTP {}",
                            vr_resp.status()
                        )));
                    }
                }
                let _ = state
                    .db
                    .sync_jobs()
                    .heartbeat(job.id, pushed_bytes as i64, total_bytes as i64)
                    .await;
            }
        }
    }

    // 4. Commit NDJSON
    let mut ndjson = String::new();
    ndjson.push_str(
        &json!({
            "key": "header",
            "value": { "summary": format!("Replicated from {}", state.config.server.site_id) }
        })
        .to_string(),
    );
    ndjson.push('\n');

    for e in regular_entries {
        let raw = neohub_storage::read_small_blob(
            &state.cas,
            &e.blob_sha256,
            (INLINE_PUSH_MAX_BYTES as usize).max(1024),
        )
        .await?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
        ndjson.push_str(
            &json!({
                "key": "file",
                "value": {
                    "path": e.file_path,
                    "encoding": "base64",
                    "content": b64
                }
            })
            .to_string(),
        );
        ndjson.push('\n');
        pushed_bytes += raw.len() as u64;
    }

    for e in lfs_entries {
        ndjson.push_str(
            &json!({
                "key": "lfsFile",
                "value": {
                    "path": e.file_path,
                    "algo": "sha256",
                    "oid": e.blob_sha256,
                    "size": e.size_bytes
                }
            })
            .to_string(),
        );
        ndjson.push('\n');
    }

    let commit_url = format!(
        "{base}/api/{}/{dst_ns}/{repo_name}/commit/{rev_name}",
        kind.api_segment()
    );
    let mut commit_req = client
        .post(&commit_url)
        .header(reqwest::header::CONTENT_TYPE, "application/x-ndjson")
        .body(ndjson);
    if let Some(ah) = &auth_header {
        commit_req = commit_req.header(reqwest::header::AUTHORIZATION, ah);
    }
    let commit_resp = commit_req
        .send()
        .await
        .map_err(|e| NeoHubError::Upstream(format!("peer commit failed: {e}")))?;
    if !commit_resp.status().is_success() {
        return Err(NeoHubError::Upstream(format!(
            "peer commit returned HTTP {}",
            commit_resp.status()
        )));
    }

    info!(
        repo = %format!("{ns}/{repo_name}"),
        remote = %dst_full_id,
        target = %target_name,
        pushed_bytes,
        "replicate_push completed"
    );
    Ok(pushed_bytes)
}
