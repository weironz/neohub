use chrono::Utc;
use neohub_db::repos::repositories::NewTreeEntry;
use neohub_db::Database;
use neohub_storage::{inspect_and_save_model_meta, open_blob_stream, CasStore};
use neohub_types::{
    BlobState, BundleFileEntry, BundleManifest, NeoHubError, ProjectKind, ProjectVisibility,
    RepoKind, Result, SyncMode,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use tracing::info;

/// Export a repository revision and all of its ready CAS blobs into a compressed `.tar.zst` bundle.
/// Streams blobs without loading full weights into memory.
pub async fn export_bundle(
    db: &Database,
    cas: &CasStore,
    kind: RepoKind,
    ns: &str,
    repo_name: &str,
    rev_name: &str,
    output_path: &Path,
) -> Result<BundleManifest> {
    let repo = db
        .repos()
        .get_by_ns_name(ns, kind, repo_name)
        .await?
        .ok_or_else(|| NeoHubError::NotFound(format!("repo '{ns}/{repo_name}' not found")))?;
    let rev = db
        .repos()
        .get_revision(repo.id, rev_name)
        .await?
        .ok_or_else(|| {
            NeoHubError::NotFound(format!(
                "revision '{rev_name}' not found in {ns}/{repo_name}"
            ))
        })?;
    let entries = db.repos().list_tree_entries(rev.id).await?;
    if entries.is_empty() {
        return Err(NeoHubError::BadRequest(format!(
            "revision '{rev_name}' in {ns}/{repo_name} has no files"
        )));
    }

    let mut manifest_files = Vec::with_capacity(entries.len());
    let mut unique_blobs: BTreeSet<(String, u64)> = BTreeSet::new();
    for e in &entries {
        if e.storage_state != Some(BlobState::Ready) || !cas.exists(&e.blob_sha256).await? {
            return Err(NeoHubError::BadRequest(format!(
                "file '{}' blob {} is not ready in CAS",
                e.file_path, e.blob_sha256
            )));
        }
        unique_blobs.insert((e.blob_sha256.clone(), e.size_bytes.max(0) as u64));
        manifest_files.push(BundleFileEntry {
            file_path: e.file_path.clone(),
            sha256: e.blob_sha256.clone(),
            size_bytes: e.size_bytes,
            is_lfs: e.is_lfs,
        });
    }

    let manifest = BundleManifest {
        version: 1,
        exported_at: Utc::now(),
        repo_type: kind,
        namespace: ns.to_string(),
        repo: repo_name.to_string(),
        revision: rev.ref_name.clone(),
        commit_oid: rev.commit_oid.clone(),
        model_meta: repo.model_meta.clone(),
        files: manifest_files,
    };

    // Materialize any non-fs (S3) blobs to temp files before blocking tar+zstd pack.
    let mut temp_files = Vec::new();
    let mut blob_sources: Vec<(String, PathBuf)> = Vec::with_capacity(unique_blobs.len());
    for (sha, sz) in unique_blobs {
        if let Some(local_path) = cas.local_blob_path(&sha)? {
            blob_sources.push((sha, local_path));
        } else {
            use futures::StreamExt;
            use tokio::io::AsyncWriteExt;
            let tf = tempfile::NamedTempFile::new()
                .map_err(|e| NeoHubError::Storage(format!("bundle temp file failed: {e}")))?;
            let path = tf.path().to_path_buf();
            let mut f = tokio::fs::File::create(&path)
                .await
                .map_err(|e| NeoHubError::Storage(e.to_string()))?;
            let mut s = open_blob_stream(cas, &sha, None, sz).await?;
            while let Some(chunk) = s.next().await {
                let b = chunk.map_err(|e| NeoHubError::Storage(e.to_string()))?;
                f.write_all(&b)
                    .await
                    .map_err(|e| NeoHubError::Storage(e.to_string()))?;
            }
            f.flush()
                .await
                .map_err(|e| NeoHubError::Storage(e.to_string()))?;
            temp_files.push(tf);
            blob_sources.push((sha, path));
        }
    }

    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| NeoHubError::Internal(format!("serialize manifest failed: {e}")))?;
    let out_path = output_path.to_path_buf();
    let pack_res = tokio::task::spawn_blocking(move || -> Result<()> {
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| NeoHubError::Storage(e.to_string()))?;
            }
        }
        let file = std::fs::File::create(&out_path)
            .map_err(|e| NeoHubError::Storage(format!("create bundle file failed: {e}")))?;
        let encoder = zstd::Encoder::new(BufWriter::new(file), 3)
            .map_err(|e| NeoHubError::Storage(format!("init zstd encoder failed: {e}")))?;
        let mut tar = tar::Builder::new(encoder);

        // Write manifest.json first
        let mut hdr = tar::Header::new_gnu();
        hdr.set_size(manifest_bytes.len() as u64);
        hdr.set_mode(0o644);
        hdr.set_cksum();
        tar.append_data(&mut hdr, "manifest.json", manifest_bytes.as_slice())
            .map_err(|e| NeoHubError::Storage(format!("append manifest failed: {e}")))?;

        // Stream each unique CAS blob
        for (sha, src_path) in blob_sources {
            let key = CasStore::blob_key(&sha)?;
            let mut src = std::fs::File::open(&src_path)
                .map_err(|e| NeoHubError::Storage(format!("open blob {sha} failed: {e}")))?;
            tar.append_file(&key, &mut src)
                .map_err(|e| NeoHubError::Storage(format!("append blob {sha} failed: {e}")))?;
        }

        let encoder = tar
            .into_inner()
            .map_err(|e| NeoHubError::Storage(format!("finish tar failed: {e}")))?;
        let mut writer = encoder
            .finish()
            .map_err(|e| NeoHubError::Storage(format!("finish zstd failed: {e}")))?;
        writer
            .flush()
            .map_err(|e| NeoHubError::Storage(format!("flush bundle failed: {e}")))?;
        Ok(())
    })
    .await
    .map_err(|e| NeoHubError::Internal(format!("bundle export join error: {e}")))?;
    drop(temp_files);
    pack_res?;

    info!(
        repo = %format!("{ns}/{repo_name}"),
        rev = %rev.ref_name,
        files = manifest.files.len(),
        output = %output_path.display(),
        "offline bundle exported"
    );
    Ok(manifest)
}

