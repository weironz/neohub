pub mod rpc;
pub mod ui;

#[cfg(feature = "server")]
mod admin_api;
#[cfg(feature = "server")]
mod api_auth;
#[cfg(feature = "server")]
mod mcp;
#[cfg(feature = "server")]
mod metrics;
#[cfg(feature = "server")]
mod project_api;
#[cfg(feature = "server")]
mod registry_api;
#[cfg(feature = "server")]
mod server;
#[cfg(feature = "server")]
mod ssh_git;
#[cfg(feature = "server")]
mod sync_policy_api;
#[cfg(feature = "server")]
mod web_auth;

#[cfg(feature = "server")]
mod cli {
    use anyhow::Result;
    use clap::{Parser, Subcommand};
    use neohub_db::Database;
    use neohub_storage::{run_gc_cycle, CasStore, InflightRegistry};
    use neohub_types::{IssueTokenResponse, NeoHubConfig, RepoKind, TokenScopes};
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::time::Duration;

    #[derive(Parser)]
    #[command(
        name = "neohub-server",
        version,
        about = "NeoHub server daemon and local-storage administration (use neohub for remote API/MCP control)"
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
            #[arg(long)]
            ttl_seconds: Option<i64>,
            /// Optional semicolon-separated scopes, e.g. "tenant-acme:read,write"
            #[arg(long)]
            projects: Option<String>,
        },
    }

    async fn open_db_and_cas(cfg: &NeoHubConfig) -> Result<(Database, CasStore)> {
        let db = Database::connect_and_migrate(
            &cfg.database.url,
            cfg.database.max_connections,
            cfg.database.sqlite_read_pool_size,
        )
        .await?;
        let cas = CasStore::from_config(&cfg.storage)?;
        Ok((db, cas))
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
            Commands::Gc { config } => {
                let cfg = NeoHubConfig::load(config.as_deref())?;
                let (db, cas) = open_db_and_cas(&cfg).await?;
                let inflight =
                    InflightRegistry::new(cfg.storage.chunk_size_bytes, cfg.server.site_id.clone());
                let report = run_gc_cycle(
                    &db,
                    &cas,
                    &inflight,
                    cfg.storage.gc_high_watermark_pct,
                    cfg.storage.gc_low_watermark_pct,
                    Duration::from_secs(cfg.gc.orphan_staging_ttl_secs),
                )
                .await?;
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            Commands::Bundle { action } => match action {
                BundleAction::Export {
                    config,
                    repo,
                    repo_type,
                    rev,
                    output,
                } => {
                    let (ns, repo_name) = repo.split_once('/').ok_or_else(|| {
                        anyhow::anyhow!("--repo must be in namespace/repo format")
                    })?;
                    let cfg = NeoHubConfig::load(config.as_deref())?;
                    let (db, cas) = open_db_and_cas(&cfg).await?;
                    let manifest = neohub_sync::bundle::export_bundle(
                        &db, &cas, repo_type, ns, repo_name, &rev, &output,
                    )
                    .await?;
                    println!("{}", serde_json::to_string_pretty(&manifest)?);
                }
                BundleAction::Import { config, input, pin } => {
                    let cfg = NeoHubConfig::load(config.as_deref())?;
                    let (db, cas) = open_db_and_cas(&cfg).await?;
                    let manifest =
                        neohub_sync::bundle::import_bundle(&db, &cas, &input, pin).await?;
                    println!("{}", serde_json::to_string_pretty(&manifest)?);
                }
            },
            Commands::Token { action } => match action {
                TokenAction::Issue {
                    config,
                    name,
                    admin,
                    ttl_seconds,
                    projects,
                } => {
                    let cfg = NeoHubConfig::load(config.as_deref())?;
                    let (db, _cas) = open_db_and_cas(&cfg).await?;
                    let mut proj_map = BTreeMap::new();
                    if let Some(spec) = projects {
                        for part in spec.split(';') {
                            if let Some((ns, perms_s)) = part.trim().split_once(':') {
                                let perms: Vec<String> = perms_s
                                    .split(',')
                                    .map(|p| p.trim().to_ascii_lowercase())
                                    .filter(|p| !p.is_empty())
                                    .collect();
                                if !ns.trim().is_empty() && !perms.is_empty() {
                                    proj_map.insert(ns.trim().to_string(), perms);
                                }
                            }
                        }
                    }
                    let scopes = if admin {
                        TokenScopes::admin()
                    } else {
                        TokenScopes {
                            is_admin: false,
                            public_proxy_read: true,
                            global: vec![],
                            projects: proj_map,
                        }
                    };
                    let tag = if admin { "a" } else { "w" };
                    let (plaintext, prefix, sha256) = neohub_hf_api::auth::generate_token(tag);
                    let expires_at = ttl_seconds
                        .filter(|&s| s > 0)
                        .map(|s| chrono::Utc::now() + chrono::Duration::seconds(s));
                    let rec = db
                        .auth()
                        .create_token(None, &name, &prefix, &sha256, &scopes, expires_at)
                        .await?;
                    let resp = IssueTokenResponse {
                        id: rec.id,
                        name: rec.name,
                        token_prefix: rec.token_prefix,
                        token: plaintext,
                        expires_at: rec.expires_at,
                        created_at: rec.created_at,
                    };
                    println!("{}", serde_json::to_string_pretty(&resp)?);
                }
            },
            Commands::InitAdmin {
                config,
                username,
                password,
            } => {
                let cfg = NeoHubConfig::load(config.as_deref())?;
                let (db, _cas) = open_db_and_cas(&cfg).await?;
                if let Some(existing) = db.auth().get_user_by_username(&username).await? {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "status": "exists",
                            "id": existing.id,
                            "username": existing.username
                        }))?
                    );
                } else {
                    let generated = password.is_none();
                    let pass = password.unwrap_or_else(|| {
                        let mut b = [0u8; 16];
                        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut b);
                        hex::encode(b)
                    });
                    let hash = neohub_hf_api::auth::hash_password(&pass)?;
                    let user = db.auth().create_user(&username, None, &hash, true).await?;
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "status": "created",
                            "id": user.id,
                            "username": user.username,
                            "generated_password": if generated { Some(pass) } else { None }
                        }))?
                    );
                }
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
