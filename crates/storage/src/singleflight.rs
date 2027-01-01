use crate::range::ByteRange;
use crate::writer::hash_file_sha256;
use crate::CasStore;
use bytes::Bytes;
use dashmap::DashMap;
use futures::stream::{self, BoxStream};
use neohub_db::Database;
use neohub_types::{BlobState, NeoHubError, Result};
use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::{watch, Mutex, Notify, RwLock};
use tracing::{debug, info, warn};

pub const DEFAULT_CHUNK_SIZE: u64 = 16 * 1024 * 1024; // 16 MiB
const FOLLOWER_SLICE_SIZE: usize = 256 * 1024;

pub type BoxChunkFuture = Pin<Box<dyn Future<Output = Result<Bytes>> + Send + 'static>>;

/// Pluggable range-chunk fetcher so M1/M2 upstream clients and M4 multi-upstream failover
/// share the exact same Singleflight + Chunk Bitmap stream-through engine.
pub trait ChunkFetcher: Send + Sync + 'static {
    fn fetch_chunk(&self, start: u64, end_inclusive: u64) -> BoxChunkFuture;
}

impl<F> ChunkFetcher for F
where
    F: Fn(u64, u64) -> BoxChunkFuture + Send + Sync + 'static,
{
    fn fetch_chunk(&self, start: u64, end_inclusive: u64) -> BoxChunkFuture {
        (self)(start, end_inclusive)
    }
}

pub struct ReaderGuard {
    counter: Arc<AtomicUsize>,
}

impl Drop for ReaderGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct InflightTransfer {
    pub key: String,
    pub total_size: u64,
    pub chunk_size: u64,
    pub total_chunks: usize,
    pub chunk_concurrency: usize,
    pub staging_path: PathBuf,
    bitmap_tx: watch::Sender<Arc<Vec<bool>>>,
    bitmap_rx: watch::Receiver<Arc<Vec<bool>>>,
    pub active_readers: Arc<AtomicUsize>,
    priority_queue: Arc<Mutex<VecDeque<usize>>>,
    priority_notify: Arc<Notify>,
    terminal_state: RwLock<Option<std::result::Result<String, String>>>,
    /// Optional expected SHA-256 hex digest for end-to-end verification before promotion.
    pub expected_sha256: Option<String>,
}

impl InflightTransfer {
    pub fn reader_guard(&self) -> ReaderGuard {
        self.active_readers.fetch_add(1, Ordering::SeqCst);
        ReaderGuard {
            counter: self.active_readers.clone(),
        }
    }

    pub fn current_bitmap(&self) -> Arc<Vec<bool>> {
        self.bitmap_rx.borrow().clone()
    }

    pub fn request_priority_chunk(&self, chunk_idx: usize) {
        if let Ok(mut q) = self.priority_queue.try_lock() {
            if !q.contains(&chunk_idx) {
                q.push_front(chunk_idx);
                self.priority_notify.notify_waiters();
            }
        }
    }

    /// Stream `[range.start..=range.end]` from the staging file as chunks become ready,
    /// seamlessly switching to the promoted final CAS file if promotion finishes mid-stream.
    pub fn subscribe_range_stream(
        self: &Arc<Self>,
        cas: CasStore,
        range: Option<ByteRange>,
    ) -> BoxStream<'static, std::result::Result<Bytes, io::Error>> {
        let (start, end) = match range {
            Some(r) => (r.start, r.end),
            None => {
                if self.total_size == 0 {
                    return Box::pin(stream::empty());
                }
                (0, self.total_size - 1)
            }
        };

        let transfer = self.clone();
        let rx = self.bitmap_rx.clone();
        let guard = self.reader_guard();
        let chunk_size = self.chunk_size;

