use axum::extract::{MatchedPath, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use neohub_hf_api::HfAppState;
use std::sync::OnceLock;
use std::time::Instant;

static PROM_HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();

pub fn init_metrics(site_id: &str, storage_backend: &str) -> &'static PrometheusHandle {
    PROM_HANDLE.get_or_init(|| {
        let handle = PrometheusBuilder::new()
            .install_recorder()
            .expect("failed to install Prometheus recorder");

        // Pre-register all 9 NeoHub metrics from docs/05 so /metrics always exports them immediately.
        metrics::counter!("neohub_cache_hit_bytes_total", "site" => site_id.to_string(), "mode" => "hit").increment(0);
        metrics::counter!("neohub_cache_hit_bytes_total", "site" => site_id.to_string(), "mode" => "stream_through").increment(0);
        metrics::counter!("neohub_upstream_fetch_bytes_total", "site" => site_id.to_string(), "upstream" => "default", "status" => "ok").increment(0);
        metrics::gauge!("neohub_active_transfers", "direction" => "downstream", "mode" => "stream").set(0.0);
        metrics::gauge!("neohub_storage_used_bytes", "backend" => storage_backend.to_string(), "state" => "ready").set(0.0);
        metrics::gauge!("neohub_storage_used_bytes", "backend" => storage_backend.to_string(), "state" => "staging").set(0.0);
        metrics::gauge!("neohub_storage_used_bytes", "backend" => storage_backend.to_string(), "state" => "pinned").set(0.0);
        metrics::gauge!("neohub_storage_capacity_bytes", "backend" => storage_backend.to_string()).set(0.0);
        metrics::counter!("neohub_singleflight_coalesced_total", "site" => site_id.to_string()).increment(0);
        metrics::counter!("neohub_gc_evicted_bytes_total", "site" => site_id.to_string()).increment(0);
        metrics::counter!("neohub_sync_jobs_total", "job_type" => "prewarm", "status" => "succeeded").increment(0);
        metrics::histogram!("neohub_http_request_duration_seconds", "route" => "/healthz", "method" => "GET", "status" => "200").record(0.0);

        handle
    })
}

pub async fn handle_metrics(State(state): State<HfAppState>) -> Response {
    let handle = init_metrics(&state.config.server.site_id, state.cas.backend_name());
    let backend = state.cas.backend_name().to_string();

    if let Ok((_ready_cnt, ready_b, staging_b, pinned_b)) = state.db.blobs().storage_totals().await
    {
        metrics::gauge!("neohub_storage_used_bytes", "backend" => backend.clone(), "state" => "ready")
            .set(ready_b as f64);
        metrics::gauge!("neohub_storage_used_bytes", "backend" => backend.clone(), "state" => "staging")
            .set(staging_b as f64);
        metrics::gauge!("neohub_storage_used_bytes", "backend" => backend.clone(), "state" => "pinned")
            .set(pinned_b as f64);
    }
    metrics::gauge!("neohub_storage_capacity_bytes", "backend" => backend)
        .set(state.cas.capacity_bytes() as f64);
    metrics::gauge!("neohub_active_transfers", "direction" => "downstream", "mode" => "stream")
        .set(state.inflight.active_count() as f64);

    let body = handle.render();
    let mut resp = (StatusCode::OK, body).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
    );
    resp
}

pub async fn http_metrics_middleware(req: Request, next: Next) -> Response {
    let start = Instant::now();
    let method = req.method().as_str().to_string();
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "unmatched".to_string());
    let resp = next.run(req).await;
    let status = resp.status().as_u16().to_string();
    let elapsed = start.elapsed().as_secs_f64();
    metrics::histogram!(
        "neohub_http_request_duration_seconds",
        "route" => route,
        "method" => method,
        "status" => status
    )
    .record(elapsed);
    resp
}
