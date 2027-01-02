use neohub_types::{NeoHubError, Result};
use sqlx::postgres::PgPoolOptions;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{PgPool, SqlitePool};
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct SqlitePools {
    /// Concurrent read-only pool (max_connections = sqlite_read_pool_size, read_only = true for file DBs)
    pub reader: SqlitePool,
    /// Single-connection serialized write pool (eliminates SQLITE_BUSY_SNAPSHOT)
    pub writer: SqlitePool,
    /// True when using :memory: (shared single connection)
    pub is_memory: bool,
}

#[derive(Clone, Debug)]
pub enum DbPool {
    Postgres(PgPool),
    Sqlite(SqlitePools),
}

impl DbPool {
    pub fn dialect(&self) -> &'static str {
        match self {
            Self::Postgres(_) => "postgres",
            Self::Sqlite(_) => "sqlite",
        }
    }

    pub async fn connect(
        url: &str,
        max_connections: u32,
        sqlite_read_pool_size: u32,
    ) -> Result<Self> {
        if url.starts_with("postgres://") || url.starts_with("postgresql://") {
            let pool = PgPoolOptions::new()
                .max_connections(max_connections.max(1))
                .acquire_timeout(Duration::from_secs(15))
                .connect(url)
                .await
                .map_err(|e| NeoHubError::Database(format!("postgres connect failed: {e}")))?;
            Ok(Self::Postgres(pool))
        } else if url.starts_with("sqlite:") {
            let is_memory = url.contains(":memory:");
            if !is_memory {
                if let Some(file_path) = extract_sqlite_path(url) {
                    if let Some(parent) = Path::new(&file_path).parent() {
                        if !parent.as_os_str().is_empty() {
                            std::fs::create_dir_all(parent).map_err(|e| {
                                NeoHubError::Database(format!(
                                    "failed to create sqlite dir {}: {e}",
                                    parent.display()
                                ))
                            })?;
                        }
                    }
                }
            }

            let writer_opts = build_sqlite_options(url, false)?;
            let writer = SqlitePoolOptions::new()
                .max_connections(1)
                .acquire_timeout(Duration::from_secs(15))
                .after_connect(|conn, _meta| {
                    Box::pin(async move {
                        sqlx::query("PRAGMA foreign_keys = ON; PRAGMA cache_size = -65536; PRAGMA temp_store = MEMORY; PRAGMA mmap_size = 268435456; PRAGMA wal_autocheckpoint = 2000;")
                            .execute(conn)
                            .await?;
                        Ok(())
                    })
                })
                .connect_with(writer_opts)
                .await
                .map_err(|e| NeoHubError::Database(format!("sqlite writer connect failed: {e}")))?;

            // Run migrations on writer BEFORE opening read-only pool so schema exists.
            crate::migrate::run_sqlite(&writer).await?;

            let reader = if is_memory {
                writer.clone()
            } else {
                let reader_opts = build_sqlite_options(url, true)?;
                SqlitePoolOptions::new()
                    .max_connections(sqlite_read_pool_size.max(1))
                    .acquire_timeout(Duration::from_secs(15))
                    .after_connect(|conn, _meta| {
                        Box::pin(async move {
                            sqlx::query("PRAGMA foreign_keys = ON; PRAGMA cache_size = -65536; PRAGMA temp_store = MEMORY; PRAGMA mmap_size = 268435456;")
                                .execute(conn)
                                .await?;
                            Ok(())
                        })
                    })
                    .connect_with(reader_opts)
                    .await
                    .map_err(|e| {
                        NeoHubError::Database(format!("sqlite reader connect failed: {e}"))
                    })?
            };

            Ok(Self::Sqlite(SqlitePools {
                reader,
                writer,
                is_memory,
            }))
        } else {
            Err(NeoHubError::BadRequest(format!(
                "unsupported database url scheme: {url}"
            )))
        }
    }

    pub async fn migrate(&self) -> Result<()> {
        match self {
            Self::Postgres(pg) => crate::migrate::run_postgres(pg).await,
            // Already executed during connect() before opening reader pool; safe to re-run idempotently.
            Self::Sqlite(sq) => crate::migrate::run_sqlite(&sq.writer).await,
        }
    }
}

fn build_sqlite_options(url: &str, read_only: bool) -> Result<SqliteConnectOptions> {
    let mut opts = SqliteConnectOptions::from_str(url)
        .map_err(|e| NeoHubError::Database(format!("invalid sqlite url: {e}")))?
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(Duration::from_secs(10))
        .foreign_keys(true);
    if read_only {
        opts = opts.read_only(true).create_if_missing(false);
    } else {
        opts = opts.create_if_missing(true);
    }
    Ok(opts)
}

fn extract_sqlite_path(url: &str) -> Option<String> {
    let stripped = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"))?;
    let path = stripped.split('?').next()?;
    if path.is_empty() || path == ":memory:" {
        None
    } else {
        Some(path.to_string())
    }
}

/// Database-agnostic repository facade exposed to upper crates.
#[derive(Clone, Debug)]
pub struct Database {
    pool: DbPool,
}

impl Database {
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    pub async fn connect_and_migrate(
        url: &str,
        max_connections: u32,
        sqlite_read_pool_size: u32,
    ) -> Result<Self> {
        let pool = DbPool::connect(url, max_connections, sqlite_read_pool_size).await?;
        pool.migrate().await?;
        Ok(Self { pool })
    }

    pub fn pool(&self) -> &DbPool {
        &self.pool
    }

    pub fn dialect(&self) -> &'static str {
        self.pool.dialect()
    }

    pub fn upstreams(&self) -> crate::repos::upstreams::UpstreamStore<'_> {
        crate::repos::upstreams::UpstreamStore(&self.pool)
    }

    pub fn projects(&self) -> crate::repos::projects::ProjectStore<'_> {
        crate::repos::projects::ProjectStore(&self.pool)
    }

    pub fn repos(&self) -> crate::repos::repositories::RepoStore<'_> {
        crate::repos::repositories::RepoStore(&self.pool)
    }

    pub fn blobs(&self) -> crate::repos::blobs::BlobStore<'_> {
        crate::repos::blobs::BlobStore(&self.pool)
    }

    pub fn auth(&self) -> crate::repos::auth::AuthStore<'_> {
        crate::repos::auth::AuthStore(&self.pool)
    }

    pub fn sync_jobs(&self) -> crate::repos::sync_jobs::SyncJobStore<'_> {
        crate::repos::sync_jobs::SyncJobStore(&self.pool)
    }

    pub fn sync_policies(&self) -> crate::repos::sync_policies::SyncPolicyStore<'_> {
        crate::repos::sync_policies::SyncPolicyStore(&self.pool)
    }

    pub fn audit(&self) -> crate::repos::audit::AuditStore<'_> {
        crate::repos::audit::AuditStore(&self.pool)
    }

    pub async fn ping(&self) -> Result<()> {
        match &self.pool {
            DbPool::Postgres(pg) => {
                sqlx::query("SELECT 1")
                    .execute(pg)
                    .await
                    .map_err(|e| NeoHubError::Database(e.to_string()))?;
            }
            DbPool::Sqlite(sq) => {
                sqlx::query("SELECT 1")
                    .execute(&sq.reader)
                    .await
                    .map_err(|e| NeoHubError::Database(e.to_string()))?;
            }
        }
        Ok(())
    }
}
