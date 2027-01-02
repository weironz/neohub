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
use tokio::sync::watch;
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

    if let Some(pass) = cfg.auth.admin_password.as_deref().filter(|p| !p.is_empty()) {
        let username = cfg.auth.admin_username.trim();
        if !username.is_empty()
            && state
                .db
                .auth()
                .get_user_by_username(username)
                .await?
                .is_none()
        {
            let hash = neohub_hf_api::auth::hash_password(pass)?;
            state
                .db
                .auth()
                .create_user(username, None, &hash, true)
                .await?;
            info!(username = %username, "Bootstrapped local admin user from NEOHUB_ADMIN_PASSWORD");
        }
    }

    // Background workers (Redis-less sync queue + hysteresis LRU GC + upstream health probe loop)
    let _worker_tx = neohub_sync::spawn_workers(state.clone(), cfg.server.worker_concurrency);
    let _gc_tx = neohub_sync::spawn_gc_loop(state.clone());
    let _probe_tx = neohub_sync::spawn_health_probe_loop(state.clone());
    let _scheduler = crate::sync_policy_api::spawn_scheduler(state.clone());

    crate::rpc::init_ui_context(UiContext {
        state: state.clone(),
    });
    crate::metrics::init_metrics(&cfg.server.site_id, state.cas.backend_name());

    let health = HealthResponse {
        status: "ok".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        site_id: cfg.server.site_id.clone(),
        db_dialect: state.db.dialect().to_string(),
        storage_backend: state.cas.backend_name().to_string(),
    };

    let health_route = || -> Router<()> {
        let h = health.clone();
        Router::new().route("/healthz", get(move || async move { Json(h) }))
    };

    let favicon_route =
        || -> Router<()> { Router::new().route("/favicon.ico", get(handle_favicon)) };

    let hf_router: Router<()> = neohub_hf_api::router()
        .layer(DefaultBodyLimit::disable())
        .layer(axum::middleware::from_fn(
            crate::metrics::http_metrics_middleware,
        ))
        .layer(TraceLayer::new_for_http())
        .with_state(state.clone());

    let metrics_router: Router<()> = Router::new()
        .route("/metrics", get(crate::metrics::handle_metrics))
        .with_state(state.clone())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::web_auth::admin_or_session_middleware,
        ));

    let admin_rest: Router<()> = crate::admin_api::admin_router(state.clone()).layer(
        axum::middleware::from_fn(crate::metrics::http_metrics_middleware),
    );

    let mcp_router: Router<()> = crate::mcp::mcp_router(state.clone()).layer(
        axum::middleware::from_fn(crate::metrics::http_metrics_middleware),
    );

    let ui_cfg = ServeConfig::new();
    let has_public_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("public").is_dir()))
        .unwrap_or(false);

    let build_ui = || -> Router<()> {
        let r = Router::new();
        let app = if has_public_dir {
            r.serve_dioxus_application(ui_cfg.clone(), App)
        } else {
            r.serve_api_application(ui_cfg.clone(), App)
        };
        app.layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::web_auth::ui_auth_middleware,
        ))
    };

    let (sd_tx, sd_rx) = watch::channel(false);
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = sd_tx.send(true);
    });

    // Optional read-only Git over SSH background listener (NEOHUB_SSH_ENABLED).
    crate::ssh_git::maybe_spawn_ssh_server(&state, sd_rx.clone());

    if cfg.server.data_listen == cfg.server.admin_listen {
        let app: Router<()> = build_ui()
            .merge(health_route())
            .merge(favicon_route())
            .merge(metrics_router)
            .merge(admin_rest)
            .merge(mcp_router)
            .merge(hf_router);
        let addr = &cfg.server.data_listen;
        let listener = TcpListener::bind(addr).await?;
        info!(
            listen = %addr,
            site_id = %cfg.server.site_id,
            db = %state.db.dialect(),
            storage = %state.cas.backend_name(),
            "NeoHub server listening (combined data + admin + MCP + Dioxus 0.7 console)"
        );
        let mut rx = sd_rx.clone();
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = rx.changed().await;
            })
            .await?;
    } else {
        // Dual-listener isolation: data_listen exposes ONLY HF protocol + /healthz;
        // admin_listen isolates Admin REST API, MCP /mcp, Prometheus /metrics, and Dioxus web console.
        let data_app: Router<()> = health_route().merge(hf_router);
        let admin_app: Router<()> = build_ui()
            .merge(health_route())
            .merge(favicon_route())
            .merge(metrics_router)
            .merge(admin_rest)
            .merge(mcp_router);

        let data_listener = TcpListener::bind(&cfg.server.data_listen).await?;
        let admin_listener = TcpListener::bind(&cfg.server.admin_listen).await?;
        info!(
            data_listen = %cfg.server.data_listen,
            admin_listen = %cfg.server.admin_listen,
            site_id = %cfg.server.site_id,
            db = %state.db.dialect(),
            storage = %state.cas.backend_name(),
            "NeoHub dual-listener server started"
        );
        let mut rx1 = sd_rx.clone();
        let mut rx2 = sd_rx.clone();
        let data_fut = axum::serve(data_listener, data_app).with_graceful_shutdown(async move {
            let _ = rx1.changed().await;
        });
        let admin_fut = axum::serve(admin_listener, admin_app).with_graceful_shutdown(async move {
            let _ = rx2.changed().await;
        });
        tokio::try_join!(data_fut, admin_fut)?;
    }

    Ok(())
}

const FAVICON_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect width="32" height="32" rx="8" fill="#6366f1"/><text x="16" y="22" text-anchor="middle" font-size="18" font-family="sans-serif" font-weight="bold" fill="white">N</text></svg>"##;

async fn handle_favicon() -> impl axum::response::IntoResponse {
    (
        axum::http::StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "image/svg+xml")],
        FAVICON_SVG,
    )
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
