use crate::auth;
use crate::state::{hf_error_response, HfAppState};
use crate::upstream_client::normalize_commit_oid;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use neohub_db::repos::repositories::NewTreeEntry;
use neohub_types::{
    HfCommitAuthor, HfCommitInfo, HfGitRefInfo, HfGitRefs, HfLfsPointer, HfRepoInfo,
    HfRepoListItem, HfSibling, HfTreeEntry, HfTreeSize, NeoHubError, RepoKind, Result, SyncMode,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::str::FromStr;
use tracing::warn;

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    pub search: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct TreeQuery {
    pub recursive: Option<bool>,
    pub expand: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct InfoQuery {
    pub blobs: Option<bool>,
}

pub async fn handle_validate_yaml() -> Response {
    Json(json!({ "errors": [], "warnings": [] })).into_response()
}

async fn check_repo_read_auth(
    state: &HfAppState,
    headers: &HeaderMap,
    kind: RepoKind,
    ns: &str,
    repo: &str,
) -> Result<Option<neohub_types::Repository>> {
    let auth_ctx = auth::extract_auth(state, headers).await?;
    let existing = state.db.repos().get_by_ns_name(ns, kind, repo).await?;
    auth::authorize_read(state, &auth_ctx, ns, existing.as_ref()).await?;
    Ok(existing)
}

pub async fn handle_list_repos(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(repo_type_s): Path<String>,
    Query(q): Query<ListQuery>,
) -> Response {
    let kind = match RepoKind::from_str(&repo_type_s) {
        Ok(k) => k,
        Err(e) => return hf_error_response(NeoHubError::BadRequest(e)),
    };
    let auth_ctx = match auth::extract_auth(&state, &headers).await {
        Ok(a) => a,
        Err(e) => return hf_error_response(e),
    };
    match state
        .db
        .repos()
        .list(Some(kind), q.search.as_deref(), q.limit.unwrap_or(50))
        .await
    {
        Ok(repos) => {
            let mut items = Vec::new();
            for r in repos {
                if !auth::can_read_repo(&state, &auth_ctx, &r).await {
                    continue;
                }
                let full = format!("{}/{}", r.project_name, r.name);
                items.push(HfRepoListItem {
                    id: full.clone(),
                    model_id: (kind == RepoKind::Model).then_some(full),
                    private: r.is_private,
                    downloads: r.download_count,
                    likes: 0,
                    trending_score: 0,
                    tags: vec![],
                });
            }
            Json(items).into_response()
        }
        Err(e) => hf_error_response(e),
    }
}

pub async fn handle_repo_info(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((repo_type_s, ns, repo)): Path<(String, String, String)>,
    Query(q): Query<InfoQuery>,
) -> Response {
    let kind = match RepoKind::from_str(&repo_type_s) {
        Ok(k) => k,
        Err(e) => return hf_error_response(NeoHubError::BadRequest(e)),
    };
    if let Err(e) = check_repo_read_auth(&state, &headers, kind, &ns, &repo).await {
        return hf_error_response(e);
    }
    match build_repo_info(&state, kind, &ns, &repo, None, q.blobs.unwrap_or(false)).await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => hf_error_response(e),
    }
}

pub async fn handle_repo_info_revision(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((repo_type_s, ns, repo, rev)): Path<(String, String, String, String)>,
    Query(q): Query<InfoQuery>,
) -> Response {
    let kind = match RepoKind::from_str(&repo_type_s) {
        Ok(k) => k,
        Err(e) => return hf_error_response(NeoHubError::BadRequest(e)),
    };
    if let Err(e) = check_repo_read_auth(&state, &headers, kind, &ns, &repo).await {
        return hf_error_response(e);
    }
    match build_repo_info(
        &state,
        kind,
        &ns,
        &repo,
        Some(&rev),
        q.blobs.unwrap_or(false),
    )
    .await
    {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => hf_error_response(e),
    }
}

pub async fn handle_tree_root(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((repo_type_s, ns, repo, rev)): Path<(String, String, String, String)>,
    Query(q): Query<TreeQuery>,
) -> Response {
    let kind = match RepoKind::from_str(&repo_type_s) {
        Ok(k) => k,
        Err(e) => return hf_error_response(NeoHubError::BadRequest(e)),
    };
    if let Err(e) = check_repo_read_auth(&state, &headers, kind, &ns, &repo).await {
        return hf_error_response(e);
    }
    match build_tree(
        &state,
        kind,
        &ns,
        &repo,
        &rev,
        "",
        q.recursive.unwrap_or(false),
        q.expand.unwrap_or(false),
    )
    .await
    {
        Ok(entries) => Json(entries).into_response(),
        Err(e) => hf_error_response(e),
    }
}

pub async fn handle_tree_path(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((repo_type_s, ns, repo, rev, sub_path)): Path<(String, String, String, String, String)>,
    Query(q): Query<TreeQuery>,
) -> Response {
    let kind = match RepoKind::from_str(&repo_type_s) {
        Ok(k) => k,
        Err(e) => return hf_error_response(NeoHubError::BadRequest(e)),
    };
    if let Err(e) = check_repo_read_auth(&state, &headers, kind, &ns, &repo).await {
        return hf_error_response(e);
    }
    match build_tree(
        &state,
        kind,
        &ns,
        &repo,
        &rev,
        sub_path.trim_matches('/'),
        q.recursive.unwrap_or(false),
        q.expand.unwrap_or(false),
    )
    .await
    {
        Ok(entries) => Json(entries).into_response(),
        Err(e) => hf_error_response(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct PathsInfoRequest {
    pub paths: Vec<String>,
}

pub async fn handle_paths_info(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((repo_type_s, ns, repo, rev)): Path<(String, String, String, String)>,
    Json(req): Json<PathsInfoRequest>,
) -> Response {
    let kind = match RepoKind::from_str(&repo_type_s) {
        Ok(k) => k,
        Err(e) => return hf_error_response(NeoHubError::BadRequest(e)),
    };
    if let Err(e) = check_repo_read_auth(&state, &headers, kind, &ns, &repo).await {
        return hf_error_response(e);
    }
    match build_tree(&state, kind, &ns, &repo, &rev, "", true, false).await {
        Ok(entries) => {
            let wanted: std::collections::HashSet<&str> = req
                .paths
                .iter()
                .map(|s| s.trim_start_matches('/'))
                .collect();
            let filtered: Vec<HfTreeEntry> = entries
                .into_iter()
                .filter(|e| wanted.contains(e.path.as_str()))
                .collect();
            Json(filtered).into_response()
        }
        Err(e) => hf_error_response(e),
    }
}

pub async fn handle_treesize(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((repo_type_s, ns, repo, rev)): Path<(String, String, String, String)>,
) -> Response {
    let kind = match RepoKind::from_str(&repo_type_s) {
        Ok(k) => k,
        Err(e) => return hf_error_response(NeoHubError::BadRequest(e)),
    };
    if let Err(e) = check_repo_read_auth(&state, &headers, kind, &ns, &repo).await {
        return hf_error_response(e);
    }
    match build_tree(&state, kind, &ns, &repo, &rev, "", true, false).await {
        Ok(entries) => {
            let size: i64 = entries.iter().map(|e| e.size).sum();
            Json(HfTreeSize {
                path: "/".into(),
                size,
            })
            .into_response()
        }
        Err(e) => hf_error_response(e),
    }
}

pub async fn handle_refs(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((repo_type_s, ns, repo)): Path<(String, String, String)>,
) -> Response {
    let kind = match RepoKind::from_str(&repo_type_s) {
        Ok(k) => k,
        Err(e) => return hf_error_response(NeoHubError::BadRequest(e)),
    };
    let r = match check_repo_read_auth(&state, &headers, kind, &ns, &repo).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return hf_error_response(NeoHubError::NotFound(format!("{ns}/{repo} not found")))
        }
        Err(e) => return hf_error_response(e),
    };
    let revs = state
        .db
        .repos()
        .list_revisions(r.id)
        .await
        .unwrap_or_default();
    let branches = revs
        .into_iter()
        .map(|rv| HfGitRefInfo {
            name: rv.ref_name.clone(),
            git_ref: format!("refs/heads/{}", rv.ref_name),
            target_commit: rv.commit_oid,
        })
        .collect();
    Json(HfGitRefs {
        branches,
        converts: vec![],
        tags: vec![],
    })
    .into_response()
}

pub async fn handle_commits(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path((repo_type_s, ns, repo, rev)): Path<(String, String, String, String)>,
) -> Response {
    let kind = match RepoKind::from_str(&repo_type_s) {
        Ok(k) => k,
        Err(e) => return hf_error_response(NeoHubError::BadRequest(e)),
    };
    let r = match check_repo_read_auth(&state, &headers, kind, &ns, &repo).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return hf_error_response(NeoHubError::NotFound(format!("{ns}/{repo} not found")))
        }
        Err(e) => return hf_error_response(e),
    };
    let Some(rv) = state
        .db
        .repos()
        .get_revision(r.id, &rev)
        .await
        .ok()
        .flatten()
    else {
        return hf_error_response(NeoHubError::NotFound(format!("revision {rev} not found")));
    };
    let msg = rv.commit_message.unwrap_or_else(|| "Snapshot".into());
    Json(vec![HfCommitInfo {
        id: rv.commit_oid,
        title: msg.lines().next().unwrap_or("Snapshot").to_string(),
        message: msg,
        authors: vec![HfCommitAuthor {
            user: rv.author_name.unwrap_or_else(|| "neohub".into()),
        }],
        date: neohub_types::format_ts_utc(rv.updated_at),
    }])
    .into_response()
}

