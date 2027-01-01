use anyhow::{anyhow, Result};
use clap::{Parser, Subcommand};
use neohub_cli::{mcp, NeoHubClient};
use neohub_types::{
    format_bytes, CreateProjectRequest, CreateSyncJobRequest, IssueTokenRequest, JobType,
    ProjectKind, ProjectVisibility, RepoKind, TokenScopes, UpsertUpstreamRequest, UpstreamKind,
};
use serde::Serialize;
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Parser)]
#[command(
    name = "neohub",
    version,
    about = "NeoHub remote control CLI and stdio MCP server"
)]
struct Cli {
    /// NeoHub server endpoint URL
    #[arg(
        long,
        env = "NEOHUB_ENDPOINT",
        global = true,
        default_value = "http://127.0.0.1:8080"
    )]
    endpoint: String,

    /// Bearer access token (admin token required for admin/MCP operations)
    #[arg(long, env = "NEOHUB_TOKEN", global = true)]
    token: Option<String>,

    /// Emit raw pretty-printed JSON instead of tables
    #[arg(long, global = true)]
    json: bool,

    /// HTTP request timeout in seconds
    #[arg(long, global = true, default_value_t = 30)]
    timeout_secs: u64,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Check server health (/healthz)
    Health,
    /// Show cache hit ratio, storage watermark, and job counts
    #[command(visible_alias = "dashboard")]
    Stats,
    /// Inspect current bearer token identity (/api/whoami-v2)
    Whoami,
    /// Inspect and pin repositories
    Repo {
        #[command(subcommand)]
        action: RepoAction,
    },
    /// Queue and manage prewarm/replication sync jobs
    Sync {
        #[command(subcommand)]
        action: SyncAction,
    },
    /// Manage multi-tenant projects (namespaces)
    Project {
        #[command(subcommand)]
        action: ProjectAction,
    },
    /// Issue, list, and revoke scoped access tokens
    Token {
        #[command(subcommand)]
        action: TokenAction,
    },
    /// Manage and probe upstream registries
    Upstream {
        #[command(subcommand)]
        action: UpstreamAction,
    },
    /// Trigger garbage collection on the remote server
    Gc {
        #[command(subcommand)]
        action: GcAction,
    },
    /// Query audit log events
    Audit {
        #[command(subcommand)]
        action: AuditAction,
    },
    /// Check for and install NeoHub CLI updates
    Update {
        /// Only check for updates without installing
        #[arg(long)]
        check: bool,
        /// Install a specific release tag (e.g. v0.0.4); allows downgrade/reinstall
        #[arg(long, value_name = "TAG")]
        to: Option<String>,
        /// GitHub repository slug hosting releases (default: weironz/neohub)
        #[arg(long, env = "NEOHUB_REPO")]
        repo: Option<String>,
    },
    /// Run a local stdio MCP server forwarding tools/resources to NeoHub
    Mcp,
}

#[derive(Subcommand)]
enum RepoAction {
    List {
        #[arg(long)]
        kind: Option<RepoKind>,
        #[arg(long)]
        search: Option<String>,
        #[arg(long, default_value_t = 100)]
        limit: i64,
    },
    Status {
        /// Repository in namespace/repo format
        repo: String,
        #[arg(long, default_value = "main")]
        rev: String,
        #[arg(long, default_value = "model")]
        repo_type: RepoKind,
    },
    Pin {
        repo: String,
        #[arg(long, default_value = "model")]
        repo_type: RepoKind,
    },
    Unpin {
        repo: String,
        #[arg(long, default_value = "model")]
        repo_type: RepoKind,
    },
}

