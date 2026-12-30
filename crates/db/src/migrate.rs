use neohub_types::{NeoHubError, Result};
use sqlx::{PgPool, SqlitePool};

static PG_MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/postgres");
static SQLITE_MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/sqlite");

pub async fn run_postgres(pool: &PgPool) -> Result<()> {
    PG_MIGRATOR
        .run(pool)
        .await
        .map_err(|e| NeoHubError::Database(format!("postgres migration failed: {e}")))
}

pub async fn run_sqlite(pool: &SqlitePool) -> Result<()> {
    SQLITE_MIGRATOR
        .run(pool)
        .await
        .map_err(|e| NeoHubError::Database(format!("sqlite migration failed: {e}")))
}