        let s = stream::unfold(
            (transfer, cas, rx, guard, start, end),
            move |(tx, cas, mut rx, guard, cursor, end)| async move {
                if cursor > end {
                    return None;
                }
                let chunk_idx = (cursor / chunk_size) as usize;
                let chunk_end = (((chunk_idx as u64) + 1) * chunk_size - 1).min(end);

                // Wait until chunk_idx is ready or transfer reaches a terminal state.
                let mut resolved_sha: Option<String> = None;
                loop {
                    let term_res = {
                        let term = tx.terminal_state.read().await;
                        term.clone()
                    };
                    if let Some(res) = term_res {
                        match res {
                            Ok(final_sha) => {
                                resolved_sha = Some(final_sha);
                                break;
                            }
                            Err(msg) => {
                                return Some((
                                    Err(io::Error::other(msg)),
                                    (tx, cas, rx, guard, end + 1, end),
                                ));
                            }
                        }
                    }
                    let ready = {
                        let bm = rx.borrow();
                        bm.get(chunk_idx).copied().unwrap_or(false)
                    };
                    if ready {
                        break;
                    }
                    // Ask leader to prioritize this chunk for out-of-order range followers
                    tx.request_priority_chunk(chunk_idx);
                    if rx.changed().await.is_err() {
                        let term_res = {
                            let term = tx.terminal_state.read().await;
                            term.clone()
                        };
                        if let Some(Ok(final_sha)) = term_res {
                            resolved_sha = Some(final_sha);
                            break;
                        }
                        let msg = term_res
                            .and_then(|r| r.err())
                            .unwrap_or_else(|| "inflight transfer cancelled".into());
                        return Some((
                            Err(io::Error::other(msg)),
                            (tx, cas, rx, guard, end + 1, end),
                        ));
                    }
                }

                // Read up to FOLLOWER_SLICE_SIZE within the current ready chunk
                let to_read = (chunk_end - cursor + 1).min(FOLLOWER_SLICE_SIZE as u64) as usize;
                let read_res = if let Some(sha) = &resolved_sha {
                    read_from_final_cas(&cas, sha, cursor, to_read).await
                } else {
                    match read_slice(&tx.staging_path, cursor, to_read).await {
                        Ok(b) => Ok(b),
                        // Leader may have promoted & removed staging_path before setting terminal_state.
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {
                            match tx.wait_terminal().await {
                                Ok(sha) => read_from_final_cas(&cas, &sha, cursor, to_read).await,
                                Err(err) => Err(io::Error::other(err.to_string())),
                            }
                        }
                        Err(e) => Err(e),
                    }
                };
                let bytes = match read_res {
                    Ok(b) => b,
                    Err(e) => {
                        return Some((Err(e), (tx, cas, rx, guard, end + 1, end)));
                    }
                };

                let next_cursor = cursor + bytes.len() as u64;
                if bytes.is_empty() {
                    return None;
                }
                Some((Ok(bytes), (tx, cas, rx, guard, next_cursor, end)))
            },
        );
        Box::pin(s)
    }

    pub async fn wait_terminal(&self) -> Result<String> {
        let mut rx = self.bitmap_rx.clone();
        loop {
            {
                let term = self.terminal_state.read().await;
                if let Some(res) = term.as_ref() {
                    return res.clone().map_err(NeoHubError::Upstream);
                }
            }
            if rx.changed().await.is_err() {
                let term = self.terminal_state.read().await;
                if let Some(res) = term.as_ref() {
                    return res.clone().map_err(NeoHubError::Upstream);
                }
                return Err(NeoHubError::Upstream("inflight channel closed".into()));
            }
        }
    }
}

async fn read_from_final_cas(
    cas: &CasStore,
    sha: &str,
    offset: u64,
    len: usize,
) -> io::Result<Bytes> {
    match cas.local_blob_path(sha) {
        Ok(Some(fp)) => read_slice(&fp, offset, len).await,
        _ => {
            let key = CasStore::blob_key(sha).map_err(|e| io::Error::other(e.to_string()))?;
            cas.operator()
                .read_with(&key)
                .range(offset..(offset + len as u64))
                .await
                .map(|buf| buf.to_bytes())
                .map_err(io::Error::other)
        }
    }
}

async fn read_slice(path: &PathBuf, offset: u64, len: usize) -> io::Result<Bytes> {
    let mut file = tokio::fs::File::open(path).await?;
    file.seek(io::SeekFrom::Start(offset)).await?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf).await?;
    Ok(Bytes::from(buf))
}