/// Import a `.tar.zst` offline model bundle into local CAS with streaming SHA-256 verification.
/// Works 100% offline without any configured upstreams.
pub async fn import_bundle(
    db: &Database,
    cas: &CasStore,
    input_path: &Path,
    pin: bool,
) -> Result<BundleManifest> {
    let in_path = input_path.to_path_buf();
    let staging_dir = cas.staging_dir().join("uploads");
    std::fs::create_dir_all(&staging_dir)
        .map_err(|e| NeoHubError::Storage(format!("create staging dir failed: {e}")))?;

    type ExtractedBlob = (String, PathBuf, u64);
    let (manifest, extracted_blobs) = tokio::task::spawn_blocking(
        move || -> Result<(BundleManifest, Vec<ExtractedBlob>)> {
            let file = std::fs::File::open(&in_path)
                .map_err(|e| NeoHubError::Storage(format!("open bundle failed: {e}")))?;
            let decoder = zstd::Decoder::new(file)
                .map_err(|e| NeoHubError::BadRequest(format!("invalid zstd bundle: {e}")))?;
            let mut archive = tar::Archive::new(decoder);

            let mut manifest: Option<BundleManifest> = None;
            let mut blobs: Vec<ExtractedBlob> = Vec::new();
            let mut buf = vec![0u8; 1024 * 1024];

            let entries = archive
                .entries()
                .map_err(|e| NeoHubError::BadRequest(format!("invalid tar entries: {e}")))?;
            for entry_res in entries {
                let mut entry = entry_res
                    .map_err(|e| NeoHubError::BadRequest(format!("corrupt tar entry: {e}")))?;
                let path_str = entry
                    .path()
                    .map_err(|e| NeoHubError::BadRequest(format!("invalid tar path: {e}")))?
                    .to_string_lossy()
                    .replace('\\', "/");

                if path_str == "manifest.json" {
                    let mut raw = Vec::new();
                    entry
                        .read_to_end(&mut raw)
                        .map_err(|e| NeoHubError::BadRequest(format!("read manifest failed: {e}")))?;
                    let m: BundleManifest = serde_json::from_slice(&raw).map_err(|e| {
                        NeoHubError::BadRequest(format!("parse manifest.json failed: {e}"))
                    })?;
                    manifest = Some(m);
                } else if path_str.starts_with("blobs/sha256/") {
                    let expected_sha = path_str
                        .rsplit('/')
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if expected_sha.len() != 64
                        || !expected_sha.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        return Err(NeoHubError::BadRequest(format!(
                            "invalid blob path in bundle: '{path_str}'"
                        )));
                    }
                    let tmp_path = staging_dir
                        .join(format!("bundle-{}.part", uuid::Uuid::now_v7().simple()));
                    let mut out = std::fs::File::create(&tmp_path)
                        .map_err(|e| NeoHubError::Storage(e.to_string()))?;
                    let mut hasher = Sha256::new();
                    let mut total = 0u64;
                    loop {
                        let n = entry.read(&mut buf).map_err(|e| {
                            let _ = std::fs::remove_file(&tmp_path);
                            NeoHubError::BadRequest(format!("read bundle blob failed: {e}"))
                        })?;
                        if n == 0 {
                            break;
                        }
                        hasher.update(&buf[..n]);
                        out.write_all(&buf[..n]).map_err(|e| {
                            let _ = std::fs::remove_file(&tmp_path);
                            NeoHubError::Storage(e.to_string())
                        })?;
                        total += n as u64;
                    }
                    out.flush().map_err(|e| {
                        let _ = std::fs::remove_file(&tmp_path);
                        NeoHubError::Storage(e.to_string())
                    })?;
                    drop(out);

                    let computed = hex::encode(hasher.finalize());
                    if computed != expected_sha {
                        let _ = std::fs::remove_file(&tmp_path);
                        return Err(NeoHubError::Integrity(format!(
                            "bundle blob integrity mismatch: expected {expected_sha}, got {computed}"
                        )));
                    }
                    blobs.push((computed, tmp_path, total));
                }
            }

            let manifest = manifest.ok_or_else(|| {
                NeoHubError::BadRequest("bundle missing manifest.json".into())
            })?;
            Ok((manifest, blobs))
        })
        .await
        .map_err(|e| NeoHubError::Internal(format!("bundle import join error: {e}")))??;

    // Promote verified blobs into CAS (skipping already-ready blobs cleanly).
    for (sha, tmp_path, sz) in extracted_blobs {
        if cas.exists(&sha).await.unwrap_or(false) {
            let _ = tokio::fs::remove_file(&tmp_path).await;
        } else {
            cas.promote_file(&sha, &tmp_path).await?;
        }
        db.blobs().mark_ready(&sha, sz as i64, None).await?;
    }

    // Validate all manifest files are present & ready in CAS.
    let mut tree_entries = Vec::with_capacity(manifest.files.len());
    for f in &manifest.files {
        let sha = f.sha256.to_ascii_lowercase();
        let ready = db
            .blobs()
            .get(&sha)
            .await?
            .is_some_and(|b| b.storage_state == BlobState::Ready)
            && cas.exists(&sha).await.unwrap_or(false);
        if !ready {
            return Err(NeoHubError::Integrity(format!(
                "manifest file '{}' references missing blob {sha}",
                f.file_path
            )));
        }
        tree_entries.push(NewTreeEntry {
            file_path: f.file_path.clone(),
            size_bytes: f.size_bytes,
            blob_sha256: sha.clone(),
            is_lfs: f.is_lfs,
            upstream_etag: Some(sha),
        });
    }

    let project = db
        .projects()
        .create_or_get(
            &manifest.namespace,
            &manifest.namespace,
            ProjectVisibility::Public,
            ProjectKind::Hosted,
            None,
        )
        .await?;
    let repo = db
        .repos()
        .create_or_get(
            project.id,
            &manifest.repo,
            manifest.repo_type,
            SyncMode::Hosted,
            None,
            None,
            false,
        )
        .await?;
    let rev = db
        .repos()
        .upsert_revision(
            repo.id,
            &manifest.revision,
            &manifest.commit_oid,
            None,
            Some("Imported from offline bundle"),
            Some("bundle-import"),
            true,
        )
        .await?;
    db.repos()
        .replace_tree_entries(rev.id, repo.id, &tree_entries, repo.is_pinned)
        .await?;

    if manifest.model_meta.format.is_some() {
        db.repos()
            .update_model_meta(repo.id, &manifest.model_meta)
            .await?;
    } else {
        let _ = inspect_and_save_model_meta(db, cas, repo.id, rev.id).await;
    }

    if pin {
        db.repos().set_pinned(repo.id, true).await?;
    }

    info!(
        repo = %format!("{}/{}", manifest.namespace, manifest.repo),
        rev = %manifest.revision,
        files = manifest.files.len(),
        "offline bundle imported"
    );
    Ok(manifest)
}
