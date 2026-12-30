use globset::{Glob, GlobSet, GlobSetBuilder};
use neohub_db::repos::repositories::NewTreeEntry;
use neohub_hf_api::metadata::parse_upstream_tree;
use neohub_hf_api::upstream_client::{normalize_commit_oid, strip_quotes};
use neohub_hf_api::HfAppState;
use neohub_storage::write_stream_verified;
use neohub_types::{BlobState, NeoHubError, RepoKind, Result, SyncJob, SyncMode};
use tracing::{info, warn};
use uuid::Uuid;

pub fn build_globset(patterns: &[String]) -> Result<Option<GlobSet>> {
    if patterns.is_empty() {
        return Ok(None);
    }
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        let g = Glob::new(p)
            .map_err(|e| NeoHubError::BadRequest(format!("invalid glob '{p}': {e}")))?;
        b.add(g);
    }
    let gs = b
        .build()
        .map_err(|e| NeoHubError::BadRequest(format!("globset build failed: {e}")))?;
    Ok(Some(gs))
}

pub fn should_include(path: &str, allow: Option<&GlobSet>, ignore: Option<&GlobSet>) -> bool {
    if let Some(ig) = ignore {
        if ig.is_match(path) {
            return false;
        }
    }
    match allow {
        Some(al) => al.is_match(path),
        None => true,
    }
}

