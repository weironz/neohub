use anyhow::Result;
use axum::extract::DefaultBodyLimit;
use axum::{routing::get, Json, Router};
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

    let health = HealthResponse {
        status: "ok".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        site_id: cfg.server.site_id.clone(),
        db_dialect: state.db.dialect().to_string(),
        storage_backend: state.cas.backend_name().to_string(),
    };

    let hf_router = neohub_hf_api::router()
        .layer(DefaultBodyLimit::disable())
        .layer(TraceLayer::new_for_http())
        .with_state(state.clone());

    let app = Router::new()
        .route(
            "/healthz",
            get({
                let health = health.clone();
                move || async move { Json(health) }
            }),
        )
        .merge(hf_router);

    let addr = &cfg.server.data_listen;
    let listener = TcpListener::bind(addr).await?;
    info!(
        listen = %addr,
        site_id = %cfg.server.site_id,
        db = %state.db.dialect(),
        storage = %state.cas.backend_name(),
        "NeoHub M1 server listening"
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
