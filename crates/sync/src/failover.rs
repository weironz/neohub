use crate::ratelimit::RateLimiter;
use bytes::BytesMut;
use futures::StreamExt;
use http::StatusCode;
use neohub_hf_api::HfAppState;
use neohub_storage::{BoxChunkFuture, ChunkFetcher};
use neohub_types::{NeoHubError, RepoKind, Result, Upstream, UpstreamHealth, UpstreamProbeResult};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{watch, Mutex};
use tracing::{info, warn};
use uuid::Uuid;

const CIRCUIT_BREAKER_THRESHOLD: u32 = 2;
const DEFAULT_CHUNK_TIMEOUT: Duration = Duration::from_secs(60);

/// Multi-upstream range chunk fetcher with per-upstream failure tracking and circuit breaker.
/// Retries any chunk that encounters timeout, network error, `429`, or `5xx` against the next
/// healthy enabled upstream in priority order.
#[derive(Clone)]
pub struct FailoverChunkFetcher {
    state: HfAppState,
    upstreams: Vec<Upstream>,
    kind: RepoKind,
    repo_path: String,
    revision: String,
    file_path: String,
    failures: Arc<Mutex<HashMap<Uuid, u32>>>,
    chunk_timeout: Duration,
    rate_limiter: Option<Arc<RateLimiter>>,
}

impl FailoverChunkFetcher {
    pub fn new(
        state: HfAppState,
        upstreams: Vec<Upstream>,
        kind: RepoKind,
        repo_path: String,
        revision: String,
        file_path: String,
    ) -> Self {
        Self {
            state,
            upstreams,
            kind,
            repo_path,
            revision,
            file_path,
            failures: Arc::new(Mutex::new(HashMap::new())),
            chunk_timeout: DEFAULT_CHUNK_TIMEOUT,
            rate_limiter: None,
        }
    }

    /// Attach a cooperative bandwidth limiter to chunk downloads.
    pub fn with_rate_limiter(mut self, limiter: Option<Arc<RateLimiter>>) -> Self {
        self.rate_limiter = limiter;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.chunk_timeout = timeout;
        self
    }

    fn is_retryable(err: &NeoHubError) -> bool {
        match err {
            NeoHubError::Upstream(_) | NeoHubError::RateLimited(_) => true,
            NeoHubError::NotFound(_) | NeoHubError::Unauthorized(_) | NeoHubError::Forbidden(_) => {
                false
            }
            _ => true,
        }
    }
}

