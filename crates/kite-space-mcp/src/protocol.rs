use kite_space_core::exec::normalize_native_path;
use kite_space_core::types::{
    BeginRequest, ClaimKind, ClaimMode, DepsPolicy, InspectMode, LandMode, LandRequest, Strategy,
};
use kite_space_core::KiteSpaceEngine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const PROTOCOL_VERSION: &str = "2024-11-05";
pub const JSONRPC_PARSE_ERROR: i64 = -32700;
pub const JSONRPC_INVALID_REQUEST: i64 = -32600;
pub const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
pub const JSONRPC_INVALID_PARAMS: i64 = -32602;
pub const JSONRPC_INTERNAL_ERROR: i64 = -32603;
pub const JSONRPC_FORBIDDEN: i64 = -32003;

/// Controls which tools are exposed via `tools/list` and dispatched by `tools/call`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolProfile {
    /// Minimal 6-tool surface optimized for low schema token overhead.
    #[default]
    Core,
    /// Exposes the 6 core tools plus granular aliases (`space_probe`, `space_radar`, `space_pool`, `space_abort`).
    Full,
}

impl ToolProfile {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "core" | "compact" | "default" => Some(Self::Core),
            "full" | "all" => Some(Self::Full),
            _ => None,
        }
    }
}

/// Configuration for the KiteSpace MCP handler.
#[derive(Debug, Clone)]
pub struct McpServerConfig {
    pub default_repo: PathBuf,
    /// When `Some`, every tool call and resource read must resolve strictly inside
    /// one of the canonicalized allowlisted roots. An empty `Some(vec![])` denies all access.
    pub allowed_repos: Option<Vec<PathBuf>>,
    pub profile: ToolProfile,
}

impl McpServerConfig {
    pub fn new(default_repo: PathBuf) -> Self {
        Self {
            default_repo,
            allowed_repos: None,
            profile: ToolProfile::Core,
        }
    }

    pub fn with_allowed_repos(mut self, repos: Vec<PathBuf>) -> Self {
        self.allowed_repos = Some(repos);
        self
    }

    pub fn with_profile(mut self, profile: ToolProfile) -> Self {
        self.profile = profile;
        self
    }
}

/// Stateless JSON-RPC 2.0 dispatcher for KiteSpace MCP tools and resources.
#[derive(Debug, Clone)]
pub struct McpHandler {
    config: McpServerConfig,
}