async fn build_repo_info(
    state: &HfAppState,
    kind: RepoKind,
    ns: &str,
    repo_name: &str,
    requested_rev: Option<&str>,
    include_blobs: bool,
) -> Result<Value> {
    let rev_name = requested_rev.unwrap_or("main");
    let full_id = format!("{ns}/{repo_name}");

    let existing = state.db.repos().get_by_ns_name(ns, kind, repo_name).await?;
    if let Some(repo) = &existing {
        if repo.sync_mode == SyncMode::Hosted {
            let rv = state.db.repos().get_revision(repo.id, rev_name).await?;
            let (sha, entries) = match rv {
                Some(rv) => (
                    rv.commit_oid,
                    state.db.repos().list_tree_entries(rv.id).await?,
                ),
                None => (normalize_commit_oid(None, &full_id), vec![]),
            };
            return Ok(serde_json::to_value(HfRepoInfo {
                id: full_id.clone(),
                model_id: (kind == RepoKind::Model).then_some(full_id),
                sha,
                private: repo.is_private,
                disabled: false,
                gated: false,
                downloads: repo.download_count,
                likes: 0,
                tags: vec![],
                card_data: None,
                siblings: entries
                    .into_iter()
                    .map(|e| HfSibling {
                        rfilename: e.file_path,
                        size: include_blobs.then_some(e.size_bytes),
                        lfs: (include_blobs && e.is_lfs).then_some(HfLfsPointer {
                            oid: e.blob_sha256,
                            size: e.size_bytes,
                            pointer_size: 130,
                        }),
                    })
                    .collect(),
                safetensors: repo.model_meta.total_parameters.map(|p| {
                    json!({
                        "total": p,
                        "parameters": {
                            repo.model_meta.dominant_dtype.clone().unwrap_or_else(|| "F16".into()): p
                        }
                    })
                }),
                created_at: Some(neohub_types::format_ts_utc(repo.created_at)),
                last_modified: Some(neohub_types::format_ts_utc(repo.updated_at)),
                used_storage: repo.total_size_bytes,
            })
            .unwrap());
        }
    }

    // Check TTL cache for proxy repos
    let ttl_secs = state.config.server.metadata_ttl_secs as i64;
    let cached_rev = if let Some(repo) = &existing {
        state.db.repos().get_revision(repo.id, rev_name).await?
    } else {
        None
    };

    let is_fresh = cached_rev
        .as_ref()
        .and_then(|rv| rv.upstream_synced_at)
        .is_some_and(|ts| (Utc::now() - ts).num_seconds() < ttl_secs);

    if is_fresh {
        if let (Some(repo), Some(rv)) = (&existing, &cached_rev) {
            let entries = state.db.repos().list_tree_entries(rv.id).await?;
            return Ok(build_proxy_info_json(
                repo,
                kind,
                &rv.commit_oid,
                &entries,
                include_blobs,
            ));
        }
    }

    // Fetch fresh metadata from enabled upstreams
    let upstreams = state.db.upstreams().list_enabled().await?;
    let mut last_err = None;
    for up in &upstreams {
        match state
            .upstream
            .fetch_repo_info(up, kind, &full_id, requested_rev)
            .await
        {
            Ok(mut val) => {
                // Ensure X-Repo-Commit / sha is always a valid 40-char lowercase hex OID
                let raw_sha = val.get("sha").and_then(|v| v.as_str());
                let commit_oid = normalize_commit_oid(raw_sha, &format!("{full_id}:{rev_name}"));
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("sha".into(), Value::String(commit_oid.clone()));
                    if kind == RepoKind::Model && !obj.contains_key("modelId") {
                        obj.insert("modelId".into(), Value::String(full_id.clone()));
                    }
                }
                // Persist snapshot locally (project + repo + revision + best-effort tree entries)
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
                let rv = state
                    .db
                    .repos()
                    .upsert_revision(
                        repo.id,
                        rev_name,
                        &commit_oid,
                        None,
                        Some("Upstream snapshot"),
                        Some(&up.name),
                        false,
                    )
                    .await?;
                // Only seed tree entries if this revision has none yet (avoid clobbering real CAS SHA-256 pointers)
                let existing_entries = state
                    .db
                    .repos()
                    .list_tree_entries(rv.id)
                    .await
                    .unwrap_or_default();
                if existing_entries.is_empty() {
                    if let Ok(Value::Array(items)) = state
                        .upstream
                        .fetch_tree(up, kind, &full_id, &commit_oid, true)
                        .await
                    {
                        let tree_entries = parse_upstream_tree(&items);
                        if !tree_entries.is_empty() {
                            let _ = state
                                .db
                                .repos()
                                .replace_tree_entries(rv.id, repo.id, &tree_entries, repo.is_pinned)
                                .await;
                        }
                    }
                }
                return Ok(val);
            }
            Err(NeoHubError::NotFound(m)) => return Err(NeoHubError::NotFound(m)),
            Err(e) => {
                warn!(upstream = %up.name, repo = %full_id, error = %e, "upstream repo info fetch failed");
                last_err = Some(e);
            }
        }
    }

    // Stale-if-Error fallback: serve local cached snapshot if upstream is unreachable!
    if let (Some(repo), Some(rv)) = (existing, cached_rev) {
        let entries = state.db.repos().list_tree_entries(rv.id).await?;
        warn!(repo = %full_id, "serving stale local snapshot after upstream error");
        return Ok(build_proxy_info_json(
            &repo,
            kind,
            &rv.commit_oid,
            &entries,
            include_blobs,
        ));
    }

    Err(last_err.unwrap_or_else(|| {
        NeoHubError::NotFound(format!(
            "repository '{full_id}' not found and no upstream available"
        ))
    }))
}

