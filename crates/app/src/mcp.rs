use crate::admin_api::{build_dashboard_stats, compute_repo_status, require_admin};
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use neohub_hf_api::HfAppState;
use neohub_storage::run_gc_cycle;
use neohub_types::mcp::{
    initialize_result, negotiate_protocol_version, neohub_mcp_resource_templates,
    neohub_mcp_resources, neohub_mcp_tools, JsonRpcRequest, JsonRpcResponse, McpResourceContents,
    McpToolCallResult, INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND,
    PARSE_ERROR,
};
use neohub_types::{
    HealthResponse, JobType, ProjectKind, ProjectVisibility, RepoKind, SyncJobPayload,
};
use serde_json::{json, Value};
use std::str::FromStr;
use std::time::Duration;
use uuid::Uuid;

const MCP_SESSION_HEADER: &str = "mcp-session-id";

pub fn mcp_router(state: HfAppState) -> Router {
    Router::new()
        .route(
            "/mcp",
            post(handle_mcp_post)
                .get(handle_mcp_get)
                .delete(handle_mcp_delete),
        )
        .with_state(state)
}

async fn handle_mcp_get() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST, DELETE")],
        Json(json!({ "error": "SSE stream endpoint not enabled; use HTTP POST /mcp" })),
    )
        .into_response()
}

async fn handle_mcp_delete(State(state): State<HfAppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_mcp_post(
    State(state): State<HfAppState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if let Err(r) = require_admin(&state, &headers).await {
        return r;
    }

    let parsed: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(JsonRpcResponse::err(
                    Value::Null,
                    PARSE_ERROR,
                    format!("invalid JSON: {e}"),
                )),
            )
                .into_response();
        }
    };

    let incoming_session = headers
        .get(MCP_SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let mut response_session = incoming_session;

    let mut resp = if let Some(arr) = parsed.as_array() {
        if arr.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(JsonRpcResponse::err(
                    Value::Null,
                    INVALID_REQUEST,
                    "empty JSON-RPC batch",
                )),
            )
                .into_response();
        }
        let mut responses = Vec::new();
        for item in arr {
            match serde_json::from_value::<JsonRpcRequest>(item.clone()) {
                Ok(req) => {
                    if req.method == "initialize" && response_session.is_none() {
                        response_session = Some(Uuid::now_v7().to_string());
                    }
                    if let Some(r) = dispatch_jsonrpc(&state, req).await {
                        responses.push(r);
                    }
                }
                Err(e) => responses.push(JsonRpcResponse::err(
                    item.get("id").cloned().unwrap_or(Value::Null),
                    INVALID_REQUEST,
                    format!("invalid JSON-RPC request: {e}"),
                )),
            }
        }
        if responses.is_empty() {
            StatusCode::ACCEPTED.into_response()
        } else {
            (StatusCode::OK, Json(responses)).into_response()
        }
    } else {
        let req: JsonRpcRequest = match serde_json::from_value(parsed.clone()) {
            Ok(r) => r,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(JsonRpcResponse::err(
                        parsed.get("id").cloned().unwrap_or(Value::Null),
                        INVALID_REQUEST,
                        format!("invalid JSON-RPC request: {e}"),
                    )),
                )
                    .into_response();
            }
        };
        if req.method == "initialize" && response_session.is_none() {
            response_session = Some(Uuid::now_v7().to_string());
        }
        match dispatch_jsonrpc(&state, req).await {
            Some(r) => (StatusCode::OK, Json(r)).into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        }
    };

    if let Some(sid) = response_session {
        if let Ok(hv) = HeaderValue::from_str(&sid) {
            resp.headers_mut().insert(MCP_SESSION_HEADER, hv);
        }
    }
    resp
}