#[derive(Subcommand)]
enum SyncAction {
    Prewarm {
        repo: String,
        #[arg(long, default_value = "main")]
        rev: String,
        #[arg(long, default_value = "model")]
        repo_type: RepoKind,
        #[arg(long = "allow")]
        allow_patterns: Vec<String>,
        #[arg(long = "ignore")]
        ignore_patterns: Vec<String>,
        #[arg(long)]
        pin: bool,
        #[arg(long, default_value_t = 100)]
        priority: i32,
    },
    Replicate {
        /// Replication direction: pull or push
        #[arg(long)]
        mode: String,
        repo: String,
        #[arg(long)]
        upstream: String,
        #[arg(long, default_value = "main")]
        rev: String,
        #[arg(long, default_value = "model")]
        repo_type: RepoKind,
        #[arg(long)]
        pin: bool,
        #[arg(long, default_value_t = 100)]
        priority: i32,
    },
    List,
    Get {
        id: Uuid,
    },
    Cancel {
        id: Uuid,
    },
    Retry {
        id: Uuid,
    },
}

#[derive(Subcommand)]
enum ProjectAction {
    List,
    Create {
        name: String,
        #[arg(long)]
        display_name: Option<String>,
        #[arg(long, default_value = "private")]
        visibility: ProjectVisibility,
        #[arg(long, default_value = "hosted")]
        kind: ProjectKind,
        #[arg(long)]
        quota_gb: Option<u64>,
    },
}

#[derive(Subcommand)]
enum TokenAction {
    List,
    Issue {
        #[arg(long)]
        name: String,
        #[arg(long)]
        admin: bool,
        #[arg(long)]
        no_public_read: bool,
        #[arg(long)]
        ttl_seconds: Option<i64>,
        /// Optional semicolon-separated scopes, e.g. "tenant-acme:read,write"
        #[arg(long)]
        projects: Option<String>,
    },
    Revoke {
        id: Uuid,
    },
}

#[derive(Subcommand)]
enum UpstreamAction {
    List,
    Upsert {
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "huggingface")]
        kind: UpstreamKind,
        #[arg(long)]
        endpoint_url: String,
        #[arg(long)]
        auth_token: Option<String>,
        #[arg(long, default_value_t = 100)]
        priority: i32,
        #[arg(long)]
        disabled: bool,
        #[arg(long, default_value_t = 16)]
        concurrency_limit: i32,
    },
    Probe {
        id: Uuid,
    },
}

#[derive(Subcommand)]
enum GcAction {
    Run,
}

