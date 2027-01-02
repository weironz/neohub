//! Remote sync policy REST API, declarative executor, and background scheduler.
//!
//! Routes (all require an admin bearer token or an admin browser session):
//! - `GET    /api/v1/admin/sync-policies`
//! - `POST   /api/v1/admin/sync-policies`
//! - `GET    /api/v1/admin/sync-policies/{id}`
//! - `PUT    /api/v1/admin/sync-policies/{id}`
//! - `DELETE /api/v1/admin/sync-policies/{id}`
//! - `PUT    /api/v1/admin/sync-policies/{id}/switch`
//! - `POST   /api/v1/admin/sync-policies/{id}/run`
//!
//! Integration hook (added by the lead in `crates/app/src/server.rs`):
//! `let _scheduler = crate::sync_policy_api::spawn_scheduler(state.clone());`

use std::collections::HashMap;
use std::str::FromStr;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Datelike, Timelike, Utc};
use neohub_db::repos::sync_policies::SyncPolicyInput;
use neohub_hf_api::{hf_error_response, HfAppState};
use neohub_types::{
    JobType, NeoHubError, RepoKind, Repository, SyncJobPayload, SyncPolicy, SyncPolicyType,
    SyncTriggerType,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api_auth::require_admin_or_session;

/// Priority assigned to sync jobs enqueued by a sync policy.
const POLICY_JOB_PRIORITY: i32 = 50;
/// Maximum number of local repositories scanned when a policy matches by filter.
const REPO_SCAN_LIMIT: i64 = 500;
const REMOTE_CATALOG_LIMIT: usize = 1000;

pub(crate) fn routes() -> Router<HfAppState> {
    Router::new()
        .route(
            "/api/v1/admin/sync-policies",
            get(handle_list).post(handle_create),
        )
        .route(
            "/api/v1/admin/sync-policies/{id}",
            get(handle_get).put(handle_update).delete(handle_delete),
        )
        .route(
            "/api/v1/admin/sync-policies/{id}/switch",
            put(handle_switch),
        )
        .route("/api/v1/admin/sync-policies/{id}/run", post(handle_run))
}

// ─────────────────────────── DTOs ───────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncPolicyDto {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub policy_type: String,
    pub trigger_type: String,
    pub cron_expr: Option<String>,
    pub source_registry_id: Option<String>,
    pub source_registry_name: Option<String>,
    pub target_project_name: Option<String>,
    pub target_registry_id: Option<String>,
    pub target_registry_name: Option<String>,
    pub resource_name: Option<String>,
    pub resource_types: Vec<String>,
    pub bandwidth_kbps: i64,
    pub is_overwrite: bool,
    pub is_disabled: bool,
    pub last_run_at: Option<String>,
    pub last_status: Option<String>,
    pub last_message: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Request body shared by create (`POST`) and full update (`PUT /{id}`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncPolicyUpsertBody {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub policy_type: String,
    #[serde(default)]
    pub trigger_type: String,
    #[serde(default)]
    pub cron_expr: Option<String>,
    #[serde(default)]
    pub source_registry_id: Option<String>,
    #[serde(default)]
    pub target_project_name: Option<String>,
    #[serde(default)]
    pub target_registry_id: Option<String>,
    #[serde(default)]
    pub resource_name: Option<String>,
    #[serde(default)]
    pub resource_types: Option<Vec<String>>,
    #[serde(default)]
    pub bandwidth_kbps: Option<i64>,
    #[serde(default)]
    pub is_overwrite: Option<bool>,
    #[serde(default)]
    pub is_disabled: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SwitchPolicyBody {
    #[serde(default)]
    pub is_disabled: bool,
}

// ─────────────────────────── pure helpers ───────────────────────────

fn ts_iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Map a stored policy to its API DTO, resolving registry ids to names.
pub(crate) fn policy_to_dto(p: &SyncPolicy, names: &HashMap<Uuid, String>) -> SyncPolicyDto {
    SyncPolicyDto {
        id: p.id.to_string(),
        name: p.name.clone(),
        description: p.description.clone(),
        policy_type: p.policy_type.as_str().to_string(),
        trigger_type: p.trigger_type.as_str().to_string(),
        cron_expr: p.cron_expr.clone(),
        source_registry_id: p.source_registry_id.map(|u| u.to_string()),
        source_registry_name: p.source_registry_id.and_then(|u| names.get(&u).cloned()),
        target_project_name: p.target_project_name.clone(),
        target_registry_id: p.target_registry_id.map(|u| u.to_string()),
        target_registry_name: p.target_registry_id.and_then(|u| names.get(&u).cloned()),
        resource_name: p.resource_name.clone(),
        resource_types: p.resource_types.clone(),
        bandwidth_kbps: p.bandwidth_kbps,
        is_overwrite: p.is_overwrite,
        is_disabled: p.is_disabled,
        last_run_at: p.last_run_at.map(ts_iso),
        last_status: p.last_status.clone(),
        last_message: p.last_message.clone(),
        created_at: ts_iso(p.created_at),
        updated_at: ts_iso(p.updated_at),
    }
}

/// Normalize requested resource types to the deduplicated `model`/`dataset` subset.
pub(crate) fn normalize_resource_types(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in raw {
        let v = match item.trim().to_ascii_lowercase().as_str() {
            "model" | "models" => "model",
            "dataset" | "datasets" => "dataset",
            _ => continue,
        };
        if !out.iter().any(|x| x == v) {
            out.push(v.to_string());
        }
    }
    out
}

/// Map stored resource type strings to [`RepoKind`] values (invalid entries ignored).
pub(crate) fn resource_types_to_kinds(types: &[String]) -> Vec<RepoKind> {
    let mut out: Vec<RepoKind> = Vec::new();
    for ty in types {
        let k = match ty.trim().to_ascii_lowercase().as_str() {
            "model" | "models" => RepoKind::Model,
            "dataset" | "datasets" => RepoKind::Dataset,
            _ => continue,
        };
        if !out.contains(&k) {
            out.push(k);
        }
    }
    out
}

fn parse_opt_uuid(field: &str, raw: Option<&str>) -> Result<Option<Uuid>, String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    Uuid::parse_str(s)
        .map(Some)
        .map_err(|_| format!("{field} is not a valid UUID"))
}

fn parse_opt_text(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn normalize_resource_name(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && *s != "*")
        .map(str::to_string)
}

/// Validate and normalize a create/update request body.
///
/// `existing` supplies defaults for optional flags on update (`None` for create).
///
/// Rules:
/// - `name`: trimmed, 1..=64 characters.
/// - `description`: trimmed, truncated to 50 characters, empty -> `None`.
/// - `policy_type` / `trigger_type`: required, parsed via `FromStr`.
/// - Pull: `source_registry_id` + `target_project_name` required; `target_registry_id`
///   is cleared (not meaningful for pull).
/// - Push: `target_registry_id` + `target_project_name` required; `source_registry_id`
///   is cleared (push sources from local repositories).
/// - Scheduled triggers require a valid 5-field cron; manual triggers drop `cron_expr`.
/// - `resource_types`: only `model`/`dataset` kept, deduplicated, at least one.
/// - `resource_name`: empty or `*` -> `None` (match everything).
/// - `bandwidth_kbps`: defaults to -1 (unlimited); must be >= -1.
pub(crate) fn validate_policy_body(
    body: &SyncPolicyUpsertBody,
    existing: Option<&SyncPolicy>,
) -> Result<SyncPolicyInput, String> {
    let name = body.name.trim();
    if name.is_empty() {
        return Err("name is required".to_string());
    }
    if name.chars().count() > 64 {
        return Err("name must be at most 64 characters".to_string());
    }

    let description = body
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(50).collect::<String>());

    let pt_raw = body.policy_type.trim();
    if pt_raw.is_empty() {
        return Err("policy_type is required".to_string());
    }
    let policy_type =
        SyncPolicyType::from_str(pt_raw).map_err(|e| format!("invalid policy_type: {e}"))?;

    let tt_raw = body.trigger_type.trim();
    if tt_raw.is_empty() {
        return Err("trigger_type is required".to_string());
    }
    let trigger_type =
        SyncTriggerType::from_str(tt_raw).map_err(|e| format!("invalid trigger_type: {e}"))?;

    let cron_expr = match trigger_type {
        SyncTriggerType::Scheduled => {
            let raw = body.cron_expr.as_deref().unwrap_or("").trim();
            if raw.is_empty() {
                return Err("cron_expr is required for scheduled triggers".to_string());
            }
            validate_cron(raw).map_err(|e| format!("invalid cron_expr: {e}"))?;
            Some(raw.split_whitespace().collect::<Vec<_>>().join(" "))
        }
        SyncTriggerType::Manual => None,
    };

    let resource_types = normalize_resource_types(body.resource_types.as_deref().unwrap_or(&[]));
    if resource_types.is_empty() {
        return Err("resource_types must include at least one of model/dataset".to_string());
    }

    let bandwidth_kbps = body.bandwidth_kbps.unwrap_or(-1);
    if bandwidth_kbps < -1 {
        return Err("bandwidth_kbps must be >= -1 (-1 means unlimited)".to_string());
    }

    let src = parse_opt_uuid("source_registry_id", body.source_registry_id.as_deref())?;
    let tgt = parse_opt_uuid("target_registry_id", body.target_registry_id.as_deref())?;
    let target_project_name = parse_opt_text(body.target_project_name.as_deref());

    let (source_registry_id, target_project_name, target_registry_id) = match policy_type {
        SyncPolicyType::Pull => {
            let src =
                src.ok_or_else(|| "source_registry_id is required for pull policies".to_string())?;
            let tpn = target_project_name
                .ok_or_else(|| "target_project_name is required for pull policies".to_string())?;
            (Some(src), Some(tpn), None)
        }
        SyncPolicyType::Push => {
            let tgt =
                tgt.ok_or_else(|| "target_registry_id is required for push policies".to_string())?;
            let tpn = target_project_name
                .ok_or_else(|| "target_project_name is required for push policies".to_string())?;
            (None, Some(tpn), Some(tgt))
        }
    };

    let is_overwrite = body
        .is_overwrite
        .unwrap_or_else(|| existing.map(|p| p.is_overwrite).unwrap_or(false));
    let is_disabled = body
        .is_disabled
        .unwrap_or_else(|| existing.map(|p| p.is_disabled).unwrap_or(false));

    Ok(SyncPolicyInput {
        name: name.to_string(),
        description,
        policy_type,
        trigger_type,
        cron_expr,
        source_registry_id,
        target_project_name,
        target_registry_id,
        resource_name: normalize_resource_name(body.resource_name.as_deref()),
        resource_types,
        bandwidth_kbps,
        is_overwrite,
        is_disabled,
    })
}

// ─────────────────────────── cron ───────────────────────────

const CRON_FIELD_NAMES: [&str; 5] = ["minute", "hour", "day", "month", "weekday"];
const CRON_FIELD_RANGES: [(u32, u32); 5] = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 7)];