#[allow(clippy::too_many_arguments)]
async fn build_tree(
    state: &HfAppState,
    kind: RepoKind,
    ns: &str,
    repo_name: &str,
    rev_name: &str,
    sub_path: &str,
    recursive: bool,
    _expand: bool,
) -> Result<Vec<HfTreeEntry>> {
    let full_id = format!("{ns}/{repo_name}");
    let existing = state.db.repos().get_by_ns_name(ns, kind, repo_name).await?;

    if let Some(repo) = &existing {
        if repo.sync_mode == SyncMode::Hosted {
            let rv = state
                .db
                .repos()
                .get_revision(repo.id, rev_name)
                .await?
                .ok_or_else(|| NeoHubError::NotFound(format!("revision {rev_name} not found")))?;
            let entries = state.db.repos().list_tree_entries(rv.id).await?;
            return Ok(filter_tree_entries(entries, sub_path, recursive));
        }
    }

    // Try upstream tree if proxy cache
    let upstreams = state.db.upstreams().list_enabled().await?;
    for up in &upstreams {
        if let Ok(Value::Array(items)) = state
            .upstream
            .fetch_tree(up, kind, &full_id, rev_name, recursive)
            .await
        {
            // Persist if recursive or snapshot missing
            if let Ok(project) = state.db.projects().ensure_proxy_project(ns).await {
                if let Ok(repo) = state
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
                    .await
                {
                    let oid =
                        normalize_commit_oid(Some(rev_name), &format!("{full_id}:{rev_name}"));
                    let existing_oid = state
                        .db
                        .repos()
                        .get_revision(repo.id, rev_name)
                        .await
                        .ok()
                        .flatten()
                        .map(|r| r.commit_oid)
                        .unwrap_or(oid);
                    if let Ok(rv) = state
                        .db
                        .repos()
                        .upsert_revision(
                            repo.id,
                            rev_name,
                            &existing_oid,
                            None,
                            Some("Upstream tree"),
                            Some(&up.name),
                            false,
                        )
                        .await
                    {
                        if sub_path.is_empty() && recursive {
                            let parsed = parse_upstream_tree(&items);
                            if !parsed.is_empty() {
                                let _ = state
                                    .db
                                    .repos()
                                    .replace_tree_entries(rv.id, repo.id, &parsed, repo.is_pinned)
                                    .await;
                            }
                        }
                    }
                }
            }
            let out: Vec<HfTreeEntry> = items
                .into_iter()
                .filter_map(|v| serde_json::from_value(v).ok())
                .collect();
            return Ok(out);
        }
    }

    // Stale-if-Error fallback from local DB
    if let Some(repo) = existing {
        if let Some(rv) = state.db.repos().get_revision(repo.id, rev_name).await? {
            let entries = state.db.repos().list_tree_entries(rv.id).await?;
            return Ok(filter_tree_entries(entries, sub_path, recursive));
        }
    }

    Err(NeoHubError::NotFound(format!(
        "tree for '{full_id}' at '{rev_name}' not found"
    )))
}