#[derive(Clone)]
pub struct InflightRegistry {
    transfers: Arc<DashMap<String, Arc<InflightTransfer>>>,
    chunk_size: u64,
    instance_id: String,
    chunk_concurrency: usize,
}

impl InflightRegistry {
    pub fn new(chunk_size: u64, instance_id: String) -> Self {
        Self {
            transfers: Arc::new(DashMap::new()),
            chunk_size: chunk_size.max(1024),
            instance_id,
            chunk_concurrency: 1,
        }
    }

    /// Configure how many chunks a single transfer leader may download in parallel.
    /// A value below 1 is clamped to 1 (sequential, the historical behaviour).
    pub fn with_chunk_concurrency(mut self, concurrency: usize) -> Self {
        self.chunk_concurrency = concurrency.max(1);
        self
    }

    pub fn chunk_size(&self) -> u64 {
        self.chunk_size
    }

    pub fn active_count(&self) -> usize {
        self.transfers.len()
    }

    pub fn has_active_readers(&self, sha256: &str) -> bool {
        self.transfers
            .get(sha256)
            .is_some_and(|t| t.active_readers.load(Ordering::SeqCst) > 0)
    }

    /// Look up an existing inflight transfer or spawn a new leader task for `key`.
    /// Returns `(transfer, coalesced)` where `coalesced == true` means this caller joined an existing leader!
    #[allow(clippy::too_many_arguments)]
    pub async fn get_or_spawn<F>(
        &self,
        key: String,
        expected_sha256: Option<String>,
        total_size: u64,
        content_type: Option<String>,
        cas: CasStore,
        db: Database,
        fetcher: Arc<F>,
    ) -> Result<(Arc<InflightTransfer>, bool)>
    where
        F: ChunkFetcher,
    {
        if let Some(existing) = self.transfers.get(&key) {
            debug!(%key, "Singleflight coalesced follower onto active transfer");
            return Ok((existing.value().clone(), true));
        }

        let chunk_size = self.chunk_size;
        let total_chunks = if total_size == 0 {
            1
        } else {
            total_size.div_ceil(chunk_size) as usize
        };

        let staging_path = cas.inflight_staging_path(&key);
        if let Some(parent) = staging_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| NeoHubError::Storage(format!("create inflight dir failed: {e}")))?;
        }

        // Crash-resume: inspect persisted chunk rows in DB if key is a 64-char sha256
        let mut initial_bitmap = vec![false; total_chunks];
        let is_valid_sha = key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit());
        if is_valid_sha && tokio::fs::try_exists(&staging_path).await.unwrap_or(false) {
            if let Ok(rows) = db.blobs().list_chunks(&key).await {
                for r in rows {
                    let idx = r.chunk_index as usize;
                    if idx < total_chunks {
                        // Verify chunk on disk via BLAKE3 before trusting resume state
                        if verify_chunk_blake3(
                            &staging_path,
                            r.offset_bytes as u64,
                            r.length_bytes as usize,
                            r.blake3_hex.as_deref(),
                        )
                        .await
                        {
                            initial_bitmap[idx] = true;
                        }
                    }
                }
            }
        }

        let (bitmap_tx, bitmap_rx) = watch::channel(Arc::new(initial_bitmap.clone()));
        let transfer = Arc::new(InflightTransfer {
            key: key.clone(),
            total_size,
            chunk_size,
            total_chunks,
            chunk_concurrency: self.chunk_concurrency,
            staging_path: staging_path.clone(),
            bitmap_tx,
            bitmap_rx,
            active_readers: Arc::new(AtomicUsize::new(0)),
            priority_queue: Arc::new(Mutex::new(VecDeque::new())),
            priority_notify: Arc::new(Notify::new()),
            terminal_state: RwLock::new(None),
            expected_sha256: expected_sha256.clone(),
        });

        // Atomic insert to prevent racing two leaders for the same key
        use dashmap::mapref::entry::Entry;
        match self.transfers.entry(key.clone()) {
            Entry::Occupied(occ) => {
                return Ok((occ.get().clone(), true));
            }
            Entry::Vacant(vac) => {
                vac.insert(transfer.clone());
            }
        }

        // Persist downloading row for real SHA-256 keys
        if is_valid_sha {
            let _ = db
                .blobs()
                .upsert_downloading(
                    &key,
                    total_size as i64,
                    chunk_size as i32,
                    total_chunks as i32,
                    Some(&self.instance_id),
                )
                .await;
        }

        let transfers_map = self.transfers.clone();
        let tx_clone = transfer.clone();
        let key_clone = key.clone();

        tokio::spawn(async move {
            let result = run_leader(
                &tx_clone,
                &cas,
                &db,
                fetcher.as_ref(),
                initial_bitmap,
                is_valid_sha,
                content_type.as_deref(),
            )
            .await;

            match result {
                Ok(final_sha) => {
                    *tx_clone.terminal_state.write().await = Some(Ok(final_sha));
                }
                Err(e) => {
                    let msg = e.to_string();
                    warn!(key = %key_clone, error = %msg, "singleflight leader failed");
                    if is_valid_sha {
                        let _ = db.blobs().mark_state(&key_clone, BlobState::Failed).await;
                    }
                    *tx_clone.terminal_state.write().await = Some(Err(msg));
                }
            }
            // Notify all waiting followers
            let latest = tx_clone.bitmap_rx.borrow().clone();
            let _ = tx_clone.bitmap_tx.send(latest);
            transfers_map.remove(&key_clone);
        });

        Ok((transfer, false))
    }
}