fn parse_cron_num(s: &str, min: u32, max: u32) -> Result<u32, String> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid value '{s}'"));
    }
    let v: u32 = s.parse().map_err(|_| format!("invalid value '{s}'"))?;
    if v < min || v > max {
        return Err(format!("value {v} out of range {min}-{max}"));
    }
    Ok(v)
}

fn validate_cron_field(field: &str, min: u32, max: u32) -> Result<(), String> {
    if field.is_empty() {
        return Err("empty field".to_string());
    }
    for part in field.split(',') {
        if part.is_empty() {
            return Err("empty list item".to_string());
        }
        let (base, step) = match part.split_once('/') {
            Some((b, s)) => {
                if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
                    return Err(format!("invalid step '{s}'"));
                }
                let step: u32 = s.parse().map_err(|_| format!("invalid step '{s}'"))?;
                if step == 0 {
                    return Err("step must be >= 1".to_string());
                }
                (b, Some(step))
            }
            None => (part, None),
        };
        if base == "*" {
            continue;
        }
        if let Some((a, b)) = base.split_once('-') {
            let a = parse_cron_num(a, min, max)?;
            let b = parse_cron_num(b, min, max)?;
            if a > b {
                return Err(format!("range start {a} is greater than end {b}"));
            }
        } else {
            let _ = parse_cron_num(base, min, max)?;
            let _ = step;
        }
    }
    Ok(())
}

/// Validate a standard 5-field cron expression (minute hour day month weekday).
///
/// Each field supports `*`, single numbers, `*/n`, `a-b`, `a-b/n`, `n/m` and
/// comma-separated lists. Ranges: minute 0-59, hour 0-23, day 1-31, month 1-12,
/// weekday 0-7 (0 and 7 both mean Sunday).
pub(crate) fn validate_cron(expr: &str) -> Result<(), String> {
    let fields: Vec<&str> = expr.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(format!(
            "expected exactly 5 fields (minute hour day month weekday), got {}",
            fields.len()
        ));
    }
    for (i, field) in fields.iter().enumerate() {
        let (min, max) = CRON_FIELD_RANGES[i];
        validate_cron_field(field, min, max)
            .map_err(|e| format!("{} field '{field}': {e}", CRON_FIELD_NAMES[i]))?;
    }
    Ok(())
}

#[allow(dead_code)]
fn cron_field_matches(field: &str, value: u32, min: u32, max: u32) -> bool {
    for part in field.split(',') {
        let (base, step, has_step) = match part.split_once('/') {
            Some((b, s)) => match s.parse::<u32>() {
                Ok(step) if step > 0 => (b, step, true),
                _ => continue,
            },
            None => (part, 1u32, false),
        };
        let (lo, hi) = if base == "*" {
            (min, max)
        } else if let Some((a, b)) = base.split_once('-') {
            match (a.parse::<u32>(), b.parse::<u32>()) {
                (Ok(a), Ok(b)) if a <= b => (a, b),
                _ => continue,
            }
        } else if let Ok(v) = base.parse::<u32>() {
            if has_step {
                (v, max)
            } else {
                (v, v)
            }
        } else {
            continue;
        };
        if value >= lo && value <= hi && (value - lo).is_multiple_of(step) {
            return true;
        }
    }
    false
}

#[allow(dead_code)]
fn cron_weekday_matches(field: &str, weekday: u32) -> bool {
    let wd = weekday % 7; // 0 = Sunday
    if cron_field_matches(field, wd, 0, 7) {
        return true;
    }
    // 7 is an alias for Sunday.
    wd == 0 && cron_field_matches(field, 7, 0, 7)
}

/// Test whether `expr` matches the given UTC wall-clock time.
///
/// `weekday` follows `chrono` numbering where 0 = Sunday. All five fields must
/// match (day-of-month and day-of-week are ANDed rather than ORed).
#[allow(dead_code)]
pub(crate) fn cron_matches(
    expr: &str,
    month: u32,
    day: u32,
    weekday: u32,
    hour: u32,
    minute: u32,
) -> bool {
    let fields: Vec<&str> = expr.split_whitespace().collect();
    if fields.len() != 5 {
        return false;
    }
    cron_field_matches(fields[0], minute, 0, 59)
        && cron_field_matches(fields[1], hour, 0, 23)
        && cron_field_matches(fields[2], day, 1, 31)
        && cron_field_matches(fields[3], month, 1, 12)
        && cron_weekday_matches(fields[4], weekday)
}

/// Whether a scheduled, enabled policy is due at `now` and has not already run
/// during the current UTC minute.
#[allow(dead_code)]
pub(crate) fn policy_due(p: &SyncPolicy, now: DateTime<Utc>) -> bool {
    if p.is_disabled || p.trigger_type != SyncTriggerType::Scheduled {
        return false;
    }
    let Some(expr) = p.cron_expr.as_deref() else {
        return false;
    };
    if !cron_matches(
        expr,
        now.month(),
        now.day(),
        now.weekday().num_days_from_sunday(),
        now.hour(),
        now.minute(),
    ) {
        return false;
    }
    let minute_start = now
        .with_second(0)
        .and_then(|t| t.with_nanosecond(0))
        .unwrap_or(now);
    match p.last_run_at {
        Some(last) => last < minute_start,
        None => true,
    }
}

// ─────────────────────────── resource filter ───────────────────────────

/// Simple glob matcher supporting `*` (any sequence) and `?` (single character).
pub(crate) fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = text.chars().collect();
    let (mut pi, mut si) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_si = 0usize;

    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_si = si;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_si += 1;
            si = star_si;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub(crate) fn has_glob_wildcard(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?')
}

/// If `resource_name` is an exact `namespace/repo` (single slash, no wildcard),
/// return the two parts.
pub(crate) fn parse_exact_resource(resource_name: &str) -> Option<(&str, &str)> {
    let trimmed = resource_name.trim();
    if has_glob_wildcard(trimmed) {
        return None;
    }
    let mut parts = trimmed.split('/');
    let ns = parts.next()?;
    let repo = parts.next()?;
    if parts.next().is_some() || ns.is_empty() || repo.is_empty() {
        return None;
    }
    Some((ns, repo))
}

/// Match a repository against the stored `resource_name` filter.
///
/// `None` (or empty / `*`) matches everything; otherwise the glob is tested
/// against both `{project_name}/{repo_name}` and the bare `{repo_name}`.
pub(crate) fn resource_matches(pattern: Option<&str>, project: &str, repo: &str) -> bool {
    let Some(p) = pattern
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "*")
    else {
        return true;
    };
    let full = format!("{project}/{repo}");
    glob_match(p, &full) || glob_match(p, repo)
}

// ─────────────────────────── executor ───────────────────────────

#[allow(clippy::too_many_arguments)]
fn enqueue_job_payload(
    project: &str,
    repo: &str,
    kind: RepoKind,
    source_upstream: Option<String>,
    target_upstream: Option<String>,
    target_project: &str,
    bandwidth_kbps: i64,
    is_overwrite: bool,
) -> SyncJobPayload {
    SyncJobPayload {
        namespace: Some(project.to_string()),
        repo: Some(repo.to_string()),
        repo_type: Some(kind),
        source_upstream,
        target_upstream,
        pin: false,
        target_project: (!target_project.is_empty()).then(|| target_project.to_string()),
        bandwidth_kbps: Some(bandwidth_kbps),
        is_overwrite: Some(is_overwrite),
        ..Default::default()
    }
}

