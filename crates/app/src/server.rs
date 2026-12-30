use crate::rpc::UiContext;
use crate::ui::App;
use anyhow::Result;
use axum::extract::DefaultBodyLimit;
use axum::{routing::get, Json, Router};
use dioxus::server::{DioxusRouterExt, ServeConfig};
use neohub_db::{AccessTracker, Database};
use neohub_hf_api::HfAppState;
use neohub_storage::CasStore;
use neohub_types::{HealthResponse, NeoHubConfig};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower_http::trace::TraceLayer;
use tracing::info;

pub async fn run_server(cfg: NeoHubConfig) -> Result<()> {
    let cfg = Arc::new(cfg);
    let db = Database::connect_and_migrate(
        &cfg.database.url,
        cfg.database.max_connections,
        cfg.database.sqlite_read_pool_size,
    )
    .await?;
    let cas = CasStore::from_config(&cfg.storage)?;
    let tracker = AccessTracker::spawn(db.clone(), Duration::from_secs(5));
    let state = HfAppState::new(cfg.clone(), db, cas, tracker);
    state.seed_default_upstreams().await?;

    // Background workers (Redis-less sync queue + hysteresis LRU GC)
    let _worker_tx = neohub_sync::spawn_workers(state.clone(), cfg.server.worker_concurrency);
    let _gc_tx = neohub_sync::spawn_gc_loop(state.clone());

    crate::rpc::init_ui_context(UiContext {
        state: state.clone(),
    });

    let health = HealthResponse {
        status: "ok".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        site_id: cfg.server.site_id.clone(),
        db_dialect: state.db.dialect().to_string(),
        storage_backend: state.cas.backend_name().to_string(),
    };

    crate::metrics::init_metrics(&cfg.server.site_id, state.cas.backend_name());

    let hf_router = neohub_hf_api::router()
        .layer(DefaultBodyLimit::disable())
        .layer(axum::middleware::from_fn(
            crate::metrics::http_metrics_middleware,
        ))
        .layer(TraceLayer::new_for_http())
        .with_state(state.clone());

    let metrics_router = Router::new()
        .route("/metrics", get(crate::metrics::handle_metrics))
        .with_state(state.clone());

    let ui_cfg = ServeConfig::new();
    let has_public_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("public").is_dir()))
        .unwrap_or(false);
    let base_router = Router::new()
        .route(
            "/healthz",
            get({
                let health = health.clone();
                move || async move { Json(health) }
            }),
        )
        .merge(metrics_router)
        .merge(hf_router);
    let app = if has_public_dir {
        base_router.serve_dioxus_application(ui_cfg, App)
    } else {
        base_router.serve_api_application(ui_cfg, App)
    };

    let addr = &cfg.server.data_listen;
    let listener = TcpListener::bind(addr).await?;
    info!(
        listen = %addr,
        site_id = %cfg.server.site_id,
        db = %state.db.dialect(),
        storage = %state.cas.backend_name(),
        "NeoHub M2 server listening (HF data plane + Dioxus 0.7 console)"
    );
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
