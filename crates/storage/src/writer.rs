use crate::CasStore;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use neohub_types::{NeoHubError, Result};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

/// Write raw bytes directly into CAS, returning `(sha256_hex, size_bytes)`.
pub async fn write_bytes(cas: &CasStore, data: &[u8]) -> Result<(String, u64)> {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let sha256 = hex::encode(hasher.finalize());
    if cas.exists(&sha256).await? {
        return Ok((sha256, data.len() as u64));
    }
    let upload_id = Uuid::now_v7().simple().to_string();
    let staging = cas.upload_staging_path(&upload_id);
    if let Some(parent) = staging.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| NeoHubError::Storage(e.to_string()))?;
    }
    let mut file = tokio::fs::File::create(&staging)
        .await
        .map_err(|e| NeoHubError::Storage(e.to_string()))?;
    file.write_all(data)
        .await
        .map_err(|e| NeoHubError::Storage(e.to_string()))?;
    file.flush()
        .await
        .map_err(|e| NeoHubError::Storage(e.to_string()))?;
    drop(file);
    let size = cas.promote_file(&sha256, &staging).await?;
    Ok((sha256, size))
}

/// Stream an incoming byte stream into a staging file while incrementally computing SHA-256.
/// If `expected_sha256` or `expected_size` is provided and mismatches, the staging file is deleted
/// and `NeoHubError::Integrity` is returned.
pub async fn write_stream_verified<S, E>(
    cas: &CasStore,
    mut stream: S,
    expected_sha256: Option<&str>,
    expected_size: Option<u64>,
) -> Result<(String, u64)>
where
    S: Stream<Item = std::result::Result<Bytes, E>> + Unpin,
    E: std::fmt::Display,
{
    let upload_id = Uuid::now_v7().simple().to_string();
    let staging = cas.upload_staging_path(&upload_id);
    if let Some(parent) = staging.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| NeoHubError::Storage(e.to_string()))?;
    }
    let mut file = tokio::fs::File::create(&staging)
        .await
        .map_err(|e| NeoHubError::Storage(e.to_string()))?;

    let mut hasher = Sha256::new();
    let mut total: u64 = 0;

    while let Some(item) = stream.next().await {
        let chunk = match item {
            Ok(c) => c,
            Err(e) => {
                let _ = tokio::fs::remove_file(&staging).await;
                return Err(NeoHubError::Upstream(format!("stream read error: {e}")));
            }
        };
        hasher.update(&chunk);
        total += chunk.len() as u64;
        if let Some(exp) = expected_size {
            if total > exp {
                let _ = tokio::fs::remove_file(&staging).await;
                return Err(NeoHubError::Integrity(format!(
                    "stream exceeded expected size {exp}"
                )));
            }
        }
        if let Err(e) = file.write_all(&chunk).await {
            let _ = tokio::fs::remove_file(&staging).await;
            return Err(NeoHubError::Storage(format!("staging write error: {e}")));
        }
    }

    if let Err(e) = file.flush().await {
        let _ = tokio::fs::remove_file(&staging).await;
        return Err(NeoHubError::Storage(format!("staging flush error: {e}")));
    }
    drop(file);

    let computed = hex::encode(hasher.finalize());
    if let Some(exp_size) = expected_size {
        if total != exp_size {
            let _ = tokio::fs::remove_file(&staging).await;
            return Err(NeoHubError::Integrity(format!(
                "size mismatch: expected {exp_size}, got {total}"
            )));
        }
    }
    if let Some(exp_sha) = expected_sha256 {
        if !computed.eq_ignore_ascii_case(exp_sha) {
            let _ = tokio::fs::remove_file(&staging).await;
            return Err(NeoHubError::Integrity(format!(
                "sha256 mismatch: expected {exp_sha}, got {computed}"
            )));
        }
    }

    let size = cas.promote_file(&computed, &staging).await?;
    Ok((computed, size))
}

/// Compute SHA-256 of an existing local file in bounded chunks (1 MiB buffer).
pub async fn hash_file_sha256(path: &PathBuf) -> Result<(String, u64)> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|e| NeoHubError::Storage(format!("open file for sha256 failed: {e}")))?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .await
            .map_err(|e| NeoHubError::Storage(format!("read file for sha256 failed: {e}")))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex::encode(hasher.finalize()), total))
}