fn append_policy_behavior_notes(policy: &SyncPolicy, notes: &mut Vec<String>) {
    if policy.bandwidth_kbps > 0 {
        notes.push(format!(
            "Bandwidth limit {} Kbps is enforced by the sync worker.",
            policy.bandwidth_kbps
        ));
    }
    if policy.is_overwrite {
        notes.push("Overwrite enabled: existing destination revisions will be updated.".into());
    } else {
        notes.push(
            "Overwrite disabled: existing destination revisions will be skipped.".to_string(),
        );
    }
}

async fn enqueue_replicate(
    state: &HfAppState,
    job_type: JobType,
    repository_id: Option<Uuid>,
    payload: &SyncJobPayload,
) -> Result<Uuid, NeoHubError> {
    let job = state
        .db
        .sync_jobs()
        .create(job_type, repository_id, None, payload, POLICY_JOB_PRIORITY)
        .await?;
    Ok(job.id)
}

fn filter_repositories<'a>(
    repos: &'a [Repository],
    kinds: &[RepoKind],
    resource_name: Option<&str>,
) -> Vec<&'a Repository> {
    repos
        .iter()
        .filter(|r| kinds.contains(&r.repo_type))
        .filter(|r| resource_matches(resource_name, &r.project_name, &r.name))
        .collect()
}

/// Execute a policy once: enqueue the matching replicate jobs and return
/// `(job ids, human readable message)`.
///
/// Execution semantics:
/// - `pull` exact `ns/repo` enqueues one job; glob or `None` queries the remote
///   registry catalog (`/api/{models|datasets}`) and filters by `resource_name`.
///   If remote catalog listing fails entirely, falls back to matching local
///   repositories and says so in the message.
/// - `push` enumerates matching local repositories and pushes them to the target
///   registry (push always sources from local storage).
/// - `target_project_name` sets the local destination project on pull and the
///   remote destination organization on push.
/// - `bandwidth_kbps` (when > 0) and `is_overwrite` are passed into each job
///   payload and enforced by `run_replicate_pull` / `run_replicate_push`.
pub(crate) async fn execute_policy(
    state: &HfAppState,
    policy: &SyncPolicy,
) -> Result<(Vec<Uuid>, String), NeoHubError> {
    let kinds = resource_types_to_kinds(&policy.resource_types);
    if kinds.is_empty() {
        return Err(NeoHubError::BadRequest(
            "policy has no valid resource types (expected model and/or dataset)".into(),
        ));
    }

    let mut jobs: Vec<Uuid> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let resource_name = policy
        .resource_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match policy.policy_type {
        SyncPolicyType::Pull => {
            let src_id = policy.source_registry_id.ok_or_else(|| {
                NeoHubError::BadRequest("pull policy is missing source_registry_id".into())
            })?;
            let upstream = state
                .db
                .upstreams()
                .get_by_id(src_id)
                .await?
                .ok_or_else(|| {
                    NeoHubError::NotFound(format!("source registry {src_id} not found"))
                })?;
            let target_project = policy
                .target_project_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    NeoHubError::BadRequest("pull policy is missing target_project_name".into())
                })?;

            if let Some((ns, repo)) = resource_name.and_then(parse_exact_resource) {
                let kind = kinds[0];
                let payload = enqueue_job_payload(
                    ns,
                    repo,
                    kind,
                    Some(upstream.name.clone()),
                    None,
                    target_project,
                    policy.bandwidth_kbps,
                    policy.is_overwrite,
                );
                let job_id =
                    enqueue_replicate(state, JobType::ReplicatePull, None, &payload).await?;
                jobs.push(job_id);
                notes.push(format!(
                    "Enqueued replicate_pull job for {ns}/{repo} -> {target_project}/{repo} ({}) from registry '{}'.",
                    kind.as_db_str(),
                    upstream.name
                ));
            } else {
                // Enumerate remote catalog for non-exact resource filters.
                let mut remote_targets: Vec<(String, String, RepoKind)> = Vec::new();
                let mut seen = std::collections::HashSet::new();
                let mut remote_errors: Vec<String> = Vec::new();
                for kind in &kinds {
                    match state
                        .upstream
                        .list_repos(&upstream, *kind, None, REMOTE_CATALOG_LIMIT)
                        .await
                    {
                        Ok((ids, truncated)) => {
                            if truncated {
                                notes.push(format!(
                                    "Remote {} catalog exceeded {REMOTE_CATALOG_LIMIT} entries; matched the first {REMOTE_CATALOG_LIMIT}.",
                                    kind.as_db_str()
                                ));
                            }
                            for full_id in ids {
                                if let Some((ns, repo)) = full_id.split_once('/') {
                                    if !ns.is_empty()
                                        && !repo.is_empty()
                                        && resource_matches(resource_name, ns, repo)
                                        && seen.insert((*kind, ns.to_string(), repo.to_string()))
                                    {
                                        remote_targets.push((
                                            ns.to_string(),
                                            repo.to_string(),
                                            *kind,
                                        ));
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            remote_errors.push(format!("{}: {e}", kind.as_db_str()));
                        }
                    }
                }

                if remote_errors.is_empty() {
                    for (ns, repo, kind) in &remote_targets {
                        let payload = enqueue_job_payload(
                            ns,
                            repo,
                            *kind,
                            Some(upstream.name.clone()),
                            None,
                            target_project,
                            policy.bandwidth_kbps,
                            policy.is_overwrite,
                        );
                        let job_id =
                            enqueue_replicate(state, JobType::ReplicatePull, None, &payload)
                                .await?;
                        jobs.push(job_id);
                    }
                    if remote_targets.is_empty() {
                        notes.push(format!(
                            "No remote repositories in registry '{}' matched the resource filter; nothing to pull.",
                            upstream.name
                        ));
                    } else {
                        notes.push(format!(
                            "Enqueued {} replicate_pull job(s) into project '{target_project}' from remote catalog of registry '{}'.",
                            jobs.len(),
                            upstream.name
                        ));
                    }
                } else {
                    // Remote catalog unreachable/unsupported: fall back to local matches.
                    notes.push(format!(
                        "warning: remote catalog listing failed ({}); fell back to enumerating local repositories.",
                        remote_errors.join("; ")
                    ));
                    let repos = state.db.repos().list(None, None, REPO_SCAN_LIMIT).await?;
                    let matched = filter_repositories(&repos, &kinds, resource_name);
                    for repo in &matched {
                        let payload = enqueue_job_payload(
                            &repo.project_name,
                            &repo.name,
                            repo.repo_type,
                            Some(upstream.name.clone()),
                            None,
                            target_project,
                            policy.bandwidth_kbps,
                            policy.is_overwrite,
                        );
                        let job_id = enqueue_replicate(
                            state,
                            JobType::ReplicatePull,
                            Some(repo.id),
                            &payload,
                        )
                        .await?;
                        jobs.push(job_id);
                    }
                    if matched.is_empty() {
                        notes.push(format!(
                            "No local repositories matched the resource filter for registry '{}'.",
                            upstream.name
                        ));
                    } else {
                        notes.push(format!(
                            "Enqueued {} fallback replicate_pull job(s).",
                            matched.len()
                        ));
                    }
                }
            }
        }
        SyncPolicyType::Push => {
            let tgt_id = policy.target_registry_id.ok_or_else(|| {
                NeoHubError::BadRequest("push policy is missing target_registry_id".into())
            })?;
            let upstream = state
                .db
                .upstreams()
                .get_by_id(tgt_id)
                .await?
                .ok_or_else(|| {
                    NeoHubError::NotFound(format!("target registry {tgt_id} not found"))
                })?;
            let target_project = policy
                .target_project_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    NeoHubError::BadRequest("push policy is missing target_project_name".into())
                })?;

            let repos = state.db.repos().list(None, None, REPO_SCAN_LIMIT).await?;
            let matched = filter_repositories(&repos, &kinds, resource_name);
            for repo in &matched {
                let payload = enqueue_job_payload(
                    &repo.project_name,
                    &repo.name,
                    repo.repo_type,
                    None,
                    Some(upstream.name.clone()),
                    target_project,
                    policy.bandwidth_kbps,
                    policy.is_overwrite,
                );
                let job_id =
                    enqueue_replicate(state, JobType::ReplicatePush, Some(repo.id), &payload)
                        .await?;
                jobs.push(job_id);
            }
            if matched.is_empty() {
                notes.push(format!(
                    "No local repositories matched the resource filter; nothing to push to registry '{}'.",
                    upstream.name
                ));
            } else {
                notes.push(format!(
                    "Enqueued {} replicate_push job(s) to organization '{target_project}' on registry '{}'.",
                    matched.len(),
                    upstream.name
                ));
            }
        }
    }

    append_policy_behavior_notes(policy, &mut notes);

    Ok((jobs, notes.join(" ")))
}

// ─────────────────────────── scheduler ───────────────────────────

/// Run one scheduler pass; returns the number of policies executed.
pub(crate) async fn scheduler_tick(state: &HfAppState) -> Result<usize, NeoHubError> {
    let now = Utc::now();
    let policies = state.db.sync_policies().list_scheduled_enabled().await?;
    let mut executed = 0usize;

    for policy in policies {
        if !policy_due(&policy, now) {
            continue;
        }
        executed += 1;
        match execute_policy(state, &policy).await {
            Ok((jobs, message)) => {
                let status = if jobs.is_empty() {
                    "skipped"
                } else {
                    "succeeded"
                };
                let summary = format!("scheduled: {message}");
                if let Err(e) = state
                    .db
                    .sync_policies()
                    .record_run(policy.id, status, &summary)
                    .await
                {
                    tracing::warn!(policy = %policy.name, error = %e, "failed to record scheduled sync policy run");
                }
            }
            Err(e) => {
                tracing::warn!(policy = %policy.name, error = %e, "scheduled sync policy execution failed");
                let _ = state
                    .db
                    .sync_policies()
                    .record_run(policy.id, "failed", &e.to_string())
                    .await;
            }
        }
    }

    Ok(executed)
}

