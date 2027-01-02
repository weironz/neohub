//! Cooperative bandwidth limiter for replication byte streams.

use bytes::Bytes;
use futures::{Stream, StreamExt};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

pub struct RateLimiter {
    bytes_per_sec: f64,
    next_at: Mutex<Instant>,
}

impl RateLimiter {
    /// Build a limiter from a Kbps budget (`1 Kbps = 1000 bits/s`). Returns
    /// `None` for missing or non-positive budgets (unlimited).
    pub fn from_kbps(bandwidth_kbps: Option<i64>) -> Option<Arc<Self>> {
        let kbps = bandwidth_kbps?;
        if kbps <= 0 {
            return None;
        }
        Some(Arc::new(Self {
            bytes_per_sec: (kbps as f64) * 1000.0 / 8.0,
            next_at: Mutex::new(Instant::now()),
        }))
    }

    /// Wait until `bytes` worth of budget is available under the configured rate.
    pub async fn acquire(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let cost = Duration::from_secs_f64(bytes as f64 / self.bytes_per_sec);
        let target = {
            let mut guard = self.next_at.lock().await;
            let now = Instant::now();
            let base = if *guard > now { *guard } else { now };
            let target = base + cost;
            *guard = target;
            target
        };
        tokio::time::sleep_until(target).await;
    }
}

/// Wrap a byte stream so yielding each chunk is paced by `limiter` (if present).
pub fn throttle_stream<S, E>(
    stream: S,
    limiter: Option<Arc<RateLimiter>>,
) -> futures::stream::BoxStream<'static, std::result::Result<Bytes, E>>
where
    S: Stream<Item = std::result::Result<Bytes, E>> + Send + 'static,
    E: Send + 'static,
{
    use futures::stream::BoxStream;
    let boxed: BoxStream<'static, std::result::Result<Bytes, E>> = stream.boxed();
    futures::stream::unfold((boxed, limiter), |(mut s, lim)| async move {
        match s.next().await {
            None => None,
            Some(Err(e)) => Some((Err(e), (s, lim))),
            Some(Ok(b)) => {
                if let Some(l) = &lim {
                    l.acquire(b.len()).await;
                }
                Some((Ok(b), (s, lim)))
            }
        }
    })
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn paces_bytes_at_configured_rate() {
        // 80 Kbps = 10,000 bytes/s; 20,000 bytes should take ~2s.
        let lim = RateLimiter::from_kbps(Some(80)).unwrap();
        let start = Instant::now();
        lim.acquire(10_000).await;
        lim.acquire(10_000).await;
        assert_eq!(start.elapsed().as_millis(), 2000);

        // 1 Kbps edge: 250 bytes = 2s.
        let lim = RateLimiter::from_kbps(Some(1)).unwrap();
        let start = Instant::now();
        lim.acquire(250).await;
        assert_eq!(start.elapsed().as_millis(), 2000);
    }

    #[test]
    fn non_positive_budget_means_unlimited() {
        assert!(RateLimiter::from_kbps(None).is_none());
        assert!(RateLimiter::from_kbps(Some(0)).is_none());
        assert!(RateLimiter::from_kbps(Some(-1)).is_none());
        assert!(RateLimiter::from_kbps(Some(64)).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn throttled_stream_delays_item_delivery() {
        let lim = RateLimiter::from_kbps(Some(8)); // 1,000 bytes/s
        let src = futures::stream::iter(vec![
            Ok::<Bytes, std::io::Error>(Bytes::from(vec![0u8; 500])),
            Ok(Bytes::from(vec![0u8; 500])),
        ]);
        let mut out = throttle_stream(src, lim);
        let start = Instant::now();
        assert_eq!(out.next().await.unwrap().unwrap().len(), 500);
        assert_eq!(out.next().await.unwrap().unwrap().len(), 500);
        assert_eq!(start.elapsed().as_millis(), 1000);
        assert!(out.next().await.is_none());
    }
}
