use crate::client::NeoHubClient;
use anyhow::Result;
use neohub_types::mcp::{
    initialize_result, negotiate_protocol_version, neohub_mcp_resource_templates,
    neohub_mcp_resources, neohub_mcp_tools, JsonRpcRequest, JsonRpcResponse, McpResourceContents,
    McpToolCallResult, INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND,
    PARSE_ERROR,
};
use neohub_types::{
    CreateProjectRequest, CreateSyncJobRequest, JobType, ProjectKind, ProjectVisibility, RepoKind,
};
use serde_json::{json, Value};
use std::str::FromStr;
use tokio::io::{self, AsyncBufReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

pub async fn run_stdio_server(client: NeoHubClient) -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<JsonRpcRequest>(trimmed) {
            Ok(req) => handle_jsonrpc(&client, req).await,
            Err(e) => Some(JsonRpcResponse::err(
                Value::Null,
                PARSE_ERROR,
                format!("invalid JSON-RPC request: {e}"),
            )),
        };
        if let Some(r) = resp {
            let encoded = serde_json::to_string(&r)?;
            stdout.write_all(encoded.as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

pub async fn handle_jsonrpc(client: &NeoHubClient, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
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
                initialize_result("neohub-cli-mcp", env!("CARGO_PKG_VERSION"), proto),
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
            let result = match call_tool(client, name, &args).await {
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
            match read_resource(client, uri).await {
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

fn req_str<'a>(args: &'a Value, key: &str) -> std::result::Result<&'a str, String> {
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

fn parse_repo_kind(args: &Value) -> std::result::Result<RepoKind, String> {
    match opt_str(args, "repo_type").or_else(|| opt_str(args, "kind")) {
        Some(s) => RepoKind::from_str(s),
        None => Ok(RepoKind::Model),
    }
}

fn to_json<T: serde::Serialize>(v: T) -> std::result::Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

async fn call_tool(
    client: &NeoHubClient,
    name: &str,
    args: &Value,
) -> std::result::Result<Value, String> {
    match name {
        "neohub_health" => to_json(client.health().await.map_err(|e| e.to_string())?),
        "neohub_dashboard" => to_json(client.dashboard().await.map_err(|e| e.to_string())?),
        "neohub_list_repos" => {
            let kind = opt_str(args, "kind")
                .filter(|s| *s != "all")
                .map(RepoKind::from_str)
                .transpose()?;
            let search = opt_str(args, "search");
            let limit = args.get("limit").and_then(Value::as_i64);
            to_json(
                client
                    .list_repos(kind, search, limit)
                    .await
                    .map_err(|e| e.to_string())?,
            )
        }
        "neohub_repo_status" => {
            let ns = req_str(args, "namespace")?;
            let repo = req_str(args, "repo")?;
            let rev = opt_str(args, "revision").unwrap_or("main");
            let kind = parse_repo_kind(args)?;
            to_json(
                client
                    .repo_status(ns, repo, rev, kind)
                    .await
                    .map_err(|e| e.to_string())?,
            )
        }
        "neohub_set_repo_pin" => {
            let ns = req_str(args, "namespace")?;
            let repo = req_str(args, "repo")?;
            let pinned = args
                .get("pinned")
                .and_then(Value::as_bool)
                .ok_or_else(|| "missing boolean argument 'pinned'".to_string())?;
            let kind = parse_repo_kind(args)?;
            let mut val = client
                .set_repo_pin(ns, repo, kind, pinned)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(obj) = val.as_object_mut() {
                obj.insert("namespace".into(), json!(ns));
                obj.insert("repo".into(), json!(repo));
            }
            Ok(val)
        }
        "neohub_prewarm_repo" => {
            let req = CreateSyncJobRequest {
                job_type: JobType::Prewarm,
                repo_type: parse_repo_kind(args)?,
                namespace: req_str(args, "namespace")?.to_string(),
                repo: req_str(args, "repo")?.to_string(),
                revision: opt_str(args, "revision").unwrap_or("main").to_string(),
                allow_patterns: opt_str_vec(args, "allow_patterns"),
                ignore_patterns: opt_str_vec(args, "ignore_patterns"),
                pin: args.get("pin").and_then(Value::as_bool).unwrap_or(false),
                priority: args.get("priority").and_then(Value::as_i64).unwrap_or(100) as i32,
                source_upstream: None,
                target_upstream: None,
                bundle_path: None,
            };
            to_json(
                client
                    .create_sync_job(&req)
                    .await
                    .map_err(|e| e.to_string())?,
            )
        }
        "neohub_replicate_repo" => {
            let mode = req_str(args, "mode")?;
            let upstream = req_str(args, "upstream")?.to_string();
            let (job_type, source_upstream, target_upstream) = match mode {
                "pull" => (JobType::ReplicatePull, Some(upstream), None),
                "push" => (JobType::ReplicatePush, None, Some(upstream)),
                other => return Err(format!("mode must be 'pull' or 'push', got '{other}'")),
            };
            let req = CreateSyncJobRequest {
                job_type,
                repo_type: parse_repo_kind(args)?,
                namespace: req_str(args, "namespace")?.to_string(),
                repo: req_str(args, "repo")?.to_string(),
                revision: opt_str(args, "revision").unwrap_or("main").to_string(),
                allow_patterns: vec![],
                ignore_patterns: vec![],
                pin: args.get("pin").and_then(Value::as_bool).unwrap_or(false),
                priority: args.get("priority").and_then(Value::as_i64).unwrap_or(100) as i32,
                source_upstream,
                target_upstream,
                bundle_path: None,
            };
            to_json(
                client
                    .create_sync_job(&req)
                    .await
                    .map_err(|e| e.to_string())?,
            )
        }
        "neohub_list_sync_jobs" => {
            let mut list = client.list_sync_jobs().await.map_err(|e| e.to_string())?;
            if let Some(limit) = args.get("limit").and_then(Value::as_u64) {
                list.truncate(limit.clamp(1, 500) as usize);
            }
            to_json(list)
        }
        "neohub_sync_job_action" => {
            let id = Uuid::parse_str(req_str(args, "job_id")?)
                .map_err(|e| format!("invalid job UUID: {e}"))?;
            match req_str(args, "action")? {
                "get" => to_json(client.get_sync_job(id).await.map_err(|e| e.to_string())?),
                "cancel" => client.cancel_sync_job(id).await.map_err(|e| e.to_string()),
                "retry" => client.retry_sync_job(id).await.map_err(|e| e.to_string()),
                other => Err(format!(
                    "action must be 'get', 'cancel', or 'retry', got '{other}'"
                )),
            }
        }
        "neohub_list_projects" => to_json(client.list_projects().await.map_err(|e| e.to_string())?),
        "neohub_create_project" => {
            let name = req_str(args, "name")?.to_string();
            let visibility = match opt_str(args, "visibility") {
                Some(s) => ProjectVisibility::from_str(s)?,
                None => ProjectVisibility::Private,
            };
            let kind = match opt_str(args, "kind") {
                Some(s) => ProjectKind::from_str(s)?,
                None => ProjectKind::Hosted,
            };
            let quota_limit_bytes = args
                .get("quota_gb")
                .and_then(Value::as_u64)
                .map(|g| (g as i64).saturating_mul(1024 * 1024 * 1024));
            let req = CreateProjectRequest {
                name,
                display_name: opt_str(args, "display_name").map(str::to_string),
                visibility,
                kind,
                quota_limit_bytes,
            };
            to_json(
                client
                    .create_project(&req)
                    .await
                    .map_err(|e| e.to_string())?,
            )
        }
        "neohub_list_upstreams" => {
            to_json(client.list_upstreams().await.map_err(|e| e.to_string())?)
        }
        "neohub_probe_upstream" => {
            let id = Uuid::parse_str(req_str(args, "upstream_id")?)
                .map_err(|e| format!("invalid upstream UUID: {e}"))?;
            to_json(client.probe_upstream(id).await.map_err(|e| e.to_string())?)
        }
        "neohub_list_tokens" => to_json(client.list_tokens().await.map_err(|e| e.to_string())?),
        "neohub_run_gc" => to_json(client.run_gc().await.map_err(|e| e.to_string())?),
        "neohub_list_audit_events" => {
            let action = opt_str(args, "action");
            let limit = args.get("limit").and_then(Value::as_i64);
            to_json(
                client
                    .list_audit_events(action, None, limit)
                    .await
                    .map_err(|e| e.to_string())?,
            )
        }
        other => Err(format!("unknown tool: {other}")),
    }
}

async fn read_resource(
    client: &NeoHubClient,
    uri: &str,
) -> std::result::Result<McpResourceContents, (i32, String)> {
    let val = match uri {
        "neohub://dashboard" => client
            .dashboard()
            .await
            .and_then(|v| Ok(serde_json::to_value(v)?))
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?,
        "neohub://repos" => client
            .list_repos(None, None, Some(100))
            .await
            .and_then(|v| Ok(serde_json::to_value(v)?))
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?,
        "neohub://upstreams" => client
            .list_upstreams()
            .await
            .and_then(|v| Ok(serde_json::to_value(v)?))
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?,
        "neohub://sync-jobs" => client
            .list_sync_jobs()
            .await
            .and_then(|v| Ok(serde_json::to_value(v)?))
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?,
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
            client
                .repo_status(ns, repo, "main", RepoKind::Model)
                .await
                .and_then(|v| Ok(serde_json::to_value(v)?))
                .map_err(|e| (INTERNAL_ERROR, e.to_string()))?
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

    fn dummy_client() -> NeoHubClient {
        NeoHubClient::new("http://127.0.0.1:9", None, 5).expect("client")
    }

    #[tokio::test]
    async fn stdio_jsonrpc_lifecycle_and_errors() {
        let client = dummy_client();

        let init = handle_jsonrpc(
            &client,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(1)),
                method: "initialize".into(),
                params: Some(json!({ "protocolVersion": "2025-03-26" })),
            },
        )
        .await
        .expect("init response");
        assert_eq!(init.result.unwrap()["protocolVersion"], "2025-03-26");

        let notif = handle_jsonrpc(
            &client,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: None,
                method: "notifications/initialized".into(),
                params: None,
            },
        )
        .await;
        assert!(notif.is_none());

        let tools = handle_jsonrpc(
            &client,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(2)),
                method: "tools/list".into(),
                params: None,
            },
        )
        .await
        .expect("tools response");
        assert_eq!(tools.result.unwrap()["tools"].as_array().unwrap().len(), 16);

        let resources = handle_jsonrpc(
            &client,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(3)),
                method: "resources/list".into(),
                params: None,
            },
        )
        .await
        .expect("resources response");
        assert_eq!(
            resources.result.unwrap()["resources"]
                .as_array()
                .unwrap()
                .len(),
            4
        );

        let unknown = handle_jsonrpc(
            &client,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(4)),
                method: "does/not-exist".into(),
                params: None,
            },
        )
        .await
        .expect("unknown method response");
        assert_eq!(unknown.error.unwrap().code, METHOD_NOT_FOUND);

        let missing_param = handle_jsonrpc(
            &client,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(5)),
                method: "tools/call".into(),
                params: Some(json!({})),
            },
        )
        .await
        .expect("missing param response");
        assert_eq!(missing_param.error.unwrap().code, INVALID_PARAMS);
    }
}