/// Spawn the background sync policy scheduler (30 second tick).
///
/// Integration: call once from `crates/app/src/server.rs` at startup:
/// `let _scheduler = crate::sync_policy_api::spawn_scheduler(state.clone());`
pub(crate) fn spawn_scheduler(state: HfAppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if let Err(e) = scheduler_tick(&state).await {
                tracing::warn!(error = %e, "sync policy scheduler tick failed");
            }
        }
    })
}

// ─────────────────────────── HTTP handlers ───────────────────────────

fn bad_request(msg: impl Into<String>) -> Response {
    hf_error_response(NeoHubError::BadRequest(msg.into()))
}

fn not_found(id: Uuid) -> Response {
    hf_error_response(NeoHubError::NotFound(format!("sync policy {id} not found")))
}

fn parse_path_id(raw: &str) -> Result<Uuid, Response> {
    Uuid::parse_str(raw.trim()).map_err(|_| bad_request(format!("invalid sync policy id '{raw}'")))
}

async fn load_registry_names(state: &HfAppState) -> Result<HashMap<Uuid, String>, NeoHubError> {
    let mut map = HashMap::new();
    for u in state.db.upstreams().list_all().await? {
        map.insert(u.id, u.name);
    }
    Ok(map)
}

async fn check_registry_refs(
    state: &HfAppState,
    input: &SyncPolicyInput,
) -> Result<(), NeoHubError> {
    if let Some(src) = input.source_registry_id {
        if state.db.upstreams().get_by_id(src).await?.is_none() {
            return Err(NeoHubError::BadRequest(format!(
                "source registry {src} not found (create it in registry management first)"
            )));
        }
    }
    if let Some(tgt) = input.target_registry_id {
        if state.db.upstreams().get_by_id(tgt).await?.is_none() {
            return Err(NeoHubError::BadRequest(format!(
                "target registry {tgt} not found (create it in registry management first)"
            )));
        }
    }
    Ok(())
}