pub async fn run_prewarm_job(state: &HfAppState, job: &SyncJob) -> Result<u64> {
    let ns = job
        .payload
        .namespace
        .as_deref()
        .ok_or_else(|| NeoHubError::BadRequest("prewarm payload missing namespace".into()))?;
    let repo_name = job
        .payload
        .repo
        .as_deref()
        .ok_or_else(|| NeoHubError::BadRequest("prewarm payload missing repo".into()))?;
    let kind = job.payload.repo_type.unwrap_or(RepoKind::Model);
    let rev_name = job.target_revision.as_deref().unwrap_or("main");
    let full_id = format!("{ns}/{repo_name}");

    let allow = build_globset(&job.payload.allow_patterns)?;
    let ignore = build_globset(&job.payload.ignore_patterns)?;

    let upstreams = state.db.upstreams().list_enabled().await?;
    let up = if let Some(src_name) = &job.payload.source_upstream {
        upstreams
            .iter()
            .find(|u| u.name == *src_name)
            .ok_or_else(|| NeoHubError::NotFound(format!("upstream '{src_name}' not found")))?
    } else {
        upstreams
            .first()
            .ok_or_else(|| NeoHubError::Upstream("no enabled upstream configured".into()))?
    };

    let info_val = state
        .upstream
        .fetch_repo_info(up, kind, &full_id, Some(rev_name))
        .await?;
    let commit_oid = normalize_commit_oid(
        info_val.get("sha").and_then(|v| v.as_str()),
        &format!("{full_id}:{rev_name}"),
    );

    let tree_val = state
        .upstream
        .fetch_tree(up, kind, &full_id, &commit_oid, true)
        .await?;
    let items = tree_val
        .as_array()
        .ok_or_else(|| NeoHubError::Upstream("upstream tree response was not an array".into()))?;
    let parsed_entries = parse_upstream_tree(items);

    let selected: Vec<_> = parsed_entries
        .into_iter()
        .filter(|e| should_include(&e.file_path, allow.as_ref(), ignore.as_ref()))
        .collect();
    let total_bytes: u64 = selected.iter().map(|e| e.size_bytes.max(0) as u64).sum();

    let project = state.db.projects().ensure_proxy_project(ns).await?;
    let repo = state
        .db
        .repos()
        .create_or_get(
            project.id,
            repo_name,
            kind,
            SyncMode::ProxyCache,
            Some(up.id),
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
            Some("Prewarmed snapshot"),
            Some(&up.name),
            false,
        )
        .await?;

    let mut final_entries: Vec<NewTreeEntry> = Vec::with_capacity(selected.len());
    let mut done_bytes = 0u64;

    for entry in &selected {
        // Check if blob already exists in CAS
        let already_ready = entry.blob_sha256.len() == 64
            && state
                .db
                .blobs()
                .get(&entry.blob_sha256)
                .await?
                .is_some_and(|b| b.storage_state == BlobState::Ready)
            && state.cas.exists(&entry.blob_sha256).await.unwrap_or(false);

        if already_ready {
            final_entries.push(entry.clone());
            done_bytes += entry.size_bytes.max(0) as u64;
            let _ = state
                .db
                .sync_jobs()
                .heartbeat(job.id, done_bytes as i64, total_bytes as i64)
                .await;
            continue;
        }

        let sz_u64 = entry.size_bytes.max(0) as u64;
        if entry.blob_sha256.len() == 64 && sz_u64 > state.inflight.chunk_size() {
            use futures::StreamExt;
            let fetcher = std::sync::Arc::new(crate::failover::FailoverChunkFetcher::new(
                state.clone(),
                upstreams.clone(),
                kind,
                full_id.clone(),
                commit_oid.clone(),
                entry.file_path.clone(),
            ));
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
            let mut s = transfer.subscribe_range_stream(state.cas.clone(), None);
            while let Some(chunk) = s.next().await {
                chunk.map_err(|e| NeoHubError::Upstream(e.to_string()))?;
            }
            final_entries.push(entry.clone());
            done_bytes += sz_u64;
            let _ = state
                .db
                .sync_jobs()
                .heartbeat(job.id, done_bytes as i64, total_bytes as i64)
                .await;
            continue;
        }

        let mut last_err = None;
        let mut downloaded = None;
        for cand in &upstreams {
            match state
                .upstream
                .resolve_file(
                    cand,
                    kind,
                    &full_id,
                    &commit_oid,
                    &entry.file_path,
                    None,
                    false,
                )
                .await
            {
                Ok(resp) => {
                    let meta = resp.meta;
                    let etag_raw = meta
                        .linked_etag
                        .as_deref()
                        .or(meta.etag.as_deref())
                        .map(strip_quotes);
                    let expected_sha = etag_raw
                        .as_deref()
                        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                        .map(|s| s.to_ascii_lowercase());
                    let expected_sz = meta.linked_size.or(meta.content_length);

                    let Some(stream) = resp.stream else {
                        last_err = Some(NeoHubError::Upstream("missing stream body".into()));
                        continue;
                    };
                    use futures::StreamExt;
                    match write_stream_verified(
                        &state.cas,
                        stream.map(|r| r.map_err(|e| e.to_string())),
                        expected_sha.as_deref(),
                        expected_sz,
                    )
                    .await
                    {
                        Ok((stored_sha, stored_sz)) => {
                            downloaded = Some((
                                cand.name.clone(),
                                stored_sha,
                                stored_sz,
                                meta.content_type,
                                etag_raw,
                            ));
                            break;
                        }
                        Err(e) => {
                            last_err = Some(e);
                        }
                    }
                }
                Err(e) => {
                    warn!(upstream = %cand.name, file = %entry.file_path, error = %e, "prewarm small file fetch failed; trying next upstream");
                    last_err = Some(e);
                }
            }
        }
        let (used_up_name, stored_sha, stored_sz, content_type, etag_raw) =
            downloaded.ok_or_else(|| {
                last_err.unwrap_or_else(|| {
                    NeoHubError::Upstream(format!("all upstreams failed for {}", entry.file_path))
                })
            })?;

        state
            .db
            .blobs()
            .mark_ready(&stored_sha, stored_sz as i64, content_type.as_deref())
            .await?;

        state
            .upstream_bytes
            .fetch_add(stored_sz, std::sync::atomic::Ordering::Relaxed);
        metrics::counter!("neohub_upstream_fetch_bytes_total", "site" => state.config.server.site_id.clone(), "upstream" => used_up_name, "status" => "ok")
            .increment(stored_sz);

        final_entries.push(NewTreeEntry {
            file_path: entry.file_path.clone(),
            size_bytes: stored_sz as i64,
            blob_sha256: stored_sha,
            is_lfs: entry.is_lfs,
            upstream_etag: etag_raw,
        });
        done_bytes += stored_sz;
        let _ = state
            .db
            .sync_jobs()
            .heartbeat(job.id, done_bytes as i64, total_bytes as i64)
            .await;
    }

    state
        .db
        .repos()
        .replace_tree_entries(rev.id, repo.id, &final_entries, repo.is_pinned)
        .await?;
    state.db.repos().set_revision_complete(rev.id, true).await?;

    if let Err(e) = inspect_and_save_model_meta(state, repo.id, rev.id).await {
        warn!(repo = %full_id, error = %e, "model inspection skipped");
    }

    if job.payload.pin {
        state.db.repos().set_pinned(repo.id, true).await?;
    }

    info!(repo = %full_id, files = final_entries.len(), total_bytes = done_bytes, "prewarm completed");
    Ok(done_bytes)
}

/// Run the pure-Rust `safetensors` / `GGUF` inspector on all ready files of `revision_id`
/// and store the extracted architecture & VRAM sizing metadata in `repositories.model_meta`.
pub async fn inspect_and_save_model_meta(
    state: &HfAppState,
    repo_id: Uuid,
    revision_id: Uuid,
) -> Result<()> {
    neohub_storage::inspect_and_save_model_meta(&state.db, &state.cas, repo_id, revision_id).await
}
