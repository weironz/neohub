use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-03-26", "2024-11-05"];

pub const PARSE_ERROR: i32 = -32700;
pub const INVALID_REQUEST: i32 = -32600;
pub const METHOD_NOT_FOUND: i32 = -32601;
pub const INVALID_PARAMS: i32 = -32602;
pub const INTERNAL_ERROR: i32 = -32603;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Value, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolAnnotations {
    #[serde(rename = "readOnlyHint", skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    #[serde(rename = "destructiveHint", skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    #[serde(rename = "idempotentHint", skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
}

impl McpToolAnnotations {
    pub fn read_only() -> Self {
        Self {
            read_only_hint: Some(true),
            destructive_hint: Some(false),
            idempotent_hint: Some(true),
        }
    }

    pub fn write(idempotent: bool, destructive: bool) -> Self {
        Self {
            read_only_hint: Some(false),
            destructive_hint: Some(destructive),
            idempotent_hint: Some(idempotent),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<McpToolAnnotations>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpContent {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
}

impl McpContent {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            kind: "text".to_string(),
            text: text.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolCallResult {
    pub content: Vec<McpContent>,
    #[serde(rename = "structuredContent", skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    #[serde(rename = "isError", default, skip_serializing_if = "is_false")]
    pub is_error: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl McpToolCallResult {
    pub fn json_ok(value: Value) -> Self {
        let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
        Self {
            content: vec![McpContent::text(text)],
            structured_content: Some(value),
            is_error: false,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            content: vec![McpContent::text(message.into())],
            structured_content: None,
            is_error: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpResource {
    pub uri: String,
    pub name: String,
    pub description: String,
    #[serde(rename = "mimeType")]
    pub mime_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpResourceTemplate {
    #[serde(rename = "uriTemplate")]
    pub uri_template: String,
    pub name: String,
    pub description: String,
    #[serde(rename = "mimeType")]
    pub mime_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpResourceContents {
    pub uri: String,
    #[serde(rename = "mimeType")]
    pub mime_type: String,
    pub text: String,
}

pub fn negotiate_protocol_version(requested: Option<&str>) -> &'static str {
    if let Some(req) = requested {
        for &supported in SUPPORTED_PROTOCOL_VERSIONS {
            if supported == req {
                return supported;
            }
        }
    }
    MCP_PROTOCOL_VERSION
}

pub fn initialize_result(server_name: &str, version: &str, protocol_version: &str) -> Value {
    json!({
        "protocolVersion": protocol_version,
        "capabilities": {
            "tools": { "listChanged": false },
            "resources": { "subscribe": false, "listChanged": false }
        },
        "serverInfo": {
            "name": server_name,
            "version": version
        }
    })
}

pub fn neohub_mcp_tools() -> Vec<McpTool> {
    vec![
        McpTool {
            name: "neohub_health".into(),
            description: "Check NeoHub server health, version, site ID, DB dialect, and storage backend.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::read_only()),
        },
        McpTool {
            name: "neohub_dashboard".into(),
            description: "Get NeoHub cache metrics, egress savings, storage watermark usage, active transfers, and job counts.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::read_only()),
        },
        McpTool {
            name: "neohub_list_repos".into(),
            description: "List cached and hosted model/dataset/space repositories with optional kind and search filters.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["model", "dataset", "space"],
                        "description": "Filter by repository kind."
                    },
                    "search": {
                        "type": "string",
                        "description": "Substring search matching namespace or repository name."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 500,
                        "description": "Maximum number of repositories to return (default 100)."
                    }
                },
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::read_only()),
        },
        McpTool {
            name: "neohub_repo_status".into(),
            description: "Get cache readiness, shard progress, pin state, and hardware/VRAM profile for a repository.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "namespace": { "type": "string", "description": "Repository namespace or org (e.g. Qwen)." },
                    "repo": { "type": "string", "description": "Repository name (e.g. Qwen3-8B-Demo)." },
                    "revision": { "type": "string", "description": "Git branch/tag/commit revision (default main)." },
                    "repo_type": {
                        "type": "string",
                        "enum": ["model", "dataset", "space"],
                        "description": "Repository kind (default model)."
                    }
                },
                "required": ["namespace", "repo"],
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::read_only()),
        },
        McpTool {
            name: "neohub_set_repo_pin".into(),
            description: "Pin or unpin a repository so its blobs are exempt from (or eligible for) LRU garbage collection.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "namespace": { "type": "string" },
                    "repo": { "type": "string" },
                    "pinned": { "type": "boolean" },
                    "repo_type": {
                        "type": "string",
                        "enum": ["model", "dataset", "space"]
                    }
                },
                "required": ["namespace", "repo", "pinned"],
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::write(true, false)),
        },
        McpTool {
            name: "neohub_prewarm_repo".into(),
            description: "Queue a background prewarm job to pull a repository revision from upstream into NeoHub CAS cache.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "namespace": { "type": "string" },
                    "repo": { "type": "string" },
                    "revision": { "type": "string", "description": "Revision to prewarm (default main)." },
                    "repo_type": { "type": "string", "enum": ["model", "dataset", "space"] },
                    "allow_patterns": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Glob allow patterns (e.g. *.safetensors)."
                    },
                    "ignore_patterns": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Glob ignore patterns (e.g. *.bin)."
                    },
                    "pin": { "type": "boolean", "description": "Pin repository after prewarm (default false)." },
                    "priority": { "type": "integer", "description": "Job priority (higher runs first, default 100)." }
                },
                "required": ["namespace", "repo"],
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::write(false, false)),
        },
        McpTool {
            name: "neohub_replicate_repo".into(),
            description: "Queue a cross-site pull or push replication job between NeoHub and a configured peer upstream.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["pull", "push"] },
                    "namespace": { "type": "string" },
                    "repo": { "type": "string" },
                    "upstream": { "type": "string", "description": "Configured peer upstream name." },
                    "revision": { "type": "string" },
                    "repo_type": { "type": "string", "enum": ["model", "dataset", "space"] },
                    "pin": { "type": "boolean" },
                    "priority": { "type": "integer" }
                },
                "required": ["mode", "namespace", "repo", "upstream"],
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::write(false, false)),
        },
        McpTool {
            name: "neohub_list_sync_jobs".into(),
            description: "List recent prewarm and replication sync jobs with status and byte progress.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500 }
                },
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::read_only()),
        },
        McpTool {
            name: "neohub_sync_job_action".into(),
            description: "Inspect, cancel, or retry a sync job by UUID.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "job_id": { "type": "string", "description": "Sync job UUID." },
                    "action": { "type": "string", "enum": ["get", "cancel", "retry"] }
                },
                "required": ["job_id", "action"],
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::write(false, false)),
        },
        McpTool {
            name: "neohub_list_projects".into(),
            description: "List multi-tenant projects (namespaces), visibility, kind, and storage quotas.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::read_only()),
        },
        McpTool {
            name: "neohub_create_project".into(),
            description: "Create (or retrieve existing) project namespace with visibility, kind, and optional quota.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Unique namespace name." },
                    "display_name": { "type": "string" },
                    "visibility": { "type": "string", "enum": ["private", "public"] },
                    "kind": { "type": "string", "enum": ["hosted", "proxy"] },
                    "quota_gb": { "type": "integer", "minimum": 1 }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::write(true, false)),
        },
        McpTool {
            name: "neohub_list_upstreams".into(),
            description: "List configured upstream registries (Hugging Face, ModelScope, Peer NeoHub) and their health state.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::read_only()),
        },
        McpTool {
            name: "neohub_probe_upstream".into(),
            description: "Actively probe an upstream registry by UUID and return latency and health status.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "upstream_id": { "type": "string", "description": "Upstream UUID." }
                },
                "required": ["upstream_id"],
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::read_only()),
        },
        McpTool {
            name: "neohub_list_tokens".into(),
            description: "List issued access token metadata (name, prefix, scopes, expiry). Secret token values are never returned.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::read_only()),
        },
        McpTool {
            name: "neohub_run_gc".into(),
            description: "Trigger an LRU garbage collection cycle on unpinned CAS blobs and stale staging files.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::write(false, true)),
        },
        McpTool {
            name: "neohub_list_audit_events".into(),
            description: "List recent audit events with optional action filter (e.g. repo.pull, repo.push, token.issue).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500 }
                },
                "additionalProperties": false
            }),
            annotations: Some(McpToolAnnotations::read_only()),
        },
    ]
}