impl McpHandler {
    pub fn new(config: McpServerConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &McpServerConfig {
        &self.config
    }

    /// Parses a raw JSON-RPC 2.0 message and returns an optional response value.
    /// Returns `None` for notifications (no response should be emitted).
    pub fn handle_raw(&self, raw: &str) -> Option<Value> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                return Some(error_response(
                    Value::Null,
                    JSONRPC_PARSE_ERROR,
                    format!("invalid JSON: {err}"),
                ));
            }
        };
        self.handle_value(msg)
    }

    /// Dispatches a parsed JSON-RPC 2.0 request or notification.
    pub fn handle_value(&self, msg: Value) -> Option<Value> {
        let obj = match msg.as_object() {
            Some(o) => o,
            None => {
                return Some(error_response(
                    Value::Null,
                    JSONRPC_INVALID_REQUEST,
                    "JSON-RPC message must be an object",
                ));
            }
        };

        let id = obj.get("id").cloned();
        let method = match obj.get("method").and_then(Value::as_str) {
            Some(m) => m,
            None => {
                return id.map(|req_id| {
                    error_response(req_id, JSONRPC_INVALID_REQUEST, "missing method field")
                });
            }
        };

        // Notifications never receive a response.
        if method.starts_with("notifications/") || id.is_none() {
            return None;
        }
        let req_id = id.unwrap_or(Value::Null);
        let params = obj.get("params").cloned().unwrap_or(Value::Null);

        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {},
                    "resources": {}
                },
                "serverInfo": {
                    "name": "kite-space-mcp",
                    "version": env!("CARGO_PKG_VERSION")
                }
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({
                "tools": list_tools(self.config.profile)
            })),
            "tools/call" => self.handle_tools_call(&params),
            "resources/list" => Ok(json!({
                "resources": list_resources()
            })),
            "resources/templates/list" => Ok(json!({
                "resourceTemplates": list_resource_templates()
            })),
            "resources/read" => self.handle_resources_read(&params),
            _ => Err((
                JSONRPC_METHOD_NOT_FOUND,
                format!("method not found: {method}"),
            )),
        };

        Some(match result {
            Ok(val) => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": val
            }),
            Err((code, message)) => error_response(req_id, code, message),
        })
    }

    fn resolve_engine(&self, requested_repo: Option<&str>) -> Result<KiteSpaceEngine, (i64, String)> {
        let candidate = match requested_repo.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => PathBuf::from(raw),
            None => self.config.default_repo.clone(),
        };

        if let Some(allowed) = &self.config.allowed_repos {
            let canonical_target = canonical_normalized(&candidate).map_err(|_| {
                (
                    JSONRPC_FORBIDDEN,
                    format!("forbidden repo path (cannot resolve): {}", candidate.display()),
                )
            })?;
            let permitted = allowed.iter().any(|root| {
                canonical_normalized(root)
                    .map(|canon_root| path_is_within(&canonical_target, &canon_root))
                    .unwrap_or(false)
            });
            if !permitted {
                return Err((
                    JSONRPC_FORBIDDEN,
                    format!(
                        "forbidden repo path (outside allowlist): {}",
                        candidate.display()
                    ),
                ));
            }
            return KiteSpaceEngine::open(&canonical_target)
                .map_err(|e| (JSONRPC_INTERNAL_ERROR, e.to_string()));
        }

        KiteSpaceEngine::open(&candidate).map_err(|e| (JSONRPC_INTERNAL_ERROR, e.to_string()))
    }

    fn handle_tools_call(&self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| (JSONRPC_INVALID_PARAMS, "missing tool name".to_string()))?;
        let args = params
            .get("arguments")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();

        if self.config.profile == ToolProfile::Core
            && matches!(name, "space_probe" | "space_radar" | "space_pool" | "space_abort")
        {
            return Err((
                JSONRPC_METHOD_NOT_FOUND,
                format!("tool '{name}' requires full profile"),
            ));
        }

        let repo_arg = opt_str(&args, "repo");
        let engine = self.resolve_engine(repo_arg.as_deref())?;

        let outcome = match name {
            "space_begin" => call_begin(&engine, &args),
            "space_status" => call_status(&engine, &args),
            "space_claim" => call_claim(&engine, &args),
            "space_inspect" => call_inspect(&engine, &args),
            "space_verify" => call_verify(&engine, &args),
            "space_land" => call_land(&engine, &args),
            "space_probe" => engine
                .probe()
                .map(|v| serde_json::to_value(v).unwrap_or(Value::Null))
                .map_err(|e| e.to_string()),
            "space_radar" => call_radar(&engine, &args),
            "space_pool" => call_pool(&engine, &args),
            "space_abort" => call_abort(&engine, &args),
            _ => {
                return Err((
                    JSONRPC_METHOD_NOT_FOUND,
                    format!("unknown tool: {name}"),
                ));
            }
        };

        match outcome {
            Ok(payload) => Ok(tool_ok(payload)),
            Err(err_msg) => Ok(tool_err(err_msg)),
        }
    }

    fn handle_resources_read(&self, params: &Value) -> Result<Value, (i64, String)> {
        let uri = params
            .get("uri")
            .and_then(Value::as_str)
            .ok_or_else(|| (JSONRPC_INVALID_PARAMS, "missing resource uri".to_string()))?;

        // Always enforce repo allowlist on resource reads.
        let engine = self.resolve_engine(None)?;

        match uri {
            "kitespace://radar" => {
                let snap = engine
                    .radar(None, None, None)
                    .map_err(|e| (JSONRPC_INTERNAL_ERROR, e.to_string()))?;
                Ok(json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "text/plain",
                        "text": snap.compact_text
                    }]
                }))
            }
            "kitespace://probe" => {
                let probe = engine
                    .probe()
                    .map_err(|e| (JSONRPC_INTERNAL_ERROR, e.to_string()))?;
                let pool = engine
                    .pool_status()
                    .map_err(|e| (JSONRPC_INTERNAL_ERROR, e.to_string()))?;
                let text = serde_json::to_string_pretty(&json!({
                    "probe": probe,
                    "pool": pool
                }))
                .map_err(|e| (JSONRPC_INTERNAL_ERROR, e.to_string()))?;
                Ok(json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "application/json",
                        "text": text
                    }]
                }))
            }
            other => {
                if let Some(rest) = other.strip_prefix("kitespace://tx/") {
                    if let Some(tx_id) = rest.strip_suffix("/summary") {
                        if tx_id.is_empty() || tx_id.contains('/') || tx_id.contains("..") {
                            return Err((
                                JSONRPC_INVALID_PARAMS,
                                format!("invalid tx_id in resource uri: {other}"),
                            ));
                        }
                        let inspect = engine
                            .inspect(tx_id, InspectMode::Summary, None)
                            .map_err(|e| (JSONRPC_INTERNAL_ERROR, e.to_string()))?;
                        return Ok(json!({
                            "contents": [{
                                "uri": uri,
                                "mimeType": "text/plain",
                                "text": inspect.content
                            }]
                        }));
                    }
                }
                Err((
                    JSONRPC_INVALID_PARAMS,
                    format!("unknown resource uri: {other}"),
                ))
            }
        }
    }
}