struct ChunkQueueState {
    bitmap: Vec<bool>,
    remaining: VecDeque<usize>,
    in_flight: HashSet<usize>,
}

/// Worker loop that claims chunk indices from the shared queue and downloads + persists them.
/// Multiple workers may run concurrently (bounded by `InflightTransfer::chunk_concurrency`),
/// each writing to a distinct offset of the staging file and recording its chunk row.
async fn fetch_chunk_worker<F: ChunkFetcher>(
    tx: &InflightTransfer,
    db: &Database,
    fetcher: &F,
    queue: &Mutex<ChunkQueueState>,
    is_valid_sha: bool,
) -> Result<()> {
    loop {
        let next_idx = {
            let mut st = queue.lock().await;
            let mut chosen: Option<usize> = None;
            {
                let mut pq = tx.priority_queue.lock().await;
                while let Some(prio) = pq.pop_front() {
                    if prio < tx.total_chunks && !st.bitmap[prio] && !st.in_flight.contains(&prio) {
                        chosen = Some(prio);
                        break;
                    }
                }
            }
            let idx = match chosen {
                Some(c) => {
                    st.remaining.retain(|&x| x != c);
                    Some(c)
                }
                None => {
                    let mut found = None;
                    while let Some(c) = st.remaining.pop_front() {
                        if !st.bitmap[c] && !st.in_flight.contains(&c) {
                            found = Some(c);
                            break;
                        }
                    }
                    found
                }
            };
            if let Some(c) = idx {
                st.in_flight.insert(c);
            }
            idx
        };
        let Some(next_idx) = next_idx else {
            return Ok(());
        };

        let start = next_idx as u64 * tx.chunk_size;
        let end = (start + tx.chunk_size - 1).min(tx.total_size - 1);
        let expected_len = (end - start + 1) as usize;

        let data = fetcher.fetch_chunk(start, end).await?;
        if data.len() != expected_len {
            return Err(NeoHubError::Upstream(format!(
                "chunk {next_idx} length mismatch: expected {expected_len}, got {}",
                data.len()
            )));
        }
        debug!(key = %tx.key, chunk = next_idx, bytes = expected_len, "worker fetched chunk");

        // Positional write (pwrite equivalent via seek on dedicated handle)
        let b3 = blake3::hash(&data).to_hex().to_string();
        let path_for_write = tx.staging_path.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            use std::io::{Seek, SeekFrom, Write};
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .open(&path_for_write)
                .map_err(|e| NeoHubError::Storage(format!("open pwrite failed: {e}")))?;
            f.seek(SeekFrom::Start(start))
                .map_err(|e| NeoHubError::Storage(format!("seek pwrite failed: {e}")))?;
            f.write_all(&data)
                .map_err(|e| NeoHubError::Storage(format!("pwrite chunk failed: {e}")))?;
            Ok(())
        })
        .await
        .map_err(|e| NeoHubError::Internal(e.to_string()))??;

        if is_valid_sha {
            match db
                .blobs()
                .upsert_chunk(
                    &tx.key,
                    next_idx as i32,
                    start as i64,
                    expected_len as i32,
                    Some(&b3),
                )
                .await
            {
                Ok(()) => debug!(key = %tx.key, chunk = next_idx, "worker persisted chunk row"),
                Err(e) => {
                    warn!(key = %tx.key, chunk = next_idx, error = %e, "worker failed to persist chunk row")
                }
            }
        }

        {
            let mut st = queue.lock().await;
            st.in_flight.remove(&next_idx);
            st.bitmap[next_idx] = true;
            let _ = tx.bitmap_tx.send(Arc::new(st.bitmap.clone()));
        }
        debug!(key = %tx.key, chunk = next_idx, total = tx.total_chunks, "chunk persisted");
    }
}