fn filter_tree_entries(
    entries: Vec<neohub_types::TreeEntry>,
    sub_path: &str,
    recursive: bool,
) -> Vec<HfTreeEntry> {
    let prefix = if sub_path.is_empty() {
        String::new()
    } else {
        format!("{sub_path}/")
    };
    let mut dirs_seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for e in entries {
        if !prefix.is_empty() && !e.file_path.starts_with(&prefix) {
            continue;
        }
        let rel = if prefix.is_empty() {
            e.file_path.as_str()
        } else {
            &e.file_path[prefix.len()..]
        };
        if !recursive {
            if let Some((dir, _)) = rel.split_once('/') {
                let dir_path = format!("{prefix}{dir}");
                if dirs_seen.insert(dir_path.clone()) {
                    out.push(HfTreeEntry {
                        oid: normalize_commit_oid(None, &dir_path),
                        path: dir_path,
                        entry_type: "directory".into(),
                        size: 0,
                        lfs: None,
                        last_commit: None,
                    });
                }
                continue;
            }
        }
        out.push(HfTreeEntry {
            oid: e.blob_sha256.clone(),
            path: e.file_path,
            entry_type: "file".into(),
            size: e.size_bytes,
            lfs: e.is_lfs.then_some(HfLfsPointer {
                oid: e.blob_sha256,
                size: e.size_bytes,
                pointer_size: 130,
            }),
            last_commit: None,
        });
    }
    out
}