fn call_begin(
    engine: &KiteSpaceEngine,
    args: &serde_json::Map<String, Value>,
) -> Result<Value, String> {
    let agent_id = req_str(args, "agent_id")?;
    let intent = req_str(args, "intent")?;
    let strategy = match opt_str(args, "strategy") {
        Some(raw) => Some(Strategy::parse_opt(&raw).ok_or_else(|| format!("invalid strategy: {raw}"))?),
        None => None,
    };
    let deps = match opt_str(args, "deps") {
        Some(raw) => DepsPolicy::parse(&raw).ok_or_else(|| format!("invalid deps policy: {raw}"))?,
        None => DepsPolicy::Auto,
    };
    let scope = args
        .get("scope")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let req = BeginRequest {
        agent_id,
        intent,
        role: opt_str(args, "role"),
        base_ref: opt_str(args, "base_ref"),
        target_ref: opt_str(args, "target_ref"),
        scope,
        strategy,
        deps,
    };
    let res = engine.begin(req).map_err(|e| e.to_string())?;
    serde_json::to_value(res).map_err(|e| e.to_string())
}

fn call_status(
    engine: &KiteSpaceEngine,
    args: &serde_json::Map<String, Value>,
) -> Result<Value, String> {
    let mode = opt_str(args, "mode").unwrap_or_else(|| "radar".to_string());
    match mode.to_ascii_lowercase().as_str() {
        "radar" => call_radar(engine, args),
        "probe" => {
            let info = engine.probe().map_err(|e| e.to_string())?;
            serde_json::to_value(info).map_err(|e| e.to_string())
        }
        "pool" => {
            let status = engine.pool_status().map_err(|e| e.to_string())?;
            serde_json::to_value(status).map_err(|e| e.to_string())
        }
        "overlap" => {
            let tx_id = req_str(args, "tx_id")?;
            let paths = opt_str_vec(args, "paths");
            let pre_land = opt_bool(args, "pre_land").unwrap_or(false);
            let report = engine
                .check_overlap(&tx_id, &paths, pre_land)
                .map_err(|e| e.to_string())?;
            serde_json::to_value(report).map_err(|e| e.to_string())
        }
        other => Err(format!("invalid status mode: {other}")),
    }
}

fn call_radar(
    engine: &KiteSpaceEngine,
    args: &serde_json::Map<String, Value>,
) -> Result<Value, String> {
    let exclude_tx = opt_str(args, "exclude_tx");
    let since_seq = opt_i64(args, "since_seq");
    let max_tokens = opt_usize(args, "max_tokens");
    let snap = engine
        .radar(exclude_tx.as_deref(), since_seq, max_tokens)
        .map_err(|e| e.to_string())?;
    serde_json::to_value(snap).map_err(|e| e.to_string())
}

