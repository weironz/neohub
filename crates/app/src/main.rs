pub mod rpc;
pub mod ui;

#[cfg(feature = "server")]
mod metrics;
#[cfg(feature = "server")]
mod server;

#[cfg(feature = "server")]
mod cli {
    use anyhow::Result;
    use clap::{Parser, Subcommand};
    use neohub_types::{NeoHubConfig, RepoKind};
    use std::path::PathBuf;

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
            #[arg(short, long)]
            config: Option<PathBuf>,
            #[arg(long)]
            listen: Option<String>,
            #[arg(long)]
            db_url: Option<String>,
            #[arg(long)]
            storage_fs_root: Option<PathBuf>,
            #[arg(long)]
            upstream_url: Option<String>,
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
            upstream_url: None,
        }) {
            Commands::Serve {
                config,
                listen,
                db_url,
                storage_fs_root,
                upstream_url,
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
                if let Some(up_url) = upstream_url {
                    if let Some(first) = cfg.upstreams.first_mut() {
                        first.endpoint = up_url;
                    }
                }
                cfg.validate()?;
                crate::server::run_server(cfg).await?;
            }
            _ => {
                anyhow::bail!("subcommand will be implemented in milestones M2-M4");
            }
        }
        Ok(())
    }
}

#[cfg(feature = "server")]
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    cli::run().await
}

#[cfg(not(feature = "server"))]
fn main() {
    dioxus::launch(ui::App);
}