async fn dispatch_jsonrpc(state: &HfAppState, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
    if req.jsonrpc != "2.0" {
        let id = req.id?;
        return Some(JsonRpcResponse::err(
            id,
            INVALID_REQUEST,
            "jsonrpc must be '2.0'",
        ));
    }

    let id = req.id?;

    let params = req.params.unwrap_or_else(|| json!({}));

    match req.method.as_str() {
        "initialize" => {
            let requested = params.get("protocolVersion").and_then(Value::as_str);
            let proto = negotiate_protocol_version(requested);
            Some(JsonRpcResponse::ok(
                id,
                initialize_result("neohub-mcp", env!("CARGO_PKG_VERSION"), proto),
            ))
        }
        "ping" => Some(JsonRpcResponse::ok(id, json!({}))),
        "tools/list" => Some(JsonRpcResponse::ok(
            id,
            json!({ "tools": neohub_mcp_tools() }),
        )),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(JsonRpcResponse::err(
                    id,
                    INVALID_PARAMS,
                    "missing required string param 'name'",
                ));
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let result = match call_tool(state, name, &args).await {
                Ok(val) => McpToolCallResult::json_ok(val),
                Err(msg) => McpToolCallResult::error(msg),
            };
            let val = serde_json::to_value(result).unwrap_or_else(|_| json!({ "isError": true }));
            Some(JsonRpcResponse::ok(id, val))
        }
        "resources/list" => Some(JsonRpcResponse::ok(
            id,
            json!({ "resources": neohub_mcp_resources() }),
        )),
        "resources/templates/list" => Some(JsonRpcResponse::ok(
            id,
            json!({ "resourceTemplates": neohub_mcp_resource_templates() }),
        )),
        "resources/read" => {
            let Some(uri) = params.get("uri").and_then(Value::as_str) else {
                return Some(JsonRpcResponse::err(
                    id,
                    INVALID_PARAMS,
                    "missing required string param 'uri'",
                ));
            };
            match read_resource(state, uri).await {
                Ok(contents) => Some(JsonRpcResponse::ok(id, json!({ "contents": [contents] }))),
                Err((code, msg)) => Some(JsonRpcResponse::err(id, code, msg)),
            }
        }
        other => Some(JsonRpcResponse::err(
            id,
            METHOD_NOT_FOUND,
            format!("unknown MCP method: {other}"),
        )),
    }
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing or empty string argument '{key}'"))
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn opt_str_vec(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn parse_repo_kind(args: &Value) -> Result<RepoKind, String> {
    match opt_str(args, "repo_type").or_else(|| opt_str(args, "kind")) {
        Some(s) => RepoKind::from_str(s),
        None => Ok(RepoKind::Model),
    }
}

fn to_json<T: serde::Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

async fn call_tool(state: &HfAppState, name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "neohub_health" => to_json(HealthResponse {
            status: "ok".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            site_id: state.config.server.site_id.clone(),
            db_dialect: state.db.dialect().to_string(),
            storage_backend: state.cas.backend_name().to_string(),
        }),
        "neohub_dashboard" => {
            let stats = build_dashboard_stats(state)
                .await
                .map_err(|e| e.to_string())?;
            to_json(stats)
        }
        "neohub_list_repos" => {
            let kind = opt_str(args, "kind")
                .filter(|s| *s != "all")
                .map(RepoKind::from_str)
                .transpose()?;
            let search = opt_str(args, "search");
            let limit = args
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(100)
                .clamp(1, 500);
            let list = state
                .db
                .repos()
                .list(kind, search, limit)
                .await
                .map_err(|e| e.to_string())?;
            to_json(list)
        }
        "neohub_repo_status" => {
            let ns = req_str(args, "namespace")?;
            let repo = req_str(args, "repo")?;
            let rev = opt_str(args, "revision").unwrap_or("main");
            let kind = parse_repo_kind(args)?;
            let status = compute_repo_status(state, ns, repo, kind, rev)
                .await
                .map_err(|e| e.to_string())?;
            to_json(status)
        }
        "neohub_set_repo_pin" => {
            let ns = req_str(args, "namespace")?;
            let repo_name = req_str(args, "repo")?;
            let pinned = args
                .get("pinned")
                .and_then(Value::as_bool)
                .ok_or_else(|| "missing boolean argument 'pinned'".to_string())?;
            let kind = parse_repo_kind(args)?;
            let repo = state
                .db
                .repos()
                .get_by_ns_name(ns, kind, repo_name)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("repository not found: {ns}/{repo_name}"))?;
            state
                .db
                .repos()
                .set_pinned(repo.id, pinned)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({ "namespace": ns, "repo": repo_name, "pinned": pinned }))
        }
        "neohub_prewarm_repo" => {
            let ns = req_str(args, "namespace")?;
            let repo = req_str(args, "repo")?;
            let rev = opt_str(args, "revision").unwrap_or("main");
            let kind = parse_repo_kind(args)?;
            let pin = args.get("pin").and_then(Value::as_bool).unwrap_or(false);
            let priority = args.get("priority").and_then(Value::as_i64).unwrap_or(100) as i32;
            let payload = SyncJobPayload {
                namespace: Some(ns.to_string()),
                repo: Some(repo.to_string()),
                repo_type: Some(kind),
                allow_patterns: opt_str_vec(args, "allow_patterns"),
                ignore_patterns: opt_str_vec(args, "ignore_patterns"),
                pin,
                ..Default::default()
            };
            let job = state
                .db
                .sync_jobs()
                .create(JobType::Prewarm, None, Some(rev), &payload, priority)
                .await
                .map_err(|e| e.to_string())?;
            to_json(job)
        }
        "neohub_replicate_repo" => {
            let mode = req_str(args, "mode")?;
            let ns = req_str(args, "namespace")?;
            let repo = req_str(args, "repo")?;
            let upstream = req_str(args, "upstream")?;
            let rev = opt_str(args, "revision").unwrap_or("main");
            let kind = parse_repo_kind(args)?;
            let pin = args.get("pin").and_then(Value::as_bool).unwrap_or(false);
            let priority = args.get("priority").and_then(Value::as_i64).unwrap_or(100) as i32;
            let (job_type, source_upstream, target_upstream) = match mode {
                "pull" => (JobType::ReplicatePull, Some(upstream.to_string()), None),
                "push" => (JobType::ReplicatePush, None, Some(upstream.to_string())),
                other => return Err(format!("mode must be 'pull' or 'push', got '{other}'")),
            };
            let payload = SyncJobPayload {
                namespace: Some(ns.to_string()),
                repo: Some(repo.to_string()),
                repo_type: Some(kind),
                pin,
                source_upstream,
                target_upstream,
                ..Default::default()
            };
            let job = state
                .db
                .sync_jobs()
                .create(job_type, None, Some(rev), &payload, priority)
                .await
                .map_err(|e| e.to_string())?;
            to_json(job)
        }
        "neohub_list_sync_jobs" => {
            let limit = args
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(100)
                .clamp(1, 500);
            let list = state
                .db
                .sync_jobs()
                .list(limit)
                .await
                .map_err(|e| e.to_string())?;
            to_json(list)
        }
        "neohub_sync_job_action" => {
            let job_id_s = req_str(args, "job_id")?;
            let id = Uuid::parse_str(job_id_s).map_err(|e| format!("invalid job UUID: {e}"))?;
            let action = req_str(args, "action")?;
            match action {
                "get" => {
                    let job = state
                        .db
                        .sync_jobs()
                        .get(id)
                        .await
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| format!("sync job {id} not found"))?;
                    to_json(job)
                }
                "cancel" => {
                    let cancelled = state
                        .db
                        .sync_jobs()
                        .cancel(id)
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "job_id": id, "cancelled": cancelled }))
                }
                "retry" => {
                    let retried = state
                        .db
                        .sync_jobs()
                        .retry(id)
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "job_id": id, "retried": retried }))
                }
                other => Err(format!(
                    "action must be 'get', 'cancel', or 'retry', got '{other}'"
                )),
            }
        }
        "neohub_list_projects" => {
            let list = state
                .db
                .projects()
                .list_all()
                .await
                .map_err(|e| e.to_string())?;
            to_json(list)
        }
        "neohub_create_project" => {
            let name = req_str(args, "name")?;
            let display = opt_str(args, "display_name").unwrap_or(name);
            let vis = match opt_str(args, "visibility") {
                Some(s) => ProjectVisibility::from_str(s)?,
                None => ProjectVisibility::Private,
            };
            let kind = match opt_str(args, "kind") {
                Some(s) => ProjectKind::from_str(s)?,
                None => ProjectKind::Hosted,
            };
            let quota_bytes = args
                .get("quota_gb")
                .and_then(Value::as_u64)
                .map(|g| (g as i64).saturating_mul(1024 * 1024 * 1024));
            let proj = state
                .db
                .projects()
                .create_or_get(name, display, vis, kind, quota_bytes)
                .await
                .map_err(|e| e.to_string())?;
            to_json(proj)
        }
        "neohub_list_upstreams" => {
            let list = state
                .db
                .upstreams()
                .list_all()
                .await
                .map_err(|e| e.to_string())?;
            to_json(list)
        }
        "neohub_probe_upstream" => {
            let uid_s = req_str(args, "upstream_id")?;
            let id = Uuid::parse_str(uid_s).map_err(|e| format!("invalid upstream UUID: {e}"))?;
            let up = state
                .db
                .upstreams()
                .get_by_id(id)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("upstream {id} not found"))?;
            let res = neohub_sync::failover::probe_upstream_once(state, &up)
                .await
                .map_err(|e| e.to_string())?;
            to_json(res)
        }
        "neohub_list_tokens" => {
            let list = state
                .db
                .auth()
                .list_tokens()
                .await
                .map_err(|e| e.to_string())?;
            to_json(list)
        }
        "neohub_run_gc" => {
            let report = run_gc_cycle(
                &state.db,
                &state.cas,
                &state.inflight,
                state.config.storage.gc_high_watermark_pct,
                state.config.storage.gc_low_watermark_pct,
                Duration::from_secs(state.config.gc.orphan_staging_ttl_secs),
            )
            .await
            .map_err(|e| e.to_string())?;
            if report.evicted_bytes > 0 {
                metrics::counter!(
                    "neohub_gc_evicted_bytes_total",
                    "site" => state.config.server.site_id.clone()
                )
                .increment(report.evicted_bytes);
            }
            to_json(report)
        }
        "neohub_list_audit_events" => {
            let action = opt_str(args, "action");
            let limit = args
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(100)
                .clamp(1, 500);
            let list = state
                .db
                .audit()
                .list(action, None, limit)
                .await
                .map_err(|e| e.to_string())?;
            to_json(list)
        }
        other => Err(format!("unknown tool: {other}")),
    }
}