impl ChunkFetcher for FailoverChunkFetcher {
    fn fetch_chunk(&self, start: u64, end_inclusive: u64) -> BoxChunkFuture {
        let this = self.clone();
        Box::pin(async move {
            let expected_len = (end_inclusive - start + 1) as usize;
            let range_hdr = format!("bytes={start}-{end_inclusive}");

            // Prefer upstreams whose failure count is below the circuit-breaker threshold.
            let fail_snapshot = this.failures.lock().await.clone();
            let mut candidates: Vec<&Upstream> = this
                .upstreams
                .iter()
                .filter(|u| {
                    fail_snapshot.get(&u.id).copied().unwrap_or(0) < CIRCUIT_BREAKER_THRESHOLD
                })
                .collect();
            if candidates.is_empty() {
                candidates = this.upstreams.iter().collect();
            }

            let mut last_err = None;
            for up in candidates {
                let fut = this.state.upstream.resolve_file(
                    up,
                    this.kind,
                    &this.repo_path,
                    &this.revision,
                    &this.file_path,
                    Some(&range_hdr),
                    false,
                );
                let resp_res = match tokio::time::timeout(this.chunk_timeout, fut).await {
                    Ok(r) => r,
                    Err(_) => Err(NeoHubError::Upstream(format!(
                        "upstream '{}' timed out fetching bytes={start}-{end_inclusive}",
                        up.name
                    ))),
                };

                match resp_res {
                    Ok(resp) => {
                        let Some(mut stream) = resp.stream else {
                            let err = NeoHubError::Upstream(format!(
                                "upstream '{}' returned empty stream body",
                                up.name
                            ));
                            last_err = Some(err);
                            continue;
                        };
                        if resp.meta.status != StatusCode::PARTIAL_CONTENT {
                            warn!(
                                upstream = %up.name,
                                status = %resp.meta.status,
                                content_length = ?resp.meta.content_length,
                                expected_len,
                                final_url = %resp.meta.final_url,
                                "range chunk request did not return 206 Partial Content"
                            );
                        }
                        let mut buf = BytesMut::with_capacity(expected_len);
                        let mut read_err = None;
                        while let Some(item) = stream.next().await {
                            match item {
                                Ok(chunk) => {
                                    if let Some(lim) = &this.rate_limiter {
                                        lim.acquire(chunk.len()).await;
                                    }
                                    buf.extend_from_slice(&chunk)
                                }
                                Err(e) => {
                                    read_err = Some(NeoHubError::Upstream(format!(
                                        "stream interrupted from '{}': {e}",
                                        up.name
                                    )));
                                    break;
                                }
                            }
                        }
                        if let Some(err) = read_err {
                            let count = {
                                let mut map = this.failures.lock().await;
                                let entry = map.entry(up.id).or_insert(0);
                                *entry += 1;
                                *entry
                            };
                            let health = if count >= CIRCUIT_BREAKER_THRESHOLD {
                                UpstreamHealth::Down
                            } else {
                                UpstreamHealth::Degraded
                            };
                            let _ = this.state.db.upstreams().set_health(up.id, health).await;
                            warn!(upstream = %up.name, failures = count, error = %err, "chunk stream failed; failing over");
                            last_err = Some(err);
                            continue;
                        }

                        let out = if resp.meta.status == StatusCode::OK
                            && buf.len() > expected_len
                            && end_inclusive < buf.len() as u64
                        {
                            buf.freeze()
                                .slice((start as usize)..=(end_inclusive as usize))
                        } else {
                            buf.freeze()
                        };

                        {
                            let mut map = this.failures.lock().await;
                            map.insert(up.id, 0);
                        }
                        if up.health_status != UpstreamHealth::Healthy {
                            let _ = this
                                .state
                                .db
                                .upstreams()
                                .set_health(up.id, UpstreamHealth::Healthy)
                                .await;
                        }
                        let len = out.len() as u64;
                        this.state.upstream_bytes.fetch_add(len, Ordering::Relaxed);
                        metrics::counter!(
                            "neohub_upstream_fetch_bytes_total",
                            "site" => this.state.config.server.site_id.clone(),
                            "upstream" => up.name.clone(),
                            "status" => "ok"
                        )
                        .increment(len);
                        return Ok(out);
                    }
                    Err(e) => {
                        if !Self::is_retryable(&e) {
                            return Err(e);
                        }
                        let count = {
                            let mut map = this.failures.lock().await;
                            let entry = map.entry(up.id).or_insert(0);
                            *entry += 1;
                            *entry
                        };
                        let health = if count >= CIRCUIT_BREAKER_THRESHOLD {
                            UpstreamHealth::Down
                        } else {
                            UpstreamHealth::Degraded
                        };
                        let _ = this.state.db.upstreams().set_health(up.id, health).await;
                        metrics::counter!(
                            "neohub_upstream_fetch_bytes_total",
                            "site" => this.state.config.server.site_id.clone(),
                            "upstream" => up.name.clone(),
                            "status" => "error"
                        )
                        .increment(0);
                        warn!(upstream = %up.name, failures = count, error = %e, "upstream chunk fetch failed; failing over");
                        last_err = Some(e);
                    }
                }
            }

            Err(last_err.unwrap_or_else(|| {
                NeoHubError::Upstream(format!(
                    "all upstreams failed for {}/{} bytes={start}-{end_inclusive}",
                    this.repo_path, this.file_path
                ))
            }))
        })
    }
}

/// Probe a single upstream's reachability and latency, updating `upstreams.health_status`.
pub async fn probe_upstream_once(
    state: &HfAppState,
    upstream: &Upstream,
) -> Result<UpstreamProbeResult> {
    let start = Instant::now();
    let probe_url = match upstream.kind {
        neohub_types::UpstreamKind::NeoHub => {
            format!("{}/healthz", upstream.endpoint_url.trim_end_matches('/'))
        }
        _ => upstream.endpoint_url.clone(),
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .danger_accept_invalid_certs(upstream.insecure)
        .build()
        .map_err(|e| NeoHubError::Internal(e.to_string()))?;
    let mut req = client.get(&probe_url);
    if let Some(auth) = state.upstream_auth_header(upstream)? {
        req = req.header(reqwest::header::AUTHORIZATION, auth);
    }
    let res = req.send().await;
    let latency_ms = start.elapsed().as_millis() as u64;
    let (healthy, status_code, error) = match res {
        Ok(r) => (r.status().as_u16() < 500, Some(r.status().as_u16()), None),
        Err(e) => (false, None, Some(e.to_string())),
    };
    let health = if healthy {
        UpstreamHealth::Healthy
    } else {
        UpstreamHealth::Down
    };
    let _ = state.db.upstreams().set_health(upstream.id, health).await;
    Ok(UpstreamProbeResult {
        name: upstream.name.clone(),
        endpoint_url: upstream.endpoint_url.clone(),
        healthy,
        latency_ms,
        status_code,
        error,
    })
}

/// Periodically probe degraded/down upstreams so recovered sources return to `Healthy`.
pub fn spawn_health_probe_loop(state: HfAppState) -> watch::Sender<bool> {
    let (tx, mut rx) = watch::channel(false);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    if let Ok(ups) = state.db.upstreams().list_enabled().await {
                        for up in ups {
                            if up.health_status != UpstreamHealth::Healthy {
                                if let Ok(res) = probe_upstream_once(&state, &up).await {
                                    if res.healthy {
                                        info!(upstream = %up.name, latency_ms = res.latency_ms, "upstream recovered to healthy");
                                    }
                                }
                            }
                        }
                    }
                }
                _ = rx.changed() => break,
            }
        }
    });
    tx
}