async fn handle_list(State(state): State<HfAppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = require_admin_or_session(&state, &headers).await {
        return resp;
    }
    let names = match load_registry_names(&state).await {
        Ok(n) => n,
        Err(e) => return hf_error_response(e),
    };
    match state.db.sync_policies().list_all().await {
        Ok(policies) => Json(
            policies
                .iter()
                .map(|p| policy_to_dto(p, &names))
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_get(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = require_admin_or_session(&state, &headers).await {
        return resp;
    }
    let id = match parse_path_id(&id) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let policy = match state.db.sync_policies().get(id).await {
        Ok(Some(p)) => p,
        Ok(None) => return not_found(id),
        Err(e) => return hf_error_response(e),
    };
    let names = load_registry_names(&state).await.unwrap_or_default();
    Json(policy_to_dto(&policy, &names)).into_response()
}

async fn handle_create(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Json(body): Json<SyncPolicyUpsertBody>,
) -> Response {
    if let Err(resp) = require_admin_or_session(&state, &headers).await {
        return resp;
    }
    let input = match validate_policy_body(&body, None) {
        Ok(i) => i,
        Err(msg) => return bad_request(msg),
    };
    if let Err(e) = check_registry_refs(&state, &input).await {
        return hf_error_response(e);
    }
    match state.db.sync_policies().get_by_name(&input.name).await {
        Ok(Some(_)) => {
            return hf_error_response(NeoHubError::Conflict(format!(
                "sync policy '{}' already exists",
                input.name
            )))
        }
        Ok(None) => {}
        Err(e) => return hf_error_response(e),
    }
    let created = match state.db.sync_policies().create(&input).await {
        Ok(p) => p,
        Err(e) => return hf_error_response(e),
    };
    let names = load_registry_names(&state).await.unwrap_or_default();
    (StatusCode::CREATED, Json(policy_to_dto(&created, &names))).into_response()
}

async fn handle_update(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<SyncPolicyUpsertBody>,
) -> Response {
    if let Err(resp) = require_admin_or_session(&state, &headers).await {
        return resp;
    }
    let id = match parse_path_id(&id) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let existing = match state.db.sync_policies().get(id).await {
        Ok(Some(p)) => p,
        Ok(None) => return not_found(id),
        Err(e) => return hf_error_response(e),
    };
    let input = match validate_policy_body(&body, Some(&existing)) {
        Ok(i) => i,
        Err(msg) => return bad_request(msg),
    };
    if let Err(e) = check_registry_refs(&state, &input).await {
        return hf_error_response(e);
    }
    match state.db.sync_policies().list_all().await {
        Ok(all) => {
            if all.iter().any(|p| p.id != id && p.name == input.name) {
                return hf_error_response(NeoHubError::Conflict(format!(
                    "sync policy '{}' already exists",
                    input.name
                )));
            }
        }
        Err(e) => return hf_error_response(e),
    }
    match state.db.sync_policies().update(id, &input).await {
        Ok(Some(updated)) => {
            let names = load_registry_names(&state).await.unwrap_or_default();
            Json(policy_to_dto(&updated, &names)).into_response()
        }
        Ok(None) => not_found(id),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_delete(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = require_admin_or_session(&state, &headers).await {
        return resp;
    }
    let id = match parse_path_id(&id) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    match state.db.sync_policies().delete(id).await {
        Ok(true) => Json(serde_json::json!({ "deleted": true })).into_response(),
        Ok(false) => not_found(id),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_switch(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<SwitchPolicyBody>,
) -> Response {
    if let Err(resp) = require_admin_or_session(&state, &headers).await {
        return resp;
    }
    let id = match parse_path_id(&id) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    match state
        .db
        .sync_policies()
        .set_disabled(id, body.is_disabled)
        .await
    {
        Ok(Some(updated)) => {
            let names = load_registry_names(&state).await.unwrap_or_default();
            Json(policy_to_dto(&updated, &names)).into_response()
        }
        Ok(None) => not_found(id),
        Err(e) => hf_error_response(e),
    }
}

async fn handle_run(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = require_admin_or_session(&state, &headers).await {
        return resp;
    }
    let id = match parse_path_id(&id) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let policy = match state.db.sync_policies().get(id).await {
        Ok(Some(p)) => p,
        Ok(None) => return not_found(id),
        Err(e) => return hf_error_response(e),
    };

    match execute_policy(&state, &policy).await {
        Ok((jobs, message)) => {
            let status = if jobs.is_empty() {
                "skipped"
            } else {
                "succeeded"
            };
            if let Err(e) = state
                .db
                .sync_policies()
                .record_run(id, status, &message)
                .await
            {
                tracing::warn!(policy = %policy.name, error = %e, "failed to record sync policy run");
            }
            let job_ids: Vec<String> = jobs.iter().map(|u| u.to_string()).collect();
            Json(serde_json::json!({
                "enqueued": job_ids.len(),
                "jobs": job_ids,
                "message": message,
                "status": status,
            }))
            .into_response()
        }
        Err(e) => {
            let msg = e.to_string();
            let _ = state
                .db
                .sync_policies()
                .record_run(id, "failed", &msg)
                .await;
            hf_error_response(e)
        }
    }
}

// ─────────────────────────── tests ───────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use neohub_db::{AccessTracker, Database};
    use neohub_hf_api::HfAppState;
    use neohub_storage::CasStore;
    use neohub_types::{NeoHubConfig, SyncMode, UpstreamKind};
    use std::sync::Arc;
    use tower::ServiceExt;

    fn body_from(v: serde_json::Value) -> SyncPolicyUpsertBody {
        serde_json::from_value(v).expect("body deserializes")
    }

    fn valid_pull_json() -> serde_json::Value {
        serde_json::json!({
            "name": "my-rule",
            "description": "demo rule",
            "policy_type": "pull",
            "trigger_type": "manual",
            "source_registry_id": "0190f0f0-0000-7000-8000-000000000001",
            "target_project_name": "my-project",
            "resource_name": "deepseek-ai/*",
            "resource_types": ["model", "dataset"],
            "bandwidth_kbps": -1,
            "is_overwrite": false,
            "is_disabled": false
        })
    }

    // ---------- cron validation ----------

    #[test]
    fn cron_validation_accepts_standard_expressions() {
        for expr in [
            "* * * * *",
            "23 16 * * *",
            "*/5 * * * *",
            "0 0 1 1 *",
            "0,15,30,45 9-17 * * 1-5",
            "0 0 * * 7",
            "10-20/5 3 * * 0",
            "5/15 * * * *",
            "  23   16 *  *  *  ",
        ] {
            assert!(validate_cron(expr).is_ok(), "should accept: {expr}");
        }
    }

    #[test]
    fn cron_validation_rejects_bad_expressions() {
        for expr in [
            "",
            "* * * *",
            "* * * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * 32 * *",
            "* * * 0 *",
            "* * * 13 *",
            "* * * * 8",
            "*/0 * * * *",
            "*/x * * * *",
            "5-1 * * * *",
            "1,,2 * * * *",
            "abc * * * *",
            "1- * * * *",
            "-5 * * * *",
            "1/a * * * *",
        ] {
            assert!(
                validate_cron(expr).is_err(),
                "should reject: {expr:?} -> {:?}",
                validate_cron(expr)
            );
        }
    }

    // ---------- cron matching ----------

    #[test]
    fn cron_matching_basic_fields() {
        // 23 16 * * * -> 16:23 any day
        assert!(cron_matches("23 16 * * *", 6, 15, 1, 16, 23));
        assert!(!cron_matches("23 16 * * *", 6, 15, 1, 16, 24));
        assert!(!cron_matches("23 16 * * *", 6, 15, 1, 15, 23));
        // every minute
        assert!(cron_matches("* * * * *", 1, 1, 0, 0, 0));
        assert!(cron_matches("* * * * *", 12, 31, 6, 23, 59));
    }

    #[test]
    fn cron_matching_lists_ranges_steps() {
        assert!(cron_matches("0,15,30,45 * * * *", 1, 1, 1, 0, 45));
        assert!(!cron_matches("0,15,30,45 * * * *", 1, 1, 1, 0, 20));

        assert!(cron_matches("*/15 * * * *", 1, 1, 1, 0, 0));
        assert!(cron_matches("*/15 * * * *", 1, 1, 1, 0, 45));
        assert!(!cron_matches("*/15 * * * *", 1, 1, 1, 0, 10));

        assert!(cron_matches("* 9-17 * * *", 1, 1, 1, 9, 0));
        assert!(cron_matches("* 9-17 * * *", 1, 1, 1, 17, 0));
        assert!(!cron_matches("* 9-17 * * *", 1, 1, 1, 18, 0));

        assert!(cron_matches("10-20/5 * * * *", 1, 1, 1, 0, 10));
        assert!(cron_matches("10-20/5 * * * *", 1, 1, 1, 0, 15));
        assert!(cron_matches("10-20/5 * * * *", 1, 1, 1, 0, 20));
        assert!(!cron_matches("10-20/5 * * * *", 1, 1, 1, 0, 12));

        assert!(cron_matches("0 0 1 6 *", 6, 1, 1, 0, 0));
        assert!(!cron_matches("0 0 1 6 *", 7, 1, 1, 0, 0));
    }

    #[test]
    fn cron_matching_weekday_sunday_alias() {
        // Sunday = 0 and 7
        assert!(cron_matches("0 0 * * 0", 6, 1, 0, 0, 0));
        assert!(cron_matches("0 0 * * 7", 6, 1, 0, 0, 0));
        assert!(!cron_matches("0 0 * * 0", 6, 1, 1, 0, 0));
        assert!(!cron_matches("0 0 * * 7", 6, 1, 6, 0, 0));
        assert!(cron_matches("0 0 * * 1-5", 6, 1, 3, 0, 0));
        assert!(!cron_matches("0 0 * * 1-5", 6, 1, 0, 0, 0));

        // malformed expressions never match
        assert!(!cron_matches("bogus", 1, 1, 1, 0, 0));
    }

    fn policy_for_due() -> SyncPolicy {
        let now = Utc::now();
        SyncPolicy {
            id: Uuid::now_v7(),
            name: "due".into(),
            description: None,
            policy_type: SyncPolicyType::Pull,
            trigger_type: SyncTriggerType::Scheduled,
            cron_expr: Some("23 16 * * *".into()),
            source_registry_id: None,
            target_project_name: Some("p".into()),
            target_registry_id: None,
            resource_name: None,
            resource_types: vec!["model".into()],
            bandwidth_kbps: -1,
            is_overwrite: false,
            is_disabled: false,
            last_run_at: None,
            last_status: None,
            last_message: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn policy_due_guard_prevents_double_run_in_same_minute() {
        let at = DateTime::parse_from_rfc3339("2026-06-15T16:23:05Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut p = policy_for_due();
        assert!(policy_due(&p, at));

        // Ran earlier in the same minute -> not due again.
        p.last_run_at = Some(
            DateTime::parse_from_rfc3339("2026-06-15T16:23:01Z")
                .unwrap()
                .with_timezone(&Utc),
        );
        assert!(!policy_due(&p, at));

        // Ran in a previous minute -> due again.
        p.last_run_at = Some(
            DateTime::parse_from_rfc3339("2026-06-15T16:22:59Z")
                .unwrap()
                .with_timezone(&Utc),
        );
        assert!(policy_due(&p, at));

        // Manual / disabled / non-matching never due.
        p.last_run_at = None;
        p.is_disabled = true;
        assert!(!policy_due(&p, at));
        p.is_disabled = false;
        p.trigger_type = SyncTriggerType::Manual;
        p.cron_expr = None;
        assert!(!policy_due(&p, at));
        p.trigger_type = SyncTriggerType::Scheduled;
        p.cron_expr = Some("0 0 * * *".into());
        assert!(!policy_due(&p, at));
    }

    // ---------- glob matching ----------

    #[test]
    fn glob_matching_star_and_question_mark() {
        assert!(glob_match("*", "anything"));
        assert!(glob_match("deepseek-ai/*", "deepseek-ai/demo-r1"));
        assert!(!glob_match("deepseek-ai/*", "other/demo-r1"));
        assert!(glob_match("deepseek-ai/demo-?", "deepseek-ai/demo-1"));
        assert!(!glob_match("deepseek-ai/demo-?", "deepseek-ai/demo-12"));
        assert!(glob_match("*-r1", "demo-r1"));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b*c", "aXXbYY"));
        assert!(glob_match("exact/name", "exact/name"));
        assert!(!glob_match("exact/name", "exact/name2"));
        assert!(glob_match("*", ""));
        assert!(glob_match("", ""));
        assert!(!glob_match("", "x"));
    }

    #[test]
    fn exact_resource_parsing() {
        assert_eq!(
            parse_exact_resource("deepseek-ai/demo-r1"),
            Some(("deepseek-ai", "demo-r1"))
        );
        assert_eq!(parse_exact_resource("deepseek-ai/*"), None);
        assert_eq!(parse_exact_resource("deepseek-ai/demo-?"), None);
        assert_eq!(parse_exact_resource("bare-name"), None);
        assert_eq!(parse_exact_resource("a/b/c"), None);
        assert_eq!(parse_exact_resource("/repo"), None);
        assert_eq!(parse_exact_resource("ns/"), None);
    }

    #[test]
    fn resource_filter_matching() {
        // None / "*" matches everything
        assert!(resource_matches(None, "team-a", "demo"));
        assert!(resource_matches(Some(""), "team-a", "demo"));
        assert!(resource_matches(Some("*"), "team-a", "demo"));
        // full ns/name glob
        assert!(resource_matches(Some("team-a/*"), "team-a", "demo"));
        assert!(!resource_matches(Some("team-a/*"), "team-b", "demo"));
        // bare repo name glob
        assert!(resource_matches(Some("demo*"), "team-a", "demo-r1"));
        assert!(resource_matches(Some("*-r1"), "team-a", "demo-r1"));
        // exact ns/name
        assert!(resource_matches(
            Some("team-a/demo-r1"),
            "team-a",
            "demo-r1"
        ));
        assert!(!resource_matches(
            Some("team-a/demo-r1"),
            "team-a",
            "demo-r2"
        ));
    }

    // ---------- body validation ----------

    #[test]
    fn validate_pull_rule_success_and_normalization() {
        let mut v = valid_pull_json();
        v["resource_name"] = serde_json::json!("  *  ");
        v["description"] = serde_json::json!("");
        v["target_registry_id"] = serde_json::json!("0190f0f0-0000-7000-8000-000000000009");
        let body = body_from(v);
        let input = validate_policy_body(&body, None).expect("valid pull");
        assert_eq!(input.name, "my-rule");
        assert_eq!(input.description, None);
        assert_eq!(input.policy_type, SyncPolicyType::Pull);
        assert_eq!(input.trigger_type, SyncTriggerType::Manual);
        assert_eq!(input.cron_expr, None);
        assert_eq!(input.resource_name, None, "* normalized to None");
        assert!(input.source_registry_id.is_some());
        assert_eq!(input.target_registry_id, None, "cleared for pull");
        assert_eq!(input.target_project_name.as_deref(), Some("my-project"));
        assert_eq!(input.resource_types, vec!["model", "dataset"]);
        assert_eq!(input.bandwidth_kbps, -1);
    }

    #[test]
    fn validate_pull_requires_source_and_target_project() {
        let mut v = valid_pull_json();
        v["source_registry_id"] = serde_json::json!("");
        let err = validate_policy_body(&body_from(v), None).unwrap_err();
        assert!(err.contains("source_registry_id"), "err={err}");

        let mut v = valid_pull_json();
        v["target_project_name"] = serde_json::json!("   ");
        let err = validate_policy_body(&body_from(v), None).unwrap_err();
        assert!(err.contains("target_project_name"), "err={err}");

        let mut v = valid_pull_json();
        v["source_registry_id"] = serde_json::json!("not-a-uuid");
        let err = validate_policy_body(&body_from(v), None).unwrap_err();
        assert!(err.contains("UUID"), "err={err}");
    }

    #[test]
    fn validate_push_requires_target_registry_and_project() {
        let base = serde_json::json!({
            "name": "push-rule",
            "policy_type": "push",
            "trigger_type": "manual",
            "target_registry_id": "0190f0f0-0000-7000-8000-000000000002",
            "target_project_name": "remote-proj",
            "resource_types": ["model"],
            "bandwidth_kbps": -1
        });
        let input = validate_policy_body(&body_from(base.clone()), None).expect("valid push");
        assert_eq!(input.policy_type, SyncPolicyType::Push);
        assert!(input.target_registry_id.is_some());
        assert_eq!(input.source_registry_id, None);
        assert_eq!(input.target_project_name.as_deref(), Some("remote-proj"));
        assert_eq!(input.resource_name, None);
        assert!(!input.is_overwrite);
        assert!(!input.is_disabled);

        let mut missing_tgt = base.clone();
        missing_tgt["target_registry_id"] = serde_json::json!(null);
        let err = validate_policy_body(&body_from(missing_tgt), None).unwrap_err();
        assert!(err.contains("target_registry_id"), "err={err}");

        let mut missing_proj = base.clone();
        missing_proj["target_project_name"] = serde_json::json!("");
        let err = validate_policy_body(&body_from(missing_proj), None).unwrap_err();
        assert!(err.contains("target_project_name"), "err={err}");
    }

    #[test]
    fn validate_name_description_and_lengths() {
        let mut v = valid_pull_json();
        v["name"] = serde_json::json!("   ");
        assert!(validate_policy_body(&body_from(v), None).is_err());

        let mut v = valid_pull_json();
        v["name"] = serde_json::json!("x".repeat(65));
        let err = validate_policy_body(&body_from(v), None).unwrap_err();
        assert!(err.contains("64"), "err={err}");

        let mut v = valid_pull_json();
        v["name"] = serde_json::json!("x".repeat(64));
        assert!(validate_policy_body(&body_from(v), None).is_ok());

        // description truncated to 50 chars
        let mut v = valid_pull_json();
        v["description"] = serde_json::json!("d".repeat(80));
        let input = validate_policy_body(&body_from(v), None).unwrap();
        assert_eq!(input.description.unwrap().chars().count(), 50);
    }

    #[test]
    fn validate_resource_types_subset_dedupe_and_nonempty() {
        let mut v = valid_pull_json();
        v["resource_types"] = serde_json::json!(["Dataset", "model", "dataset", "space", "MODEL"]);
        let input = validate_policy_body(&body_from(v), None).unwrap();
        assert_eq!(input.resource_types, vec!["dataset", "model"]);

        let mut v = valid_pull_json();
        v["resource_types"] = serde_json::json!(["space", "unknown"]);
        let err = validate_policy_body(&body_from(v), None).unwrap_err();
        assert!(err.contains("resource_types"), "err={err}");

        let mut v = valid_pull_json();
        v["resource_types"] = serde_json::json!([]);
        assert!(validate_policy_body(&body_from(v), None).is_err());

        let mut v = valid_pull_json();
        v["resource_types"] = serde_json::Value::Null;
        assert!(validate_policy_body(&body_from(v), None).is_err());
    }

    #[test]
    fn validate_bandwidth_and_cron_rules() {
        let mut v = valid_pull_json();
        v["bandwidth_kbps"] = serde_json::json!(-2);
        let err = validate_policy_body(&body_from(v), None).unwrap_err();
        assert!(err.contains("bandwidth_kbps"), "err={err}");

        let mut v = valid_pull_json();
        v["bandwidth_kbps"] = serde_json::json!(-1);
        assert_eq!(
            validate_policy_body(&body_from(v), None)
                .unwrap()
                .bandwidth_kbps,
            -1
        );

        let mut v = valid_pull_json();
        v["bandwidth_kbps"] = serde_json::json!(1024);
        assert_eq!(
            validate_policy_body(&body_from(v), None)
                .unwrap()
                .bandwidth_kbps,
            1024
        );

        // bandwidth missing -> -1
        let mut v = valid_pull_json();
        v.as_object_mut().unwrap().remove("bandwidth_kbps");
        assert_eq!(
            validate_policy_body(&body_from(v), None)
                .unwrap()
                .bandwidth_kbps,
            -1
        );

        // scheduled requires valid cron
        let mut v = valid_pull_json();
        v["trigger_type"] = serde_json::json!("scheduled");
        v["cron_expr"] = serde_json::json!(null);
        let err = validate_policy_body(&body_from(v), None).unwrap_err();
        assert!(err.contains("cron_expr"), "err={err}");

        let mut v = valid_pull_json();
        v["trigger_type"] = serde_json::json!("scheduled");
        v["cron_expr"] = serde_json::json!("not a cron");
        let err = validate_policy_body(&body_from(v), None).unwrap_err();
        assert!(err.contains("cron_expr"), "err={err}");

        let mut v = valid_pull_json();
        v["trigger_type"] = serde_json::json!("scheduled");
        v["cron_expr"] = serde_json::json!("23  16 * * *");
        let input = validate_policy_body(&body_from(v), None).unwrap();
        assert_eq!(input.trigger_type, SyncTriggerType::Scheduled);
        assert_eq!(input.cron_expr.as_deref(), Some("23 16 * * *"));

        // manual drops cron
        let mut v = valid_pull_json();
        v["cron_expr"] = serde_json::json!("23 16 * * *");
        let input = validate_policy_body(&body_from(v), None).unwrap();
        assert_eq!(input.cron_expr, None);

        // invalid types
        let mut v = valid_pull_json();
        v["policy_type"] = serde_json::json!("sync");
        assert!(validate_policy_body(&body_from(v), None).is_err());

        let mut v = valid_pull_json();
        v["trigger_type"] = serde_json::json!("always");
        assert!(validate_policy_body(&body_from(v), None).is_err());
    }

    #[test]
    fn validate_update_uses_existing_flags_as_defaults() {
        let now = Utc::now();
        let existing = SyncPolicy {
            id: Uuid::now_v7(),
            name: "old".into(),
            description: None,
            policy_type: SyncPolicyType::Pull,
            trigger_type: SyncTriggerType::Manual,
            cron_expr: None,
            source_registry_id: None,
            target_project_name: Some("p".into()),
            target_registry_id: None,
            resource_name: None,
            resource_types: vec!["model".into()],
            bandwidth_kbps: -1,
            is_overwrite: true,
            is_disabled: true,
            last_run_at: None,
            last_status: None,
            last_message: None,
            created_at: now,
            updated_at: now,
        };
        let mut v = valid_pull_json();
        v["is_overwrite"] = serde_json::json!(null);
        v["is_disabled"] = serde_json::json!(null);
        let input = validate_policy_body(&body_from(v), Some(&existing)).unwrap();
        assert!(input.is_overwrite, "keeps existing is_overwrite");
        assert!(input.is_disabled, "keeps existing is_disabled");

        let mut v = valid_pull_json();
        v["is_disabled"] = serde_json::json!(false);
        let input = validate_policy_body(&body_from(v), Some(&existing)).unwrap();
        assert!(!input.is_overwrite, "explicit false overrides existing");
        assert!(!input.is_disabled);
    }

    // ---------- DTO mapping ----------

    #[test]
    fn policy_to_dto_maps_fields_and_registry_names() {
        let now = DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
            .unwrap()
            .with_timezone(&Utc);
        let src = Uuid::parse_str("0190f0f0-0000-7000-8000-000000000001").unwrap();
        let tgt = Uuid::parse_str("0190f0f0-0000-7000-8000-000000000002").unwrap();
        let p = SyncPolicy {
            id: Uuid::parse_str("0190f0f0-0000-7000-8000-0000000000aa").unwrap(),
            name: "rule-x".into(),
            description: Some("desc".into()),
            policy_type: SyncPolicyType::Push,
            trigger_type: SyncTriggerType::Scheduled,
            cron_expr: Some("23 16 * * *".into()),
            source_registry_id: None,
            target_project_name: Some("remote-proj".into()),
            target_registry_id: Some(tgt),
            resource_name: Some("team-a/*".into()),
            resource_types: vec!["model".into()],
            bandwidth_kbps: 512,
            is_overwrite: true,
            is_disabled: true,
            last_run_at: Some(now),
            last_status: Some("succeeded".into()),
            last_message: Some("Enqueued 1".into()),
            created_at: now,
            updated_at: now,
        };
        let mut names = HashMap::new();
        names.insert(tgt, "peer-b".to_string());
        names.insert(src, "peer-a".to_string());

        let dto = policy_to_dto(&p, &names);
        assert_eq!(dto.id, "0190f0f0-0000-7000-8000-0000000000aa");
        assert_eq!(dto.policy_type, "push");
        assert_eq!(dto.trigger_type, "scheduled");
        assert_eq!(dto.cron_expr.as_deref(), Some("23 16 * * *"));
        assert_eq!(dto.source_registry_id, None);
        assert_eq!(dto.source_registry_name, None);
        assert_eq!(
            dto.target_registry_id.as_deref(),
            Some("0190f0f0-0000-7000-8000-000000000002")
        );
        assert_eq!(dto.target_registry_name.as_deref(), Some("peer-b"));
        assert_eq!(dto.resource_types, vec!["model"]);
        assert_eq!(dto.bandwidth_kbps, 512);
        assert!(dto.is_overwrite);
        assert!(dto.is_disabled);
        assert_eq!(dto.last_run_at.as_deref(), Some("2026-01-02T03:04:05Z"));
        assert_eq!(dto.created_at, "2026-01-02T03:04:05Z");
        assert_eq!(dto.updated_at, "2026-01-02T03:04:05Z");
        // serializes to JSON with snake_case string fields
        let j = serde_json::to_value(&dto).unwrap();
        assert_eq!(j["policy_type"], "push");
        assert_eq!(j["target_registry_name"], "peer-b");
        assert_eq!(j["resource_types"][0], "model");
    }

    #[test]
    fn resource_type_helpers() {
        assert_eq!(
            resource_types_to_kinds(&["model".into(), "dataset".into(), "space".into()]),
            vec![RepoKind::Model, RepoKind::Dataset]
        );
        assert!(resource_types_to_kinds(&["unknown".into()]).is_empty());
        assert_eq!(normalize_resource_types(&["models".into()]), vec!["model"]);
    }

    // ---------- async REST / executor tests ----------

    async fn test_state() -> (HfAppState, tempfile::TempDir) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut cfg = NeoHubConfig::default();
        cfg.auth.admin_token = Some("nh_admin_secret_test".into());
        cfg.database.url = format!("sqlite://{}/meta.db?mode=rwc", tmp.path().display());
        cfg.storage.backend = "fs".into();
        cfg.storage.fs_root = tmp.path().join("cas").display().to_string();

        let db = Database::connect_and_migrate(&cfg.database.url, 4, 2)
            .await
            .expect("db");
        let cas = CasStore::from_config(&cfg.storage).expect("cas");
        let tracker = AccessTracker::spawn(db.clone(), Duration::from_secs(60));
        let state = HfAppState::new(Arc::new(cfg), db, cas, tracker);
        (state, tmp)
    }

    async fn send(
        state: &HfAppState,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, serde_json::Value) {
        send_raw(state, method, path, body, true).await
    }

    async fn send_raw(
        state: &HfAppState,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
        with_admin_token: bool,
    ) -> (StatusCode, serde_json::Value) {
        let app = routes().with_state(state.clone());
        let mut builder = Request::builder().method(method).uri(path);
        if with_admin_token {
            builder = builder.header("authorization", "Bearer nh_admin_secret_test");
        }
        let req = match body {
            Some(b) => builder
                .header("content-type", "application/json")
                .body(Body::from(b.to_string()))
                .expect("request body"),
            None => builder.body(Body::empty()).expect("request body"),
        };
        let resp = app.oneshot(req).await.expect("response");
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("body bytes");
        let json = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
        };
        (status, json)
    }

    #[tokio::test]
    async fn sync_policy_rest_crud_and_run_pull_flow() {
        let (state, _tmp) = test_state().await;
        let registry = state
            .db
            .upstreams()
            .upsert(
                "peer-a",
                UpstreamKind::NeoHub,
                "http://127.0.0.1:19999",
                None,
                100,
                true,
                4,
            )
            .await
            .expect("upstream");

        // Unauthenticated is rejected
        let (status, _) = send_raw(&state, "GET", "/api/v1/admin/sync-policies", None, false).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Empty list
        let (status, list) = send(&state, "GET", "/api/v1/admin/sync-policies", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list.as_array().unwrap().len(), 0);

        // Validation errors -> 400
        let mut bad = valid_pull_json();
        bad["source_registry_id"] = serde_json::json!("");
        let (status, _) = send(&state, "POST", "/api/v1/admin/sync-policies", Some(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let mut bad = valid_pull_json();
        bad["resource_types"] = serde_json::json!([]);
        let (status, _) = send(&state, "POST", "/api/v1/admin/sync-policies", Some(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let mut bad = valid_pull_json();
        bad["bandwidth_kbps"] = serde_json::json!(-5);
        let (status, _) = send(&state, "POST", "/api/v1/admin/sync-policies", Some(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let mut bad = valid_pull_json();
        bad["trigger_type"] = serde_json::json!("scheduled");
        bad["cron_expr"] = serde_json::json!("61 * * * *");
        let (status, _) = send(&state, "POST", "/api/v1/admin/sync-policies", Some(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Registry must exist
        let mut bad = valid_pull_json();
        bad["source_registry_id"] = serde_json::json!("0190f0f0-0000-7000-8000-0000000000ff");
        let (status, _) = send(&state, "POST", "/api/v1/admin/sync-policies", Some(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Create (exact resource target)
        let mut create_body = valid_pull_json();
        create_body["name"] = serde_json::json!("pull-rule");
        create_body["source_registry_id"] = serde_json::json!(registry.id.to_string());
        create_body["resource_name"] = serde_json::json!("deepseek-ai/demo-r1");
        create_body["resource_types"] = serde_json::json!(["model", "dataset", "model"]);
        let (status, created) = send(
            &state,
            "POST",
            "/api/v1/admin/sync-policies",
            Some(create_body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "create: {created}");
        let id = created["id"].as_str().expect("policy id").to_string();
        assert_eq!(created["name"], "pull-rule");
        assert_eq!(created["policy_type"], "pull");
        assert_eq!(created["trigger_type"], "manual");
        assert_eq!(created["source_registry_name"], "peer-a");
        assert_eq!(created["target_registry_name"], serde_json::Value::Null);
        assert_eq!(
            created["resource_types"],
            serde_json::json!(["model", "dataset"])
        );
        assert_eq!(created["is_disabled"], false);
        assert_eq!(created["last_status"], serde_json::Value::Null);

        // Duplicate name -> 409
        let (status, _) = send(
            &state,
            "POST",
            "/api/v1/admin/sync-policies",
            Some(create_body),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);

        // List + get
        let (status, list) = send(&state, "GET", "/api/v1/admin/sync-policies", None).await;
        assert_eq!(status, StatusCode::OK);
        let arr = list.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["id"], id);

        let (status, got) = send(
            &state,
            "GET",
            &format!("/api/v1/admin/sync-policies/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(got["name"], "pull-rule");

        // Get / update / delete unknown id
        let unknown = Uuid::now_v7();
        let (status, _) = send(
            &state,
            "GET",
            &format!("/api/v1/admin/sync-policies/{unknown}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = send(
            &state,
            "PUT",
            &format!("/api/v1/admin/sync-policies/{unknown}"),
            Some(valid_pull_json()),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = send(
            &state,
            "DELETE",
            &format!("/api/v1/admin/sync-policies/{unknown}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = send(
            &state,
            "GET",
            "/api/v1/admin/sync-policies/not-a-uuid",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Update to scheduled + cron, clear resource_name
        let mut upd = valid_pull_json();
        upd["name"] = serde_json::json!("pull-rule-2");
        upd["source_registry_id"] = serde_json::json!(registry.id.to_string());
        upd["trigger_type"] = serde_json::json!("scheduled");
        upd["cron_expr"] = serde_json::json!("23 16 * * *");
        upd["description"] = serde_json::json!("updated");
        upd["resource_types"] = serde_json::json!(["model"]);
        upd["resource_name"] = serde_json::json!("");
        let (status, updated) = send(
            &state,
            "PUT",
            &format!("/api/v1/admin/sync-policies/{id}"),
            Some(upd.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "update: {updated}");
        assert_eq!(updated["name"], "pull-rule-2");
        assert_eq!(updated["trigger_type"], "scheduled");
        assert_eq!(updated["cron_expr"], "23 16 * * *");
        assert_eq!(updated["description"], "updated");
        assert_eq!(updated["resource_name"], serde_json::Value::Null);

        // Switch disabled
        let (status, switched) = send(
            &state,
            "PUT",
            &format!("/api/v1/admin/sync-policies/{id}/switch"),
            Some(serde_json::json!({ "is_disabled": true })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "switch: {switched}");
        assert_eq!(switched["is_disabled"], true);
        let (status, switched) = send(
            &state,
            "PUT",
            &format!("/api/v1/admin/sync-policies/{id}/switch"),
            Some(serde_json::json!({ "is_disabled": false })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(switched["is_disabled"], false);
        let (status, _) = send(
            &state,
            "PUT",
            &format!("/api/v1/admin/sync-policies/{unknown}/switch"),
            Some(serde_json::json!({ "is_disabled": true })),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Run: resource_name cleared -> enumerates local repositories (none) -> skipped
        let (status, run) = send(
            &state,
            "POST",
            &format!("/api/v1/admin/sync-policies/{id}/run"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "run: {run}");
        assert_eq!(run["enqueued"], 0);
        assert_eq!(run["status"], "skipped");
        let msg = run["message"].as_str().unwrap();
        assert!(msg.contains("No local repositories matched"), "msg={msg}");

        // Run: exact ns/repo -> one replicate_pull job
        let mut exact = upd.clone();
        exact["resource_name"] = serde_json::json!("deepseek-ai/demo-r1");
        exact["target_project_name"] = serde_json::json!("my-project");
        exact["bandwidth_kbps"] = serde_json::json!(2048);
        let (status, _) = send(
            &state,
            "PUT",
            &format!("/api/v1/admin/sync-policies/{id}"),
            Some(exact),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, run) = send(
            &state,
            "POST",
            &format!("/api/v1/admin/sync-policies/{id}/run"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "run: {run}");
        assert_eq!(run["enqueued"], 1);
        assert_eq!(run["status"], "succeeded");
        let jobs = run["jobs"].as_array().unwrap();
        assert_eq!(jobs.len(), 1);
        let msg = run["message"].as_str().unwrap();
        assert!(
            msg.contains("my-project/demo-r1") || msg.contains("deepseek-ai/demo-r1"),
            "msg={msg}"
        );
        assert!(
            msg.contains("Bandwidth limit 2048 Kbps"),
            "bandwidth note: {msg}"
        );
        assert!(msg.contains("Overwrite disabled"), "overwrite note: {msg}");

        let db_jobs = state.db.sync_jobs().list(10).await.unwrap();
        assert_eq!(db_jobs.len(), 1);
        let job = &db_jobs[0];
        assert_eq!(job.job_type, JobType::ReplicatePull);
        assert_eq!(job.priority, POLICY_JOB_PRIORITY);
        assert!(job.repository_id.is_none());
        assert_eq!(job.payload.namespace.as_deref(), Some("deepseek-ai"));
        assert_eq!(job.payload.repo.as_deref(), Some("demo-r1"));
        assert_eq!(job.payload.repo_type, Some(RepoKind::Model));
        assert_eq!(job.payload.source_upstream.as_deref(), Some("peer-a"));
        assert_eq!(job.payload.target_upstream, None);
        assert_eq!(job.payload.target_project.as_deref(), Some("my-project"));
        assert_eq!(job.payload.bandwidth_kbps, Some(2048));
        assert_eq!(job.payload.is_overwrite, Some(false));
        assert!(!job.payload.pin);

        // Policy bookkeeping updated
        let (status, got) = send(
            &state,
            "GET",
            &format!("/api/v1/admin/sync-policies/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(got["last_status"], "succeeded");
        assert!(got["last_run_at"].is_string());

        // Delete
        let (status, del) = send(
            &state,
            "DELETE",
            &format!("/api/v1/admin/sync-policies/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(del["deleted"], true);
        let (status, _) = send(
            &state,
            "GET",
            &format!("/api/v1/admin/sync-policies/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn sync_policy_rest_create_requires_registry_and_run_push_enumerates() {
        let (state, _tmp) = test_state().await;
        let peer_b = state
            .db
            .upstreams()
            .upsert(
                "peer-b",
                UpstreamKind::NeoHub,
                "http://127.0.0.1:19998",
                None,
                100,
                true,
                4,
            )
            .await
            .expect("upstream");

        // Push without target registry -> 400
        let bad_push = serde_json::json!({
            "name": "bad-push",
            "policy_type": "push",
            "trigger_type": "manual",
            "target_project_name": "remote-proj",
            "resource_types": ["model"]
        });
        let (status, _) = send(
            &state,
            "POST",
            "/api/v1/admin/sync-policies",
            Some(bad_push),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Seed local repositories
        let project = state
            .db
            .projects()
            .ensure_proxy_project("team-a")
            .await
            .unwrap();
        let ds = state
            .db
            .repos()
            .create_or_get(
                project.id,
                "demo-ds",
                RepoKind::Dataset,
                SyncMode::Hosted,
                None,
                None,
                false,
            )
            .await
            .unwrap();
        let _model = state
            .db
            .repos()
            .create_or_get(
                project.id,
                "demo-model",
                RepoKind::Model,
                SyncMode::Hosted,
                None,
                None,
                false,
            )
            .await
            .unwrap();
        let _other = state
            .db
            .repos()
            .create_or_get(
                project.id,
                "other-weights",
                RepoKind::Dataset,
                SyncMode::Hosted,
                None,
                None,
                false,
            )
            .await
            .unwrap();

        // Create push policy matching dataset demo-* in team-a
        let create_body = serde_json::json!({
            "name": "push-rule",
            "policy_type": "push",
            "trigger_type": "manual",
            "target_registry_id": peer_b.id.to_string(),
            "target_project_name": "remote-proj",
            "resource_name": "team-a/demo-*",
            "resource_types": ["dataset"],
            "bandwidth_kbps": -1,
            "is_overwrite": true
        });
        let (status, created) = send(
            &state,
            "POST",
            "/api/v1/admin/sync-policies",
            Some(create_body),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "create: {created}");
        let id = created["id"].as_str().unwrap().to_string();
        assert_eq!(created["target_registry_name"], "peer-b");
        assert_eq!(created["source_registry_name"], serde_json::Value::Null);

        let (status, run) = send(
            &state,
            "POST",
            &format!("/api/v1/admin/sync-policies/{id}/run"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "run: {run}");
        assert_eq!(run["enqueued"], 1);
        assert_eq!(run["status"], "succeeded");
        let msg = run["message"].as_str().unwrap();
        assert!(msg.contains("replicate_push"), "msg={msg}");
        assert!(
            msg.contains("remote-proj"),
            "destination org in message: {msg}"
        );
        assert!(
            !msg.contains("not supported") && !msg.contains("not enforced"),
            "msg={msg}"
        );

        let db_jobs = state.db.sync_jobs().list(10).await.unwrap();
        assert_eq!(db_jobs.len(), 1);
        let job = &db_jobs[0];
        assert_eq!(job.job_type, JobType::ReplicatePush);
        assert_eq!(job.priority, POLICY_JOB_PRIORITY);
        assert_eq!(job.repository_id, Some(ds.id));
        assert_eq!(job.payload.namespace.as_deref(), Some("team-a"));
        assert_eq!(job.payload.repo.as_deref(), Some("demo-ds"));
        assert_eq!(job.payload.repo_type, Some(RepoKind::Dataset));
        assert_eq!(job.payload.target_upstream.as_deref(), Some("peer-b"));
        assert_eq!(job.payload.source_upstream, None);
        assert_eq!(job.payload.target_project.as_deref(), Some("remote-proj"));

        // Change filter so nothing matches -> skipped
        let update_body = serde_json::json!({
            "name": "push-rule",
            "policy_type": "push",
            "trigger_type": "manual",
            "target_registry_id": peer_b.id.to_string(),
            "target_project_name": "remote-proj",
            "resource_name": "team-a/nomatch-*",
            "resource_types": ["dataset"],
            "bandwidth_kbps": -1
        });
        let (status, _) = send(
            &state,
            "PUT",
            &format!("/api/v1/admin/sync-policies/{id}"),
            Some(update_body),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, run) = send(
            &state,
            "POST",
            &format!("/api/v1/admin/sync-policies/{id}/run"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(run["enqueued"], 0);
        assert_eq!(run["status"], "skipped");
    }

    #[tokio::test]
    async fn sync_policy_pull_enumerates_remote_catalog_with_glob_filter() {
        use axum::http::header;
        use axum::response::IntoResponse as _;

        // Local mock remote registry serving HF-compatible model & dataset lists.
        async fn models() -> impl IntoResponse {
            (
                [(header::CONTENT_TYPE, "application/json")],
                r#"[{"id":"team-a/m1"},{"id":"team-a/m2"},{"id":"other/m3"}]"#,
            )
                .into_response()
        }
        async fn datasets() -> impl IntoResponse {
            (
                [(header::CONTENT_TYPE, "application/json")],
                r#"[{"id":"team-a/d1"}]"#,
            )
                .into_response()
        }
        let app = axum::Router::new()
            .route("/api/models", axum::routing::get(models))
            .route("/api/datasets", axum::routing::get(datasets));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let (state, _tmp) = test_state().await;
        let reg = state
            .db
            .upstreams()
            .upsert(
                "mock-remote",
                UpstreamKind::NeoHub,
                &format!("http://{addr}"),
                None,
                100,
                true,
                4,
            )
            .await
            .unwrap();

        let saved = state
            .db
            .sync_policies()
            .create(&SyncPolicyInput {
                name: "remote-pull".into(),
                description: None,
                policy_type: SyncPolicyType::Pull,
                trigger_type: SyncTriggerType::Manual,
                cron_expr: None,
                source_registry_id: Some(reg.id),
                target_project_name: Some("dest-proj".into()),
                target_registry_id: None,
                resource_name: Some("team-a/*".into()),
                resource_types: vec!["model".into(), "dataset".into()],
                bandwidth_kbps: 512,
                is_overwrite: true,
                is_disabled: false,
            })
            .await
            .unwrap();

        let (jobs, msg) = execute_policy(&state, &saved)
            .await
            .expect("execute_policy");
        assert_eq!(jobs.len(), 3, "2 models + 1 dataset from team-a: {msg}");
        assert!(msg.contains("remote catalog"), "msg={msg}");
        assert!(msg.contains("Bandwidth limit 512 Kbps"), "msg={msg}");

        let db_jobs = state.db.sync_jobs().list(20).await.unwrap();
        assert_eq!(db_jobs.len(), 3);
        let mut names: Vec<String> = Vec::new();
        for j in &db_jobs {
            assert_eq!(j.payload.target_project.as_deref(), Some("dest-proj"));
            assert_eq!(j.payload.bandwidth_kbps, Some(512));
            assert_eq!(j.payload.is_overwrite, Some(true));
            assert_eq!(j.payload.source_upstream.as_deref(), Some("mock-remote"));
            names.push(format!(
                "{}/{}",
                j.payload.namespace.as_deref().unwrap_or(""),
                j.payload.repo.as_deref().unwrap_or("")
            ));
        }
        names.sort();
        assert_eq!(
            names,
            vec![
                "team-a/d1".to_string(),
                "team-a/m1".to_string(),
                "team-a/m2".to_string()
            ]
        );
    }
}