async fn read_resource(
    state: &HfAppState,
    uri: &str,
) -> Result<McpResourceContents, (i32, String)> {
    let val = match uri {
        "neohub://dashboard" => {
            let v = build_dashboard_stats(state)
                .await
                .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
            to_json(v).map_err(|e| (INTERNAL_ERROR, e))?
        }
        "neohub://repos" => {
            let v = state
                .db
                .repos()
                .list(None, None, 100)
                .await
                .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
            to_json(v).map_err(|e| (INTERNAL_ERROR, e))?
        }
        "neohub://upstreams" => {
            let v = state
                .db
                .upstreams()
                .list_all()
                .await
                .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
            to_json(v).map_err(|e| (INTERNAL_ERROR, e))?
        }
        "neohub://sync-jobs" => {
            let v = state
                .db
                .sync_jobs()
                .list(100)
                .await
                .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
            to_json(v).map_err(|e| (INTERNAL_ERROR, e))?
        }
        other if other.starts_with("neohub://repos/") => {
            let rest = &other["neohub://repos/".len()..];
            let (ns, repo) = rest
                .split_once('/')
                .filter(|(n, r)| !n.is_empty() && !r.is_empty() && !r.contains('/'))
                .ok_or_else(|| {
                    (
                        INVALID_PARAMS,
                        format!("expected neohub://repos/{{namespace}}/{{repo}}, got '{other}'"),
                    )
                })?;
            let v = compute_repo_status(state, ns, repo, RepoKind::Model, "main")
                .await
                .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
            to_json(v).map_err(|e| (INTERNAL_ERROR, e))?
        }
        other => {
            return Err((INVALID_PARAMS, format!("unknown resource URI: {other}")));
        }
    };

    Ok(McpResourceContents {
        uri: uri.to_string(),
        mime_type: "application/json".to_string(),
        text: serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use neohub_db::{AccessTracker, Database};
    use neohub_storage::CasStore;
    use neohub_types::{NeoHubConfig, SyncMode};
    use std::sync::Arc;
    use tower::ServiceExt;

    async fn test_app() -> (Router, tempfile::TempDir) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut cfg = NeoHubConfig::default();
        cfg.auth.admin_token = Some("nh_admin_test_token".into());
        cfg.database.url = format!("sqlite://{}/meta.db?mode=rwc", tmp.path().display());
        cfg.storage.backend = "fs".into();
        cfg.storage.fs_root = tmp.path().join("cas").display().to_string();

        let db = Database::connect_and_migrate(&cfg.database.url, 4, 2)
            .await
            .expect("db");
        let cas = CasStore::from_config(&cfg.storage).expect("cas");
        let tracker = AccessTracker::spawn(db.clone(), Duration::from_secs(60));
        let state = HfAppState::new(Arc::new(cfg), db, cas, tracker);

        let proj = state
            .db
            .projects()
            .create_or_get(
                "Qwen",
                "Qwen",
                ProjectVisibility::Public,
                ProjectKind::Hosted,
                None,
            )
            .await
            .expect("project");
        state
            .db
            .repos()
            .create_or_get(
                proj.id,
                "Qwen3-8B-Demo",
                RepoKind::Model,
                SyncMode::Hosted,
                None,
                None,
                false,
            )
            .await
            .expect("repo");

        (mcp_router(state), tmp)
    }

    async fn post_mcp(
        app: &Router,
        auth: Option<&str>,
        payload: Value,
    ) -> (StatusCode, HeaderMap, Value) {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(tok) = auth {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
        }
        let req = builder
            .body(Body::from(payload.to_string()))
            .expect("request");
        let resp = app.clone().oneshot(req).await.expect("response");
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .expect("bytes");
        let val = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("json")
        };
        (status, headers, val)
    }

    #[tokio::test]
    async fn mcp_http_auth_lifecycle_tools_and_resources() {
        let (app, _tmp) = test_app().await;

        // 1. Unauthenticated request is rejected with 401
        let (status, _, _) = post_mcp(
            &app,
            None,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // 2. GET /mcp returns 405 Method Not Allowed with Allow header
        let get_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/mcp")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_resp.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            get_resp.headers().get(header::ALLOW).unwrap(),
            "POST, DELETE"
        );

        // 3. initialize returns protocol version and Mcp-Session-Id
        let (status, headers, val) = post_mcp(
            &app,
            Some("nh_admin_test_token"),
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-03-26" }
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers.contains_key(MCP_SESSION_HEADER));
        assert_eq!(val["result"]["protocolVersion"], "2025-03-26");

        // 4. Notification returns 202 Accepted with empty body
        let (status, _, val) = post_mcp(
            &app,
            Some("nh_admin_test_token"),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert!(val.is_null());

        // 5. tools/list returns all 16 tools
        let (status, _, val) = post_mcp(
            &app,
            Some("nh_admin_test_token"),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(val["result"]["tools"].as_array().unwrap().len(), 16);

        // 6. Read + write tool calls (status, pin, error on missing repo)
        let (_, _, status_val) = post_mcp(
            &app,
            Some("nh_admin_test_token"),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "neohub_repo_status",
                    "arguments": { "namespace": "Qwen", "repo": "Qwen3-8B-Demo" }
                }
            }),
        )
        .await;
        assert_eq!(
            status_val["result"]["structuredContent"]["repo"],
            "Qwen3-8B-Demo"
        );
        assert_eq!(
            status_val["result"]["structuredContent"]["is_pinned"],
            false
        );

        let (_, _, pin_val) = post_mcp(
            &app,
            Some("nh_admin_test_token"),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "neohub_set_repo_pin",
                    "arguments": { "namespace": "Qwen", "repo": "Qwen3-8B-Demo", "pinned": true }
                }
            }),
        )
        .await;
        assert_eq!(pin_val["result"]["structuredContent"]["pinned"], true);

        let (_, _, err_val) = post_mcp(
            &app,
            Some("nh_admin_test_token"),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "neohub_set_repo_pin",
                    "arguments": { "namespace": "Qwen", "repo": "does-not-exist", "pinned": true }
                }
            }),
        )
        .await;
        assert_eq!(err_val["result"]["isError"], true);

        // 7. resources/list & resources/read
        let (_, _, res_list) = post_mcp(
            &app,
            Some("nh_admin_test_token"),
            json!({ "jsonrpc": "2.0", "id": 6, "method": "resources/list" }),
        )
        .await;
        assert_eq!(res_list["result"]["resources"].as_array().unwrap().len(), 4);

        let (_, _, res_read) = post_mcp(
            &app,
            Some("nh_admin_test_token"),
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "resources/read",
                "params": { "uri": "neohub://repos/Qwen/Qwen3-8B-Demo" }
            }),
        )
        .await;
        let text = res_read["result"]["contents"][0]["text"].as_str().unwrap();
        assert!(text.contains("\"is_pinned\": true"));

        // 8. DELETE /mcp returns 204 No Content
        let del_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/mcp")
                    .header(header::AUTHORIZATION, "Bearer nh_admin_test_token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);
    }
}
