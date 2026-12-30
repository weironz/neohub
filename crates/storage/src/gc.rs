use crate::singleflight::InflightRegistry;
use crate::CasStore;
use neohub_db::Database;
use neohub_types::{BlobState, GcReport, Result};
use std::time::{Duration, SystemTime};
use tracing::{info, warn};

/// Run a single hysteresis high/low watermark LRU garbage collection cycle.
/// Strictly skips pinned blobs (`pin_count > 0`), blobs with active readers, and `hosted`-only blobs.
pub async fn run_gc_cycle(
    db: &Database,
    cas: &CasStore,
    inflight: &InflightRegistry,
    high_watermark_pct: u8,
    low_watermark_pct: u8,
    orphan_staging_ttl: Duration,
) -> Result<GcReport> {
    let removed_staging_files = clean_orphan_staging(cas, orphan_staging_ttl).await;

    let capacity = cas.capacity_bytes().max(1);
    let (_cnt, used_before, _staging, _pinned) = db.blobs().storage_totals().await?;
    let mut used = used_before;
    let high_bytes = (capacity as u128 * high_watermark_pct as u128 / 100) as u64;
    let low_bytes = (capacity as u128 * low_watermark_pct as u128 / 100) as u64;

    if used < high_bytes {
        return Ok(GcReport {
            evicted_blobs: 0,
            evicted_bytes: 0,
            removed_staging_files,
            used_bytes_before: used_before,
            used_bytes_after: used,
            capacity_bytes: capacity,
        });
    }

    let mut evicted_blobs = 0u64;
    let mut evicted_bytes = 0u64;

    while used > low_bytes {
        let candidates = db.blobs().list_gc_candidates(64).await?;
        if candidates.is_empty() {
            break;
        }
        let mut progressed = false;
        for blob in candidates {
            if used <= low_bytes {
                break;
            }
            if inflight.has_active_readers(&blob.sha256) {
                continue;
            }
            if let Err(e) = cas.delete_blob(&blob.sha256).await {
                warn!(sha = %blob.sha256, error = %e, "gc delete failed");
                continue;
            }
            db.blobs()
                .mark_state(&blob.sha256, BlobState::Evicted)
                .await?;
            let sz = blob.size_bytes.max(0) as u64;
            used = used.saturating_sub(sz);
            evicted_blobs += 1;
            evicted_bytes += sz;
            progressed = true;
        }
        if !progressed {
            break;
        }
    }

    info!(
        evicted_blobs,
        evicted_bytes,
        removed_staging_files,
        used_before,
        used_after = used,
        "GC cycle completed"
    );

    Ok(GcReport {
        evicted_blobs,
        evicted_bytes,
        removed_staging_files,
        used_bytes_before: used_before,
        used_bytes_after: used,
        capacity_bytes: capacity,
    })
}

async fn clean_orphan_staging(cas: &CasStore, ttl: Duration) -> u64 {
    let mut removed = 0u64;
    let now = SystemTime::now();
    for sub in ["uploads", "inflight"] {
        let dir = cas.staging_dir().join(sub);
        let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            let path = entry.path();
            if let Ok(meta) = entry.metadata().await {
                if !meta.is_file() {
                    continue;
                }
                if let Ok(modified) = meta.modified() {
                    if now.duration_since(modified).unwrap_or_default() > ttl
                        && tokio::fs::remove_file(&path).await.is_ok()
                    {
                        removed += 1;
                    }
                }
            }
        }
    }
    removed
}