fn call_claim(
    engine: &KiteSpaceEngine,
    args: &serde_json::Map<String, Value>,
) -> Result<Value, String> {
    let action = opt_str(args, "action").unwrap_or_else(|| "claim".to_string());
    let tx_id = req_str(args, "tx_id")?;
    match action.to_ascii_lowercase().as_str() {
        "claim" => {
            let kind_raw = opt_str(args, "kind").unwrap_or_else(|| "path".to_string());
            let kind = ClaimKind::parse(&kind_raw)
                .ok_or_else(|| format!("invalid claim kind: {kind_raw}"))?;
            let target = req_str(args, "target")?;
            let mode_raw = opt_str(args, "mode").unwrap_or_else(|| "write".to_string());
            let mode = ClaimMode::parse(&mode_raw)
                .ok_or_else(|| format!("invalid claim mode: {mode_raw}"))?;
            let note = opt_str(args, "note");
            let ttl_secs = opt_i64(args, "ttl_secs");
            let rec = engine
                .claim(&tx_id, kind, &target, mode, note, ttl_secs)
                .map_err(|e| e.to_string())?;
            serde_json::to_value(rec).map_err(|e| e.to_string())
        }
        "unclaim" => {
            let claim_id = req_str(args, "claim_id")?;
            let removed = engine.unclaim(&tx_id, &claim_id).map_err(|e| e.to_string())?;
            Ok(json!({ "txId": tx_id, "claimId": claim_id, "removed": removed }))
        }
        "sync" => {
            let deltas = opt_str_vec(args, "deltas");
            let res = engine.sync(&tx_id, &deltas).map_err(|e| e.to_string())?;
            serde_json::to_value(res).map_err(|e| e.to_string())
        }
        other => Err(format!("invalid claim action: {other}")),
    }
}

fn call_inspect(
    engine: &KiteSpaceEngine,
    args: &serde_json::Map<String, Value>,
) -> Result<Value, String> {
    let tx_id = req_str(args, "tx_id")?;
    let mode_raw = opt_str(args, "mode").unwrap_or_else(|| "summary".to_string());
    let mode = match mode_raw.to_ascii_lowercase().as_str() {
        "summary" => InspectMode::Summary,
        "diff" => InspectMode::Diff,
        "file" => InspectMode::File {
            path: req_str(args, "path")?,
            start_line: opt_usize(args, "start_line"),
            end_line: opt_usize(args, "end_line"),
        },
        other => return Err(format!("invalid inspect mode: {other}")),
    };
    let max_bytes = opt_usize(args, "max_bytes");
    let res = engine
        .inspect(&tx_id, mode, max_bytes)
        .map_err(|e| e.to_string())?;
    serde_json::to_value(res).map_err(|e| e.to_string())
}

fn call_verify(
    engine: &KiteSpaceEngine,
    args: &serde_json::Map<String, Value>,
) -> Result<Value, String> {
    let tx_id = req_str(args, "tx_id")?;
    let check = req_str(args, "check")?;
    let exit_code = args
        .get("exit_code")
        .and_then(Value::as_i64)
        .ok_or_else(|| "missing integer parameter: exit_code".to_string())? as i32;
    let command = opt_str(args, "command");
    let digest = opt_str(args, "digest");
    let tx = engine
        .verify(&tx_id, &check, exit_code, command, digest)
        .map_err(|e| e.to_string())?;
    serde_json::to_value(tx).map_err(|e| e.to_string())
}

fn call_land(
    engine: &KiteSpaceEngine,
    args: &serde_json::Map<String, Value>,
) -> Result<Value, String> {
    let action = opt_str(args, "action").unwrap_or_else(|| "land".to_string());
    match action.to_ascii_lowercase().as_str() {
        "abort" => call_abort(engine, args),
        "land" => {
            let tx_id = req_str(args, "tx_id")?;
            let mode = match opt_str(args, "mode") {
                Some(raw) => LandMode::parse(&raw).ok_or_else(|| format!("invalid land mode: {raw}"))?,
                None => LandMode::RefCommit,
            };
            let req = LandRequest {
                tx_id,
                target_ref: opt_str(args, "target_ref"),
                mode,
                message: opt_str(args, "message"),
                require_evidence: opt_bool(args, "require_evidence").unwrap_or(false),
                dry_run: opt_bool(args, "dry_run").unwrap_or(false),
                keep_slot: opt_bool(args, "keep_slot").unwrap_or(false),
            };
            let res = engine.land(req).map_err(|e| e.to_string())?;
            serde_json::to_value(res).map_err(|e| e.to_string())
        }
        other => Err(format!("invalid land action: {other}")),
    }
}

