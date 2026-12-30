use crate::Database;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc;
use tracing::warn;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub enum AccessEvent {
    BlobHit { sha256: String },
    RepoDownload { repo_id: Uuid },
}

/// Non-blocking micro-batched access tracker that keeps hot-path downloads free of DB writes.
#[derive(Clone, Debug)]
pub struct AccessTracker {
    tx: mpsc::Sender<AccessEvent>,
}

impl AccessTracker {
    pub fn spawn(db: Database, flush_interval: Duration) -> Self {
        let (tx, mut rx) = mpsc::channel::<AccessEvent>(8192);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(flush_interval);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut blob_hits: HashMap<String, ()> = HashMap::new();
            let mut repo_downloads: HashMap<Uuid, i64> = HashMap::new();

            loop {
                tokio::select! {
                    maybe_evt = rx.recv() => {
                        match maybe_evt {
                            Some(AccessEvent::BlobHit { sha256 }) => {
                                blob_hits.insert(sha256, ());
                            }
                            Some(AccessEvent::RepoDownload { repo_id }) => {
                                *repo_downloads.entry(repo_id).or_insert(0) += 1;
                            }
                            None => {
                                flush(&db, &mut blob_hits, &mut repo_downloads).await;
                                break;
                            }
                        }
                    }
                    _ = interval.tick() => {
                        if !blob_hits.is_empty() || !repo_downloads.is_empty() {
                            flush(&db, &mut blob_hits, &mut repo_downloads).await;
                        }
                    }
                }
            }
        });
        Self { tx }
    }

    pub fn record_blob_hit(&self, sha256: String) {
        let _ = self.tx.try_send(AccessEvent::BlobHit { sha256 });
    }

    pub fn record_repo_download(&self, repo_id: Uuid) {
        let _ = self.tx.try_send(AccessEvent::RepoDownload { repo_id });
    }
}

async fn flush(
    db: &Database,
    blob_hits: &mut HashMap<String, ()>,
    repo_downloads: &mut HashMap<Uuid, i64>,
) {
    if !blob_hits.is_empty() {
        let shas: Vec<String> = blob_hits.drain().map(|(k, _)| k).collect();
        if let Err(e) = db.blobs().batch_touch_access(&shas).await {
            warn!(error = %e, count = shas.len(), "failed to flush blob access timestamps");
        }
    }
    if !repo_downloads.is_empty() {
        let deltas: Vec<(Uuid, i64)> = repo_downloads.drain().collect();
        for (repo_id, delta) in deltas {
            if let Err(e) = db.repos().inc_download_count(repo_id, delta).await {
                warn!(error = %e, %repo_id, "failed to flush repo download count");
            }
        }
    }
}
