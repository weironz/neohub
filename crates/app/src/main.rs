#[cfg(feature = "server")]
mod server_main {
    use anyhow::Result;
    use axum::{routing::get, Json, Router};
    use clap::{Parser, Subcommand};
    use neohub_types::{HealthResponse, NeoHubConfig, RepoKind};
    use std::path::PathBuf;
    use tokio::net::TcpListener;
    use tracing::info;

    #[derive(Parser)]
    #[command(
        name = "neohub",
        version,
        about = "Pure-Rust AI model registry & streaming Hugging Face proxy cache"
    )]
    struct Cli {
        #[command(subcommand)]
        command: Option<Commands>,
    }

    #[derive(Subcommand)]
    enum Commands {
        /// Start the NeoHub HTTP server (HF data plane + admin API + web console)
        Serve {
            /// Path to TOML configuration file
            #[arg(short, long)]
            config: Option<PathBuf>,
            /// Override data plane listen address (and admin if not separately set)
            #[arg(long)]
            listen: Option<String>,
            /// Override database URL (postgres:// or sqlite://)
            #[arg(long)]
            db_url: Option<String>,
            /// Override local FS CAS root directory
            #[arg(long)]
            storage_fs_root: Option<PathBuf>,
        },
        /// Run garbage collection manually
        Gc {
            #[arg(short, long)]
            config: Option<PathBuf>,
        },
        /// Export or import offline air-gapped model bundles
        Bundle {
            #[command(subcommand)]
            action: BundleAction,
        },
        /// Manage access tokens
        Token {
            #[command(subcommand)]
            action: TokenAction,
        },
        /// Initialize or reset local admin user
        InitAdmin {
            #[arg(short, long)]
            config: Option<PathBuf>,
            #[arg(long, default_value = "admin")]
            username: String,
            #[arg(long)]
            password: Option<String>,
        },
    }

    #[derive(Subcommand)]
    enum BundleAction {
        Export {
            #[arg(short, long)]
            config: Option<PathBuf>,
            #[arg(long)]
            repo: String,
            #[arg(long, default_value = "model")]
            repo_type: RepoKind,
            #[arg(long, default_value = "main")]
            rev: String,
            #[arg(short, long)]
            output: PathBuf,
        },
        Import {
            #[arg(short, long)]
            config: Option<PathBuf>,
            input: PathBuf,
            #[arg(long)]
            pin: bool,
        },
    }

    #[derive(Subcommand)]
    enum TokenAction {
        Issue {
            #[arg(short, long)]
            config: Option<PathBuf>,
            #[arg(long)]
            name: String,
            #[arg(long)]
            admin: bool,
        },
    }

    pub async fn run() -> Result<()> {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();

        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "info,neohub=info".into()),
            )
            .init();

        let cli = Cli::parse();
        match cli.command.unwrap_or(Commands::Serve {
            config: None,
            listen: None,
            db_url: None,
            storage_fs_root: None,
        }) {
            Commands::Serve {
                config,
                listen,
                db_url,
                storage_fs_root,
            } => {
                let mut cfg = NeoHubConfig::load(config.as_deref())?;
                if let Some(addr) = listen {
                    cfg.server.data_listen = addr.clone();
                    cfg.server.admin_listen = addr;
                }
                if let Some(url) = db_url {
                    cfg.database.url = url;
                }
                if let Some(root) = storage_fs_root {
                    cfg.storage.backend = "fs".to_string();
                    cfg.storage.fs_root = root.display().to_string();
                }
                cfg.validate()?;

                let health = HealthResponse {
                    status: "ok".to_string(),
                    version: env!("CARGO_PKG_VERSION").to_string(),
                    site_id: cfg.server.site_id.clone(),
                    db_dialect: cfg.db_dialect().to_string(),
                    storage_backend: cfg.storage.backend.clone(),
                };

                let router = Router::new().route(
                    "/healthz",
                    get({
                        let health = health.clone();
                        move || async move { Json(health) }
                    }),
                );

                let addr = &cfg.server.data_listen;
                let listener = TcpListener::bind(addr).await?;
                info!(listen = %addr, site_id = %cfg.server.site_id, db = %cfg.db_dialect(), storage = %cfg.storage.backend, "NeoHub listening");
                axum::serve(listener, router)
                    .with_graceful_shutdown(shutdown_signal())
                    .await?;
            }
            _ => {
                anyhow::bail!("subcommand will be implemented in milestones M2-M4");
            }
        }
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
}

#[cfg(feature = "server")]
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    server_main::run().await
}

#[cfg(not(feature = "server"))]
fn main() {}