fn call_abort(
    engine: &KiteSpaceEngine,
    args: &serde_json::Map<String, Value>,
) -> Result<Value, String> {
    let tx_id = req_str(args, "tx_id")?;
    let discard_dirty = opt_bool(args, "discard_dirty").unwrap_or(false);
    let res = engine
        .abort(&tx_id, discard_dirty)
        .map_err(|e| e.to_string())?;
    serde_json::to_value(res).map_err(|e| e.to_string())
}

fn call_pool(
    engine: &KiteSpaceEngine,
    args: &serde_json::Map<String, Value>,
) -> Result<Value, String> {
    let action = opt_str(args, "action").unwrap_or_else(|| "status".to_string());
    match action.to_ascii_lowercase().as_str() {
        "status" => {
            let status = engine.pool_status().map_err(|e| e.to_string())?;
            serde_json::to_value(status).map_err(|e| e.to_string())
        }
        "warm" => {
            let count = opt_usize(args, "count").unwrap_or(1);
            let slots = engine.pool_warm(count).map_err(|e| e.to_string())?;
            serde_json::to_value(slots).map_err(|e| e.to_string())
        }
        "prune" => {
            let stale_secs = opt_i64(args, "stale_secs").unwrap_or(3600);
            let res = engine.pool_prune(stale_secs).map_err(|e| e.to_string())?;
            serde_json::to_value(res).map_err(|e| e.to_string())
        }
        other => Err(format!("invalid pool action: {other}")),
    }
}