#[derive(Subcommand)]
enum AuditAction {
    List {
        #[arg(long)]
        action: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
}

fn split_repo(repo: &str) -> Result<(&str, &str)> {
    repo.split_once('/')
        .filter(|(ns, name)| !ns.is_empty() && !name.is_empty() && !name.contains('/'))
        .ok_or_else(|| anyhow!("repository must be in namespace/repo format, got '{repo}'"))
}

fn print_json<T: Serialize>(value: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn parse_project_scopes(spec: Option<String>) -> BTreeMap<String, Vec<String>> {
    let mut map = BTreeMap::new();
    if let Some(raw) = spec {
        for part in raw.split(';') {
            if let Some((ns, perms_s)) = part.trim().split_once(':') {
                let perms: Vec<String> = perms_s
                    .split(',')
                    .map(|p| p.trim().to_ascii_lowercase())
                    .filter(|p| !p.is_empty())
                    .collect();
                if !ns.trim().is_empty() && !perms.is_empty() {
                    map.insert(ns.trim().to_string(), perms);
                }
            }
        }
    }
    map
}

async fn handle_update_command(
    check: bool,
    to: Option<&str>,
    repo: Option<&str>,
    as_json: bool,
) -> Result<()> {
    if check {
        let result = neohub_cli::update::check_for_update(repo, to).await?;
        if as_json {
            print_json(&result)?;
        } else if result.update_available {
            println!(
                "Update available: neohub {} -> {} (run `neohub update` to install)",
                result.current, result.latest
            );
        } else {
            println!(
                "neohub {} is up to date (latest release: {}).",
                result.current, result.latest
            );
        }
        return Ok(());
    }

    let result = neohub_cli::update::self_update(repo, to).await?;
    if as_json {
        print_json(&result)?;
    } else if result.updated {
        let path = result
            .path
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "neohub".to_string());
        println!(
            "Updated neohub {} -> {} ({path})",
            result.current,
            result.target.trim_start_matches(['v', 'V'])
        );
    } else {
        println!(
            "neohub {} is already up to date (target: {}).",
            result.current, result.target
        );
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let cli = Cli::parse();
    let as_json = cli.json;

    if let Commands::Update { check, to, repo } = &cli.command {
        handle_update_command(*check, to.as_deref(), repo.as_deref(), as_json).await?;
        return Ok(());
    }

    let client = NeoHubClient::new(&cli.endpoint, cli.token, cli.timeout_secs)?;

    match cli.command {
        Commands::Update { .. } => unreachable!("update command is handled before client setup"),
        Commands::Mcp => {
            mcp::run_stdio_server(client).await?;
        }
        Commands::Health => {
            let h = client.health().await?;
            if as_json {
                print_json(&h)?;
            } else {
                println!(
                    "status={} version={} site={} db={} storage={}",
                    h.status, h.version, h.site_id, h.db_dialect, h.storage_backend
                );
            }
        }
        Commands::Stats => {
            let s = client.dashboard().await?;
            if as_json {
                print_json(&s)?;
            } else {
                println!(
                    "Site: {}  DB: {}  Storage: {}",
                    s.site_id, s.db_dialect, s.storage_backend
                );
                println!(
                    "Cache Hit Ratio: {:.1}%  Hits: {}  Upstream: {}  Coalesced: {}",
                    s.cache_hit_ratio_pct,
                    format_bytes(s.cache_hit_bytes_total),
                    format_bytes(s.upstream_fetch_bytes_total),
                    s.singleflight_coalesced_total
                );
                println!(
                    "Repositories: {} (Pinned: {})  Ready Blobs: {}  Active Transfers: {}",
                    s.total_repos, s.pinned_repos, s.total_blobs_ready, s.active_transfers
                );
                println!(
                    "Storage Used: {} / {} ({:.1}%)  GC Watermarks: low {}% / high {}%",
                    format_bytes(s.storage_used_bytes),
                    format_bytes(s.storage_capacity_bytes),
                    s.storage_used_pct,
                    s.gc_low_watermark_pct,
                    s.gc_high_watermark_pct
                );
                println!(
                    "Jobs: {} running / {} pending",
                    s.running_jobs, s.pending_jobs
                );
            }
        }
        Commands::Whoami => {
            let w = client.whoami().await?;
            if as_json {
                print_json(&w)?;
            } else {
                println!(
                    "user={} role={} token={}",
                    w.name, w.auth.access_token.role, w.auth.access_token.display_name
                );
            }
        }
        Commands::Repo { action } => match action {
            RepoAction::List {
                kind,
                search,
                limit,
            } => {
                if let Ok(list) = client
                    .list_repos(kind, search.as_deref(), Some(limit))
                    .await
                {
                    if as_json {
                        print_json(&list)?;
                    } else if list.is_empty() {
                        println!("No repositories found.");
                    } else {
                        println!(
                            "{:<32} {:<8} {:<8} {:<7} {:<10} {:<6}",
                            "REPO", "TYPE", "MODE", "PIN", "SIZE", "DTYPE"
                        );
                        for r in list {
                            let full = format!("{}/{}", r.project_name, r.name);
                            let dtype = r.model_meta.dominant_dtype.as_deref().unwrap_or("-");
                            println!(
                                "{:<32} {:<8} {:<8} {:<7} {:<10} {:<6}",
                                full,
                                r.repo_type.as_db_str(),
                                r.sync_mode.as_str(),
                                if r.is_pinned { "yes" } else { "no" },
                                format_bytes(r.total_size_bytes.max(0) as u64),
                                dtype
                            );
                        }
                    }
                } else {
                    let public_kind = kind.unwrap_or(RepoKind::Model);
                    let list = client
                        .list_public_repos(public_kind, search.as_deref(), Some(limit))
                        .await?;
                    if as_json {
                        print_json(&list)?;
                    } else if list.is_empty() {
                        println!("No public repositories found.");
                    } else {
                        println!("{:<36} {:<8} {:<10}", "REPO", "PRIVATE", "DOWNLOADS");
                        for r in list {
                            println!(
                                "{:<36} {:<8} {:<10}",
                                r.id,
                                if r.private { "yes" } else { "no" },
                                r.downloads
                            );
                        }
                    }
                }
            }
            RepoAction::Status {
                repo,
                rev,
                repo_type,
            } => {
                let (ns, name) = split_repo(&repo)?;
                let st = client.repo_status(ns, name, &rev, repo_type).await?;
                if as_json {
                    print_json(&st)?;
                } else {
                    println!(
                        "{}/{}@{} ({})",
                        st.namespace,
                        st.repo,
                        st.requested_revision,
                        st.repo_type.as_db_str()
                    );
                    println!(
                        "Status: {}  Pinned: {}  Progress: {:.1}% ({}/{} files, {} / {})",
                        st.cache_status.as_str(),
                        st.is_pinned,
                        st.progress_pct,
                        st.files_ready,
                        st.files_total,
                        format_bytes(st.cached_bytes),
                        format_bytes(st.total_bytes)
                    );
                    if let Some(arch) = &st.model_meta.architecture {
                        println!(
                            "Model: {}  Format: {}  Params: {}  Dtype: {}  Rec VRAM: {} GiB  GPU: {}",
                            arch,
                            st.model_meta.format.as_deref().unwrap_or("-"),
                            st.model_meta.parameter_label.as_deref().unwrap_or("-"),
                            st.model_meta.dominant_dtype.as_deref().unwrap_or("-"),
                            st.model_meta.recommended_vram_gb.unwrap_or(0),
                            st.model_meta.recommended_gpu_spec.as_deref().unwrap_or("-")
                        );
                    }
                }
            }
            RepoAction::Pin { repo, repo_type } => {
                let (ns, name) = split_repo(&repo)?;
                let val = client.set_repo_pin(ns, name, repo_type, true).await?;
                if as_json {
                    print_json(&val)?;
                } else {
                    println!("Pinned {ns}/{name}");
                }
            }
            RepoAction::Unpin { repo, repo_type } => {
                let (ns, name) = split_repo(&repo)?;
                let val = client.set_repo_pin(ns, name, repo_type, false).await?;
                if as_json {
                    print_json(&val)?;
                } else {
                    println!("Unpinned {ns}/{name}");
                }
            }
        },
        Commands::Sync { action } => match action {
            SyncAction::Prewarm {
                repo,
                rev,
                repo_type,
                allow_patterns,
                ignore_patterns,
                pin,
                priority,
            } => {
                let (ns, name) = split_repo(&repo)?;
                let req = CreateSyncJobRequest {
                    job_type: JobType::Prewarm,
                    repo_type,
                    namespace: ns.to_string(),
                    repo: name.to_string(),
                    revision: rev,
                    allow_patterns,
                    ignore_patterns,
                    pin,
                    priority,
                    source_upstream: None,
                    target_upstream: None,
                    bundle_path: None,
                };
                let resp = client.create_sync_job(&req).await?;
                if as_json {
                    print_json(&resp)?;
                } else {
                    println!(
                        "Queued prewarm job {} (status={})",
                        resp.job_id,
                        resp.status.as_str()
                    );
                }
            }
            SyncAction::Replicate {
                mode,
                repo,
                upstream,
                rev,
                repo_type,
                pin,
                priority,
            } => {
                let (ns, name) = split_repo(&repo)?;
                let (job_type, source_upstream, target_upstream) = match mode.as_str() {
                    "pull" => (JobType::ReplicatePull, Some(upstream), None),
                    "push" => (JobType::ReplicatePush, None, Some(upstream)),
                    other => return Err(anyhow!("--mode must be 'pull' or 'push', got '{other}'")),
                };
                let req = CreateSyncJobRequest {
                    job_type,
                    repo_type,
                    namespace: ns.to_string(),
                    repo: name.to_string(),
                    revision: rev,
                    allow_patterns: vec![],
                    ignore_patterns: vec![],
                    pin,
                    priority,
                    source_upstream,
                    target_upstream,
                    bundle_path: None,
                };
                let resp = client.create_sync_job(&req).await?;
                if as_json {
                    print_json(&resp)?;
                } else {
                    println!(
                        "Queued {} replication job {} (status={})",
                        mode,
                        resp.job_id,
                        resp.status.as_str()
                    );
                }
            }
            SyncAction::List => {
                let jobs = client.list_sync_jobs().await?;
                if as_json {
                    print_json(&jobs)?;
                } else if jobs.is_empty() {
                    println!("No sync jobs found.");
                } else {
                    println!(
                        "{:<36} {:<18} {:<10} {:<28}",
                        "ID", "TYPE", "STATUS", "TARGET"
                    );
                    for j in jobs {
                        let target = format!(
                            "{}/{}@{}",
                            j.payload.namespace.as_deref().unwrap_or("-"),
                            j.payload.repo.as_deref().unwrap_or("-"),
                            j.target_revision.as_deref().unwrap_or("main")
                        );
                        println!(
                            "{:<36} {:<18} {:<10} {:<28}",
                            j.id,
                            j.job_type.as_str(),
                            j.status.as_str(),
                            target
                        );
                    }
                }
            }
            SyncAction::Get { id } => {
                let job = client.get_sync_job(id).await?;
                print_json(&job)?;
            }
            SyncAction::Cancel { id } => {
                let val = client.cancel_sync_job(id).await?;
                print_json(&val)?;
            }
            SyncAction::Retry { id } => {
                let val = client.retry_sync_job(id).await?;
                print_json(&val)?;
            }
        },
        Commands::Project { action } => match action {
            ProjectAction::List => {
                let list = client.list_projects().await?;
                if as_json {
                    print_json(&list)?;
                } else if list.is_empty() {
                    println!("No projects found.");
                } else {
                    println!(
                        "{:<24} {:<8} {:<10} {:<12}",
                        "NAME", "KIND", "VISIBILITY", "QUOTA"
                    );
                    for p in list {
                        let quota = p
                            .quota_limit_bytes
                            .map(|q| format_bytes(q.max(0) as u64))
                            .unwrap_or_else(|| "Unlimited".into());
                        println!(
                            "{:<24} {:<8} {:<10} {:<12}",
                            p.name,
                            p.kind.as_str(),
                            p.visibility.as_str(),
                            quota
                        );
                    }
                }
            }
            ProjectAction::Create {
                name,
                display_name,
                visibility,
                kind,
                quota_gb,
            } => {
                let req = CreateProjectRequest {
                    name,
                    display_name,
                    visibility,
                    kind,
                    quota_limit_bytes: quota_gb
                        .map(|g| (g as i64).saturating_mul(1024 * 1024 * 1024)),
                };
                let proj = client.create_project(&req).await?;
                if as_json {
                    print_json(&proj)?;
                } else {
                    println!(
                        "Project ready: {} ({}, {})",
                        proj.name,
                        proj.kind.as_str(),
                        proj.visibility.as_str()
                    );
                }
            }
        },
        Commands::Token { action } => match action {
            TokenAction::List => {
                let list = client.list_tokens().await?;
                if as_json {
                    print_json(&list)?;
                } else if list.is_empty() {
                    println!("No access tokens found.");
                } else {
                    println!(
                        "{:<36} {:<24} {:<14} {:<8}",
                        "ID", "NAME", "PREFIX", "ADMIN"
                    );
                    for t in list {
                        println!(
                            "{:<36} {:<24} {:<14} {:<8}",
                            t.id,
                            t.name,
                            format!("{}...", t.token_prefix),
                            if t.scopes.is_admin { "yes" } else { "no" }
                        );
                    }
                }
            }
            TokenAction::Issue {
                name,
                admin,
                no_public_read,
                ttl_seconds,
                projects,
            } => {
                let scopes = if admin {
                    TokenScopes::admin()
                } else {
                    TokenScopes {
                        is_admin: false,
                        public_proxy_read: !no_public_read,
                        global: vec![],
                        projects: parse_project_scopes(projects),
                    }
                };
                let req = IssueTokenRequest {
                    name,
                    ttl_seconds,
                    scopes,
                    user_id: None,
                };
                let resp = client.issue_token(&req).await?;
                if as_json {
                    print_json(&resp)?;
                } else {
                    println!("Issued token '{}' (id={})", resp.name, resp.id);
                    println!("Secret (shown once): {}", resp.token);
                }
            }
            TokenAction::Revoke { id } => {
                let val = client.revoke_token(id).await?;
                print_json(&val)?;
            }
        },
        Commands::Upstream { action } => match action {
            UpstreamAction::List => {
                let list = client.list_upstreams().await?;
                if as_json {
                    print_json(&list)?;
                } else if list.is_empty() {
                    println!("No upstreams configured.");
                } else {
                    println!(
                        "{:<36} {:<18} {:<12} {:<8} {:<8} ENDPOINT",
                        "ID", "NAME", "KIND", "PRIO", "HEALTH"
                    );
                    for u in list {
                        println!(
                            "{:<36} {:<18} {:<12} {:<8} {:<8} {}",
                            u.id,
                            u.name,
                            u.kind.as_str(),
                            u.priority,
                            u.health_status.as_str(),
                            u.endpoint_url
                        );
                    }
                }
            }
            UpstreamAction::Upsert {
                name,
                kind,
                endpoint_url,
                auth_token,
                priority,
                disabled,
                concurrency_limit,
            } => {
                let req = UpsertUpstreamRequest {
                    name,
                    kind,
                    endpoint_url,
                    auth_token,
                    priority,
                    is_enabled: !disabled,
                    concurrency_limit,
                };
                let up = client.upsert_upstream(&req).await?;
                if as_json {
                    print_json(&up)?;
                } else {
                    println!("Saved upstream {} ({})", up.name, up.endpoint_url);
                }
            }
            UpstreamAction::Probe { id } => {
                let res = client.probe_upstream(id).await?;
                if as_json {
                    print_json(&res)?;
                } else {
                    println!(
                        "{}: healthy={} latency={}ms status={:?}",
                        res.name, res.healthy, res.latency_ms, res.status_code
                    );
                }
            }
        },
        Commands::Gc { action } => match action {
            GcAction::Run => {
                let report = client.run_gc().await?;
                if as_json {
                    print_json(&report)?;
                } else {
                    println!(
                        "GC complete: evicted {} blobs ({}), staging removed={}, used {} -> {} / {}",
                        report.evicted_blobs,
                        format_bytes(report.evicted_bytes),
                        report.removed_staging_files,
                        format_bytes(report.used_bytes_before),
                        format_bytes(report.used_bytes_after),
                        format_bytes(report.capacity_bytes)
                    );
                }
            }
        },
        Commands::Audit { action } => match action {
            AuditAction::List {
                action,
                project,
                limit,
            } => {
                let list = client
                    .list_audit_events(action.as_deref(), project.as_deref(), Some(limit))
                    .await?;
                if as_json {
                    print_json(&list)?;
                } else if list.is_empty() {
                    println!("No audit events found.");
                } else {
                    println!(
                        "{:<20} {:<16} {:<28} {:<6} {:<10}",
                        "TIME", "ACTION", "REPO", "CODE", "BYTES"
                    );
                    for ev in list {
                        let repo_lbl = format!(
                            "{}/{}",
                            ev.project_name.as_deref().unwrap_or("-"),
                            ev.repo_name.as_deref().unwrap_or("-")
                        );
                        println!(
                            "{:<20} {:<16} {:<28} {:<6} {:<10}",
                            ev.created_at.format("%Y-%m-%d %H:%M:%S"),
                            ev.action,
                            repo_lbl,
                            ev.status_code,
                            format_bytes(ev.bytes_transferred.max(0) as u64)
                        );
                    }
                }
            }
        },
    }

    Ok(())
}
