use crate::range::ByteRange;
use crate::CasStore;
use bytes::Bytes;
use futures::stream::{self, BoxStream, StreamExt};
use neohub_types::{NeoHubError, Result};
use std::io;
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

pub const STREAM_BUF_SIZE: usize = 256 * 1024; // 256 KiB per read slice

/// Open a zero-copy-style chunked byte stream for an entire blob or RFC 9110 sub-range.
pub async fn open_blob_stream(
    cas: &CasStore,
    sha256: &str,
    range: Option<ByteRange>,
    total_size: u64,
) -> Result<BoxStream<'static, std::result::Result<Bytes, io::Error>>> {
    let (start, end) = match range {
        Some(r) => (r.start, r.end),
        None => {
            if total_size == 0 {
                return Ok(Box::pin(stream::empty()));
            }
            (0, total_size - 1)
        }
    };
    let len = end.saturating_sub(start) + 1;

    // Fast path on local FS backend: direct pread/seek streaming without OpenDAL overhead
    if let Some(path) = cas.local_blob_path(sha256)? {
        return open_file_range_stream(path, start, len).await;
    }

    // S3 / generic OpenDAL path: stream exact range [start..end+1)
    let key = CasStore::blob_key(sha256)?;
    let reader = cas
        .operator()
        .reader_with(&key)
        .chunk(STREAM_BUF_SIZE)
        .await
        .map_err(|e| NeoHubError::Storage(format!("open reader({key}) failed: {e}")))?;
    let s = reader
        .into_bytes_stream(start..(end + 1))
        .await
        .map_err(|e| NeoHubError::Storage(format!("open range stream({key}) failed: {e}")))?
        .map(|res| res.map_err(io::Error::other));
    Ok(Box::pin(s))
}

/// Stream `[start, start + remaining)` directly from a local file using a bounded 256 KiB buffer.
pub async fn open_file_range_stream(
    path: PathBuf,
    start: u64,
    remaining: u64,
) -> Result<BoxStream<'static, std::result::Result<Bytes, io::Error>>> {
    let mut file = tokio::fs::File::open(&path).await.map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            NeoHubError::NotFound(format!("blob file missing: {}", path.display()))
        } else {
            NeoHubError::Storage(format!("open file failed: {e}"))
        }
    })?;
    if start > 0 {
        file.seek(io::SeekFrom::Start(start))
            .await
            .map_err(|e| NeoHubError::Storage(format!("seek file failed: {e}")))?;
    }

    let s = stream::unfold((file, remaining), |(mut f, rem)| async move {
        if rem == 0 {
            return None;
        }
        let to_read = (rem as usize).min(STREAM_BUF_SIZE);
        let mut buf = vec![0u8; to_read];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok(Bytes::from(buf)), (f, rem - n as u64)))
            }
            Err(e) => Some((Err(e), (f, 0))),
        }
    });
    Ok(Box::pin(s))
}

/// Read up to `max_bytes` from a local blob into memory (only for tiny metadata files like config.json/README.md).
pub async fn read_small_blob(cas: &CasStore, sha256: &str, max_bytes: usize) -> Result<Bytes> {
    let key = CasStore::blob_key(sha256)?;
    let size = cas
        .stat_size(sha256)
        .await?
        .ok_or_else(|| NeoHubError::NotFound(format!("blob {sha256} not found")))?;
    if size > max_bytes as u64 {
        return Err(NeoHubError::BadRequest(format!(
            "blob exceeds max small read limit ({size} > {max_bytes})"
        )));
    }
    let buf = cas
        .operator()
        .read(&key)
        .await
        .map_err(|e| NeoHubError::Storage(format!("read({key}) failed: {e}")))?;
    Ok(buf.to_bytes())
}