pub fn neohub_mcp_resources() -> Vec<McpResource> {
    vec![
        McpResource {
            uri: "neohub://dashboard".into(),
            name: "NeoHub Dashboard".into(),
            description: "Live cache hit ratio, egress savings, storage watermark, and job counts."
                .into(),
            mime_type: "application/json".into(),
        },
        McpResource {
            uri: "neohub://repos".into(),
            name: "NeoHub Repositories".into(),
            description: "List of cached and privately hosted repositories.".into(),
            mime_type: "application/json".into(),
        },
        McpResource {
            uri: "neohub://upstreams".into(),
            name: "NeoHub Upstreams".into(),
            description: "Configured upstream registries and current health state.".into(),
            mime_type: "application/json".into(),
        },
        McpResource {
            uri: "neohub://sync-jobs".into(),
            name: "NeoHub Sync Jobs".into(),
            description: "Recent prewarm and replication jobs.".into(),
            mime_type: "application/json".into(),
        },
    ]
}

pub fn neohub_mcp_resource_templates() -> Vec<McpResourceTemplate> {
    vec![McpResourceTemplate {
        uri_template: "neohub://repos/{namespace}/{repo}".into(),
        name: "NeoHub Repository Status".into(),
        description: "Cache status, pin state, and hardware/VRAM profile for a specific model."
            .into(),
        mime_type: "application/json".into(),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn mcp_tools_are_unique_with_object_schemas() {
        let tools = neohub_mcp_tools();
        assert_eq!(tools.len(), 16);
        let mut seen = HashSet::new();
        for t in &tools {
            assert!(seen.insert(&t.name), "duplicate tool name: {}", t.name);
            assert_eq!(t.input_schema["type"], "object");
        }
    }

    #[test]
    fn mcp_protocol_negotiation_and_rpc_roundtrip() {
        assert_eq!(negotiate_protocol_version(Some("2024-11-05")), "2024-11-05");
        assert_eq!(negotiate_protocol_version(Some("2025-03-26")), "2025-03-26");
        assert_eq!(
            negotiate_protocol_version(Some("1999-01-01")),
            MCP_PROTOCOL_VERSION
        );
        assert_eq!(negotiate_protocol_version(None), MCP_PROTOCOL_VERSION);

        let ok = JsonRpcResponse::ok(
            json!(1),
            initialize_result("neohub", "0.1.0", MCP_PROTOCOL_VERSION),
        );
        let encoded = serde_json::to_string(&ok).expect("serialize ok");
        assert!(encoded.contains("\"jsonrpc\":\"2.0\""));
        assert!(!encoded.contains("\"error\""));

        let err = JsonRpcResponse::err(json!(2), METHOD_NOT_FOUND, "nope");
        let encoded_err = serde_json::to_string(&err).expect("serialize err");
        assert!(encoded_err.contains("-32601"));
        assert!(!encoded_err.contains("\"result\""));
    }
}
