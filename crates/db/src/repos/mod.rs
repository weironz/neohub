pub mod audit;
pub mod auth;
pub mod blobs;
pub mod projects;
pub mod repositories;
pub mod sync_jobs;
pub mod sync_policies;
pub mod upstreams;

use chrono::{DateTime, Utc};
use neohub_types::{parse_ts_utc, NeoHubError};
use std::str::FromStr;
use uuid::Uuid;

pub(crate) fn db_err(e: sqlx::Error) -> NeoHubError {
    NeoHubError::Database(e.to_string())
}

pub(crate) fn parse_uuid(s: &str) -> Result<Uuid, NeoHubError> {
    Uuid::from_str(s).map_err(|e| NeoHubError::Database(format!("invalid uuid '{s}': {e}")))
}

pub(crate) fn parse_ts(s: &str) -> Result<DateTime<Utc>, NeoHubError> {
    parse_ts_utc(s).ok_or_else(|| NeoHubError::Database(format!("invalid timestamp '{s}'")))
}

pub(crate) fn parse_opt_ts(s: Option<String>) -> Option<DateTime<Utc>> {
    s.as_deref().and_then(parse_ts_utc)
}