async fn run_leader<F: ChunkFetcher>(
    tx: &Arc<InflightTransfer>,
    cas: &CasStore,
    db: &Database,
    fetcher: &F,
    bitmap: Vec<bool>,
    is_valid_sha: bool,
    content_type: Option<&str>,
) -> Result<String> {
    // Open or create staging file and preallocate length without truncating resumed chunks.
    let file = tokio::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&tx.staging_path)
        .await
        .map_err(|e| NeoHubError::Storage(format!("open staging file failed: {e}")))?;
    file.set_len(tx.total_size)
        .await
        .map_err(|e| NeoHubError::Storage(format!("preallocate staging failed: {e}")))?;
    drop(file);

    if tx.total_size > 0 {
        let remaining: VecDeque<usize> = bitmap
            .iter()
            .enumerate()
            .filter_map(|(i, done)| (!done).then_some(i))
            .collect();

        let resumed_count = tx.total_chunks - remaining.len();
        if resumed_count > 0 {
            info!(
                key = %tx.key,
                resumed_chunks = resumed_count,
                total_chunks = tx.total_chunks,
                "resuming partial download from persisted chunk bitmap"
            );
        }

        if !remaining.is_empty() {
            let worker_count = tx.chunk_concurrency.max(1).min(remaining.len());
            let queue = Mutex::new(ChunkQueueState {
                bitmap,
                remaining,
                in_flight: HashSet::new(),
            });
            let workers: Vec<_> = (0..worker_count)
                .map(|_| fetch_chunk_worker(tx, db, fetcher, &queue, is_valid_sha))
                .collect();
            futures::future::try_join_all(workers).await?;
        }
    }

    // Verify full-file SHA-256 and exact size before atomic promotion
    let (computed_sha, computed_size) = hash_file_sha256(&tx.staging_path).await?;
    if computed_size != tx.total_size {
        let _ = tokio::fs::remove_file(&tx.staging_path).await;
        return Err(NeoHubError::Integrity(format!(
            "total size mismatch: expected {}, got {computed_size}",
            tx.total_size
        )));
    }
    if let Some(exp) = &tx.expected_sha256 {
        if !computed_sha.eq_ignore_ascii_case(exp) {
            let _ = tokio::fs::remove_file(&tx.staging_path).await;
            return Err(NeoHubError::Integrity(format!(
                "sha256 mismatch: expected {exp}, got {computed_sha}"
            )));
        }
    }

    cas.promote_file(&computed_sha, &tx.staging_path).await?;
    db.blobs()
        .mark_ready(&computed_sha, computed_size as i64, content_type)
        .await?;
    if is_valid_sha && !tx.key.eq_ignore_ascii_case(&computed_sha) {
        let _ = db.blobs().clear_chunks(&tx.key).await;
    }

    Ok(computed_sha)
}

async fn verify_chunk_blake3(
    path: &PathBuf,
    offset: u64,
    len: usize,
    expected_blake3: Option<&str>,
) -> bool {
    let Ok(bytes) = read_slice(path, offset, len).await else {
        return false;
    };
    if bytes.len() != len {
        return false;
    }
    match expected_blake3 {
        Some(exp) => blake3::hash(&bytes).to_hex().eq_ignore_ascii_case(exp),
        None => true,
    }
}
