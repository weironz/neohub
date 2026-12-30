use crate::prewarm;
use neohub_hf_api::HfAppState;
use neohub_storage::run_gc_cycle;
use neohub_types::{JobType, Result, SyncJob};
use std::time::Duration;
use tokio::sync::watch;
use tracing::{error, info, warn};

/// Spawn `concurrency` durable background worker loops claiming jobs from `sync_jobs`.
pub fn spawn_workers(state: HfAppState, concurrency: usize) -> watch::Sender<bool> {
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    for idx in 0..concurrency.max(1) {
        let st = state.clone();
        let mut rx = shutdown_rx.clone();
        let worker_id = format!("{}-w{idx}", st.config.server.site_id);
        tokio::spawn(async move {
            info!(%worker_id, "sync worker started");
            loop {
                if *rx.borrow() {
                    break;
                }
                match st.db.sync_jobs().claim_next(&worker_id).await {
                    Ok(Some(job)) => {
                        let job_id = job.id;
                        let job_type = job.job_type;
                        let hb_db = st.db.clone();
                        let hb_handle = tokio::spawn(async move {
                            let mut tick = tokio::time::interval(Duration::from_secs(15));
                            loop {
                                tick.tick().await;
                                let _ = hb_db.sync_jobs().touch_heartbeat(job_id).await;
                            }
                        });
                        let res = dispatch_job(&st, &job).await;
                        hb_handle.abort();
                        match res {
                            Ok(total_bytes) => {
                                let _ = st
                                    .db
                                    .sync_jobs()
                                    .mark_succeeded(job_id, total_bytes as i64)
                                    .await;
                                metrics::counter!("neohub_sync_jobs_total", "job_type" => job_type.as_str(), "status" => "succeeded")
                                    .increment(1);
                                info!(%worker_id, %job_id, total_bytes, "sync job succeeded");
                            }
                            Err(e) => {
                                let msg = e.to_string();
                                warn!(%worker_id, %job_id, error = %msg, "sync job failed");
                                let _ = st.db.sync_jobs().mark_failed_or_retry(job_id, &msg).await;
                                metrics::counter!("neohub_sync_jobs_total", "job_type" => job_type.as_str(), "status" => "failed")
                                    .increment(1);
                            }
                        }
                    }
                    Ok(None) => {
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                            _ = rx.changed() => break,
                        }
                    }
                    Err(e) => {
                        error!(%worker_id, error = %e, "claim_next failed");
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                }
            }
            info!(%worker_id, "sync worker stopped");
        });
    }
    shutdown_tx
}

/// Spawn periodic LRU GC background task.
pub fn spawn_gc_loop(state: HfAppState) -> watch::Sender<bool> {
    let (tx, mut rx) = watch::channel(false);
    let interval_secs = state.config.gc.interval_secs.max(10);
    let orphan_ttl = Duration::from_secs(state.config.gc.orphan_staging_ttl_secs);
    let high = state.config.storage.gc_high_watermark_pct;
    let low = state.config.storage.gc_low_watermark_pct;
    let site_id = state.config.server.site_id.clone();

    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
        ticker.tick().await; // skip immediate first tick
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    match run_gc_cycle(&state.db, &state.cas, &state.inflight, high, low, orphan_ttl).await {
                        Ok(report) => {
                            if report.evicted_bytes > 0 {
                                metrics::counter!("neohub_gc_evicted_bytes_total", "site" => site_id.clone())
                                    .increment(report.evicted_bytes);
                            }
                        }
                        Err(e) => warn!(error = %e, "periodic GC cycle failed"),
                    }
                }
                _ = rx.changed() => break,
            }
        }
    });
    tx
}

pub async fn dispatch_job(state: &HfAppState, job: &SyncJob) -> Result<u64> {
    match job.job_type {
        JobType::Prewarm => prewarm::run_prewarm_job(state, job).await,
        JobType::Gc => {
            let report = run_gc_cycle(
                &state.db,
                &state.cas,
                &state.inflight,
                state.config.storage.gc_high_watermark_pct,
                state.config.storage.gc_low_watermark_pct,
                Duration::from_secs(state.config.gc.orphan_staging_ttl_secs),
            )
            .await?;
            Ok(report.evicted_bytes)
        }
        JobType::ReplicatePull => crate::replication::run_replicate_pull(state, job).await,
        JobType::ReplicatePush => crate::replication::run_replicate_push(state, job).await,
        JobType::BundleImport => {
            let bp = job.payload.bundle_path.as_deref().ok_or_else(|| {
                neohub_types::NeoHubError::BadRequest("bundle_import missing bundle_path".into())
            })?;
            let manifest = crate::bundle::import_bundle(
                &state.db,
                &state.cas,
                std::path::Path::new(bp),
                job.payload.pin,
            )
            .await?;
            let total: u64 = manifest
                .files
                .iter()
                .map(|f| f.size_bytes.max(0) as u64)
                .sum();
            Ok(total)
        }
    }
}