pub fn parse_upstream_tree(items: &[Value]) -> Vec<NewTreeEntry> {
    let mut out = Vec::new();
    for item in items {
        let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("file");
        if item_type != "file" {
            continue;
        }
        let Some(path) = item.get("path").and_then(|v| v.as_str()) else {
            continue;
        };
        let lfs_obj = item.get("lfs");
        let is_lfs = lfs_obj.is_some();
        let size = lfs_obj
            .and_then(|l| l.get("size"))
            .and_then(|v| v.as_i64())
            .or_else(|| item.get("size").and_then(|v| v.as_i64()))
            .unwrap_or(0);
        let raw_oid = lfs_obj
            .and_then(|l| l.get("oid"))
            .and_then(|v| v.as_str())
            .or_else(|| item.get("oid").and_then(|v| v.as_str()));
        let sha256 = match raw_oid {
            Some(o) if o.len() == 64 && o.bytes().all(|b| b.is_ascii_hexdigit()) => {
                o.to_ascii_lowercase()
            }
            Some(o) => {
                // Non-LFS git blob SHA-1: derive deterministic 64-hex placeholder until downloaded
                use sha2::{Digest, Sha256};
                hex::encode(Sha256::digest(format!("git:{o}:{path}").as_bytes()))
            }
            None => {
                use sha2::{Digest, Sha256};
                hex::encode(Sha256::digest(format!("path:{path}").as_bytes()))
            }
        };
        out.push(NewTreeEntry {
            file_path: path.to_string(),
            size_bytes: size,
            blob_sha256: sha256,
            is_lfs,
            upstream_etag: raw_oid.map(|s| s.to_string()),
        });
    }
    out
}

fn build_proxy_info_json(
    repo: &neohub_types::Repository,
    kind: RepoKind,
    commit_oid: &str,
    entries: &[neohub_types::TreeEntry],
    include_blobs: bool,
) -> Value {
    let full_id = format!("{}/{}", repo.project_name, repo.name);
    let info = HfRepoInfo {
        id: full_id.clone(),
        model_id: (kind == RepoKind::Model).then_some(full_id),
        sha: commit_oid.to_string(),
        private: repo.is_private,
        disabled: false,
        gated: false,
        downloads: repo.download_count,
        likes: 0,
        tags: vec![],
        card_data: None,
        siblings: entries
            .iter()
            .map(|e| HfSibling {
                rfilename: e.file_path.clone(),
                size: include_blobs.then_some(e.size_bytes),
                lfs: (include_blobs && e.is_lfs).then_some(HfLfsPointer {
                    oid: e.blob_sha256.clone(),
                    size: e.size_bytes,
                    pointer_size: 130,
                }),
            })
            .collect(),
        safetensors: None,
        created_at: Some(neohub_types::format_ts_utc(repo.created_at)),
        last_modified: Some(neohub_types::format_ts_utc(repo.updated_at)),
        used_storage: repo.total_size_bytes,
    };
    serde_json::to_value(info).unwrap()
}