fn list_tools(profile: ToolProfile) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name": "space_begin",
            "description": "Start an isolated workspace transaction.",
            "inputSchema": {
                "type": "object",
                "required": ["agent_id", "intent"],
                "properties": {
                    "agent_id": { "type": "string" },
                    "intent": { "type": "string" },
                    "role": { "type": "string" },
                    "base_ref": { "type": "string" },
                    "target_ref": { "type": "string" },
                    "scope": { "type": "array", "items": { "type": "string" } },
                    "strategy": { "type": "string", "enum": ["cow-reflink", "overlayfs", "warm-pool", "plain-worktree"] },
                    "deps": { "type": "string", "enum": ["auto", "readonly", "none"] },
                    "repo": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "space_status",
            "description": "Query radar, overlap, probe, or warm pool status.",
            "inputSchema": {
                "type": "object",
                "required": ["mode"],
                "properties": {
                    "mode": { "type": "string", "enum": ["radar", "overlap", "probe", "pool"] },
                    "tx_id": { "type": "string" },
                    "exclude_tx": { "type": "string" },
                    "since_seq": { "type": "integer" },
                    "max_tokens": { "type": "integer" },
                    "paths": { "type": "array", "items": { "type": "string" } },
                    "pre_land": { "type": "boolean" },
                    "repo": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "space_claim",
            "description": "Claim, unclaim, or sync touched paths and public deltas.",
            "inputSchema": {
                "type": "object",
                "required": ["action", "tx_id"],
                "properties": {
                    "action": { "type": "string", "enum": ["claim", "unclaim", "sync"] },
                    "tx_id": { "type": "string" },
                    "kind": { "type": "string", "enum": ["path", "glob", "symbol"] },
                    "target": { "type": "string" },
                    "mode": { "type": "string", "enum": ["write", "read_dep", "contract"] },
                    "note": { "type": "string" },
                    "claim_id": { "type": "string" },
                    "deltas": { "type": "array", "items": { "type": "string" } },
                    "repo": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "space_inspect",
            "description": "Read a peer summary, diff, or bounded file slice.",
            "inputSchema": {
                "type": "object",
                "required": ["tx_id", "mode"],
                "properties": {
                    "tx_id": { "type": "string" },
                    "mode": { "type": "string", "enum": ["summary", "diff", "file"] },
                    "path": { "type": "string" },
                    "start_line": { "type": "integer" },
                    "end_line": { "type": "integer" },
                    "max_bytes": { "type": "integer" },
                    "repo": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "space_verify",
            "description": "Attach verification evidence to a transaction.",
            "inputSchema": {
                "type": "object",
                "required": ["tx_id", "check", "exit_code"],
                "properties": {
                    "tx_id": { "type": "string" },
                    "check": { "type": "string" },
                    "exit_code": { "type": "integer" },
                    "command": { "type": "string" },
                    "digest": { "type": "string" },
                    "repo": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "space_land",
            "description": "Land or abort a transaction.",
            "inputSchema": {
                "type": "object",
                "required": ["action", "tx_id"],
                "properties": {
                    "action": { "type": "string", "enum": ["land", "abort"] },
                    "tx_id": { "type": "string" },
                    "mode": { "type": "string", "enum": ["ref-commit", "apply-working-tree"] },
                    "target_ref": { "type": "string" },
                    "message": { "type": "string" },
                    "require_evidence": { "type": "boolean" },
                    "dry_run": { "type": "boolean" },
                    "keep_slot": { "type": "boolean" },
                    "discard_dirty": { "type": "boolean" },
                    "repo": { "type": "string" }
                }
            }
        }),
    ];

    if profile == ToolProfile::Full {
        tools.extend([
            json!({
                "name": "space_probe",
                "description": "Probe repository filesystem and isolation strategies.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "repo": { "type": "string" } }
                }
            }),
            json!({
                "name": "space_radar",
                "description": "Fetch compact active-peer radar.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "exclude_tx": { "type": "string" },
                        "since_seq": { "type": "integer" },
                        "max_tokens": { "type": "integer" },
                        "repo": { "type": "string" }
                    }
                }
            }),
            json!({
                "name": "space_pool",
                "description": "Inspect, warm, or prune pooled slots.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["status", "warm", "prune"] },
                        "count": { "type": "integer" },
                        "stale_secs": { "type": "integer" },
                        "repo": { "type": "string" }
                    }
                }
            }),
            json!({
                "name": "space_abort",
                "description": "Abort an active transaction and release its slot.",
                "inputSchema": {
                    "type": "object",
                    "required": ["tx_id"],
                    "properties": {
                        "tx_id": { "type": "string" },
                        "discard_dirty": { "type": "boolean" },
                        "repo": { "type": "string" }
                    }
                }
            }),
        ]);
    }

    tools
}

fn list_resources() -> Vec<Value> {
    vec![
        json!({
            "uri": "kitespace://radar",
            "name": "KiteSpace Radar",
            "description": "Compact Level 0 peer activity radar.",
            "mimeType": "text/plain"
        }),
        json!({
            "uri": "kitespace://probe",
            "name": "KiteSpace Probe",
            "description": "Repository probe capabilities and warm-pool status.",
            "mimeType": "application/json"
        }),
    ]
}

fn list_resource_templates() -> Vec<Value> {
    vec![json!({
        "uriTemplate": "kitespace://tx/{tx_id}/summary",
        "name": "Transaction Summary",
        "description": "Read-only summary of a peer transaction.",
        "mimeType": "text/plain"
    })]
}

fn canonical_normalized(path: &Path) -> std::io::Result<PathBuf> {
    let canon = std::fs::canonicalize(path)?;
    Ok(normalize_native_path(&canon))
}

fn path_is_within(candidate: &Path, allowed_root: &Path) -> bool {
    #[cfg(windows)]
    {
        let cand = candidate.to_string_lossy().to_ascii_lowercase();
        let root = allowed_root.to_string_lossy().to_ascii_lowercase();
        if cand == root {
            return true;
        }
        let mut prefix = root;
        if !prefix.ends_with('\\') {
            prefix.push('\\');
        }
        cand.starts_with(&prefix)
    }
    #[cfg(not(windows))]
    {
        candidate.starts_with(allowed_root)
    }
}

fn tool_ok(payload: Value) -> Value {
    let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": payload,
        "isError": false
    })
}

fn tool_err(message: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": message }],
        "isError": true
    })
}

fn error_response(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into()
        }
    })
}

fn req_str(args: &serde_json::Map<String, Value>, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("missing required string parameter: {key}"))
}

fn opt_str(args: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn opt_bool(args: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

fn opt_i64(args: &serde_json::Map<String, Value>, key: &str) -> Option<i64> {
    args.get(key).and_then(Value::as_i64)
}

fn opt_usize(args: &serde_json::Map<String, Value>, key: &str) -> Option<usize> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
}

fn opt_str_vec(args: &serde_json::Map<String, Value>, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}
