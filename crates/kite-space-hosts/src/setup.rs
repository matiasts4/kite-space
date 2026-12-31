use crate::matrix::{detect_host_matrix, zed_settings_path, HostKind, SetupMode};
use kite_space_core::error::{Result, SpaceError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupRequest {
    pub home_dir: PathBuf,
    pub repo_root: Option<PathBuf>,
    #[serde(default)]
    pub hosts: Vec<HostKind>,
    #[serde(default)]
    pub mode: SetupMode,
    #[serde(default = "default_binary")]
    pub binary: String,
    #[serde(default)]
    pub dry_run: bool,
}

fn default_binary() -> String {
    "kite-space".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupActionKind {
    Create,
    Update,
    Unchanged,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    pub host: HostKind,
    pub path: String,
    pub action: SetupActionKind,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SetupReport {
    pub mode: SetupMode,
    pub dry_run: bool,
    pub backup_id: Option<String>,
    pub backup_dir: Option<String>,
    pub hosts_processed: Vec<HostKind>,
    pub changes: Vec<FileChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BackupFileEntry {
    pub path: String,
    pub existed: bool,
    pub backup_file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BackupManifest {
    pub backup_id: String,
    pub created_at: u64,
    pub entries: Vec<BackupFileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RollbackReport {
    pub backup_id: String,
    pub restored_files: Vec<String>,
    pub removed_files: Vec<String>,
}

struct PlannedWrite {
    host: HostKind,
    path: PathBuf,
    content: String,
    detail: String,
}

fn unix_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn make_backup_id(backups_root: &Path) -> String {
    let ts = unix_timestamp_secs();
    let base = format!("backup-{ts}");
    if !backups_root.join(&base).exists() {
        return base;
    }
    for n in 1..1000u32 {
        let candidate = format!("{base}-{n}");
        if !backups_root.join(&candidate).exists() {
            return candidate;
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{base}-{nanos}")
}

fn read_json_object(path: &Path) -> Result<serde_json::Map<String, Value>> {
    if !path.is_file() {
        return Ok(serde_json::Map::new());
    }
    let raw = std::fs::read_to_string(path)?;
    if raw.trim().is_empty() {
        return Ok(serde_json::Map::new());
    }
    let val: Value = serde_json::from_str(&raw)
        .map_err(|e| SpaceError::invalid(format!("invalid JSON in {}: {e}", path.display())))?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err(SpaceError::invalid(format!(
            "expected JSON object at root of {}",
            path.display()
        ))),
    }
}

fn ensure_claude_hook_event(
    hooks_obj: &mut serde_json::Map<String, Value>,
    event: &str,
    command: &str,
) {
    let arr = hooks_obj
        .entry(event.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    if !arr.is_array() {
        *arr = Value::Array(Vec::new());
    }
    let list = arr.as_array_mut().expect("ensured array");
    let already_wired = list.iter().any(|entry| entry.to_string().contains(command));
    if !already_wired {
        list.push(json!({
            "hooks": [{
                "type": "command",
                "command": command
            }]
        }));
    }
}

pub(crate) fn claude_hooks_value(binary: &str) -> Value {
    json!({
        "WorktreeCreate": [{
            "hooks": [{
                "type": "command",
                "command": format!("{binary} hook claude worktree-create")
            }]
        }],
        "WorktreeRemove": [{
            "hooks": [{
                "type": "command",
                "command": format!("{binary} hook claude worktree-remove")
            }]
        }],
        "SubagentStart": [{
            "hooks": [{
                "type": "command",
                "command": format!("{binary} hook subagent-start")
            }]
        }],
        "PostToolUse": [{
            "hooks": [{
                "type": "command",
                "command": format!("{binary} hook post-tool-use")
            }]
        }]
    })
}

pub(crate) fn opencode_plugin_source(binary: &str) -> String {
    format!(
        r#"// KiteSpace lifecycle hook plugin for OpenCode (generated by kite-space setup).
import {{ execFileSync }} from "node:child_process";

const BINARY = "{binary}";

function invokeHook(args: string[], payload: unknown): string | null {{
  try {{
    return execFileSync(BINARY, args, {{
      input: JSON.stringify(payload),
      encoding: "utf8",
      windowsHide: true,
      timeout: 5000,
    }}).trim();
  }} catch {{
    return null;
  }}
}}

export default {{
  name: "kite-space",
  async onSubagentStart(ctx: {{ cwd: string; sessionId?: string; txId?: string }}) {{
    const out = invokeHook(["hook", "subagent-start"], {{
      cwd: ctx.cwd,
      session_id: ctx.sessionId,
      tx_id: ctx.txId,
    }});
    return out && out !== "{{}}" ? JSON.parse(out) : null;
  }},
  async onPostToolUse(ctx: {{ cwd: string; toolName?: string; toolInput?: unknown }}) {{
    const out = invokeHook(["hook", "post-tool-use"], {{
      cwd: ctx.cwd,
      tool_name: ctx.toolName,
      tool_input: ctx.toolInput,
    }});
    return out && out !== "{{}}" ? JSON.parse(out) : null;
  }},
}};
"#
    )
}

fn plan_claude(home_dir: &Path, mode: SetupMode, binary: &str) -> Result<Vec<PlannedWrite>> {
    let path = home_dir.join(".claude").join("settings.json");
    let mut root = read_json_object(&path)?;
    let mut details = Vec::new();

    if matches!(mode, SetupMode::Optimal | SetupMode::Hooks | SetupMode::Full) {
        let hooks_val = root
            .entry("hooks".to_string())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if !hooks_val.is_object() {
            *hooks_val = Value::Object(serde_json::Map::new());
        }
        let hooks_obj = hooks_val.as_object_mut().expect("ensured object");
        ensure_claude_hook_event(
            hooks_obj,
            "WorktreeCreate",
            &format!("{binary} hook claude worktree-create"),
        );
        ensure_claude_hook_event(
            hooks_obj,
            "WorktreeRemove",
            &format!("{binary} hook claude worktree-remove"),
        );
        ensure_claude_hook_event(
            hooks_obj,
            "SubagentStart",
            &format!("{binary} hook subagent-start"),
        );
        ensure_claude_hook_event(
            hooks_obj,
            "PostToolUse",
            &format!("{binary} hook post-tool-use"),
        );
        details.push("hooks");
    }

    if matches!(mode, SetupMode::Mcp | SetupMode::Full) {
        let mcp_val = root
            .entry("mcpServers".to_string())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if !mcp_val.is_object() {
            *mcp_val = Value::Object(serde_json::Map::new());
        }
        mcp_val.as_object_mut().expect("ensured object").insert(
            "kite-space".to_string(),
            json!({
                "command": binary,
                "args": ["mcp"]
            }),
        );
        details.push("mcpServers.kite-space");
    }

    Ok(vec![PlannedWrite {
        host: HostKind::ClaudeCode,
        path,
        content: serde_json::to_string_pretty(&Value::Object(root))? + "\n",
        detail: format!("Claude Code {}", details.join(" + ")),
    }])
}

fn plan_cursor(
    home_dir: &Path,
    repo_root: Option<&Path>,
    mode: SetupMode,
    binary: &str,
) -> Result<Vec<PlannedWrite>> {
    let base_dir = repo_root
        .map(|r| r.join(".cursor"))
        .unwrap_or_else(|| home_dir.join(".cursor"));
    let mut writes = Vec::new();

    if matches!(mode, SetupMode::Optimal | SetupMode::Hooks | SetupMode::Full) {
        let wt_path = base_dir.join("worktrees.json");
        let mut wt_root = read_json_object(&wt_path)?;
        wt_root.insert(
            "setup-worktree-unix".to_string(),
            json!([format!("{binary} hook subagent-start --cwd .")]),
        );
        wt_root.insert(
            "setup-worktree-windows".to_string(),
            json!([format!("{binary} hook subagent-start --cwd .")]),
        );
        writes.push(PlannedWrite {
            host: HostKind::Cursor,
            path: wt_path,
            content: serde_json::to_string_pretty(&Value::Object(wt_root))? + "\n",
            detail: "Cursor worktrees.json".to_string(),
        });

        let hooks_path = base_dir.join("hooks.json");
        let mut hooks_root = read_json_object(&hooks_path)?;
        hooks_root.entry("version".to_string()).or_insert_with(|| json!(1));
        let hooks_val = hooks_root
            .entry("hooks".to_string())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if !hooks_val.is_object() {
            *hooks_val = Value::Object(serde_json::Map::new());
        }
        let hooks_obj = hooks_val.as_object_mut().expect("ensured object");
        hooks_obj.insert(
            "subagentStart".to_string(),
            json!([{ "command": format!("{binary} hook subagent-start") }]),
        );
        hooks_obj.insert(
            "afterFileEdit".to_string(),
            json!([{ "command": format!("{binary} hook post-tool-use") }]),
        );
        writes.push(PlannedWrite {
            host: HostKind::Cursor,
            path: hooks_path,
            content: serde_json::to_string_pretty(&Value::Object(hooks_root))? + "\n",
            detail: "Cursor hooks.json".to_string(),
        });
    }

    if matches!(mode, SetupMode::Mcp | SetupMode::Full) {
        let mcp_path = base_dir.join("mcp.json");
        let mut mcp_root = read_json_object(&mcp_path)?;
        let servers = mcp_root
            .entry("mcpServers".to_string())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if !servers.is_object() {
            *servers = Value::Object(serde_json::Map::new());
        }
        servers.as_object_mut().expect("ensured object").insert(
            "kite-space".to_string(),
            json!({
                "command": binary,
                "args": ["mcp"]
            }),
        );
        writes.push(PlannedWrite {
            host: HostKind::Cursor,
            path: mcp_path,
            content: serde_json::to_string_pretty(&Value::Object(mcp_root))? + "\n",
            detail: "Cursor mcp.json".to_string(),
        });
    }

    Ok(writes)
}

fn plan_codex(home_dir: &Path, mode: SetupMode, binary: &str) -> Result<Vec<PlannedWrite>> {
    let dir = home_dir.join(".codex");
    let mut writes = Vec::new();

    if matches!(mode, SetupMode::Optimal | SetupMode::Mcp | SetupMode::Full) {
        let cfg_path = dir.join("config.toml");
        let mut doc = if cfg_path.is_file() {
            let raw = std::fs::read_to_string(&cfg_path)?;
            if raw.trim().is_empty() {
                toml::map::Map::new()
            } else {
                toml::from_str::<toml::Value>(&raw)
                    .map_err(|e| {
                        SpaceError::invalid(format!("invalid TOML in {}: {e}", cfg_path.display()))
                    })?
                    .as_table()
                    .cloned()
                    .ok_or_else(|| {
                        SpaceError::invalid(format!(
                            "expected TOML table at root of {}",
                            cfg_path.display()
                        ))
                    })?
            }
        } else {
            toml::map::Map::new()
        };

        let mcp_entry = doc
            .entry("mcp_servers".to_string())
            .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
        if !mcp_entry.is_table() {
            *mcp_entry = toml::Value::Table(toml::map::Map::new());
        }
        let mut server = toml::map::Map::new();
        server.insert("command".to_string(), toml::Value::String(binary.to_string()));
        server.insert(
            "args".to_string(),
            toml::Value::Array(vec![toml::Value::String("mcp".to_string())]),
        );
        mcp_entry
            .as_table_mut()
            .expect("ensured table")
            .insert("kite-space".to_string(), toml::Value::Table(server));

        let serialized = toml::to_string_pretty(&toml::Value::Table(doc))
            .map_err(|e| SpaceError::invalid(format!("failed to serialize Codex TOML: {e}")))?;
        writes.push(PlannedWrite {
            host: HostKind::Codex,
            path: cfg_path,
            content: serialized,
            detail: "Codex config.toml [mcp_servers.kite-space]".to_string(),
        });
    }

    if matches!(mode, SetupMode::Optimal | SetupMode::Hooks | SetupMode::Full) {
        let hooks_path = dir.join("hooks.json");
        let mut hooks_root = read_json_object(&hooks_path)?;
        let hooks_val = hooks_root
            .entry("hooks".to_string())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if !hooks_val.is_object() {
            *hooks_val = Value::Object(serde_json::Map::new());
        }
        let hooks_obj = hooks_val.as_object_mut().expect("ensured object");
        ensure_claude_hook_event(
            hooks_obj,
            "SubagentStart",
            &format!("{binary} hook subagent-start"),
        );
        ensure_claude_hook_event(
            hooks_obj,
            "PostToolUse",
            &format!("{binary} hook post-tool-use"),
        );
        writes.push(PlannedWrite {
            host: HostKind::Codex,
            path: hooks_path,
            content: serde_json::to_string_pretty(&Value::Object(hooks_root))? + "\n",
            detail: "Codex hooks.json".to_string(),
        });
    }

    Ok(writes)
}

fn plan_chatgpt(home_dir: &Path, binary: &str) -> Result<Vec<PlannedWrite>> {
    let path = home_dir.join(".kite-space").join("chatgpt-mcp-config.json");
    let mut root = read_json_object(&path)?;
    let servers = root
        .entry("mcpServers".to_string())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if !servers.is_object() {
        *servers = Value::Object(serde_json::Map::new());
    }
    servers.as_object_mut().expect("ensured object").insert(
        "kite-space".to_string(),
        json!({
            "transport": "stdio",
            "command": binary,
            "args": ["mcp"],
            "description": "KiteSpace isolated multi-agent workspace engine"
        }),
    );
    Ok(vec![PlannedWrite {
        host: HostKind::ChatGpt,
        path,
        content: serde_json::to_string_pretty(&Value::Object(root))? + "\n",
        detail: "ChatGPT Desktop portable MCP manifest".to_string(),
    }])
}

fn plan_opencode(repo_root: Option<&Path>, mode: SetupMode, binary: &str) -> Vec<PlannedWrite> {
    if !matches!(mode, SetupMode::Optimal | SetupMode::Hooks | SetupMode::Full) {
        return Vec::new();
    }
    let Some(root) = repo_root else {
        return Vec::new();
    };
    vec![PlannedWrite {
        host: HostKind::OpenCode,
        path: root.join(".opencode").join("plugins").join("kite-space.ts"),
        content: opencode_plugin_source(binary),
        detail: "OpenCode TypeScript hook plugin".to_string(),
    }]
}

fn plan_antigravity(home_dir: &Path, binary: &str) -> Result<Vec<PlannedWrite>> {
    let path = home_dir
        .join(".gemini")
        .join("antigravity-cli")
        .join("mcp_config.json");
    let mut root = read_json_object(&path)?;
    let servers = root
        .entry("mcpServers".to_string())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if !servers.is_object() {
        *servers = Value::Object(serde_json::Map::new());
    }
    servers.as_object_mut().expect("ensured object").insert(
        "kite-space".to_string(),
        json!({
            "command": binary,
            "args": ["mcp"]
        }),
    );
    Ok(vec![PlannedWrite {
        host: HostKind::Antigravity,
        path,
        content: serde_json::to_string_pretty(&Value::Object(root))? + "\n",
        detail: "Antigravity mcpServers.kite-space".to_string(),
    }])
}

fn plan_zed(home_dir: &Path, binary: &str) -> Result<Vec<PlannedWrite>> {
    let path = zed_settings_path(home_dir);
    let mut root = read_json_object(&path)?;
    let servers = root
        .entry("context_servers".to_string())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if !servers.is_object() {
        *servers = Value::Object(serde_json::Map::new());
    }
    servers.as_object_mut().expect("ensured object").insert(
        "kite-space".to_string(),
        json!({
            "command": {
                "path": binary,
                "args": ["mcp"]
            }
        }),
    );
    Ok(vec![PlannedWrite {
        host: HostKind::Zed,
        path,
        content: serde_json::to_string_pretty(&Value::Object(root))? + "\n",
        detail: "Zed context_servers.kite-space".to_string(),
    }])
}

/// Runs non-destructive, backup-protected host setup for KiteSpace.
pub fn run_setup(req: SetupRequest) -> Result<SetupReport> {
    let binary = if req.binary.trim().is_empty() {
        default_binary()
    } else {
        req.binary.trim().to_string()
    };

    let targets: Vec<HostKind> = if req.hosts.is_empty() {
        let matrix = detect_host_matrix(&req.home_dir, req.repo_root.as_deref());
        matrix
            .entries
            .into_iter()
            .filter(|e| e.detected)
            .map(|e| e.host)
            .collect()
    } else {
        let mut seen = BTreeSet::new();
        req.hosts
            .into_iter()
            .filter(|h| seen.insert(*h))
            .collect()
    };

    let mut planned = Vec::new();
    for host in &targets {
        match host {
            HostKind::ClaudeCode => planned.extend(plan_claude(&req.home_dir, req.mode, &binary)?),
            HostKind::Cursor => {
                planned.extend(plan_cursor(
                    &req.home_dir,
                    req.repo_root.as_deref(),
                    req.mode,
                    &binary,
                )?);
            }
            HostKind::Codex => planned.extend(plan_codex(&req.home_dir, req.mode, &binary)?),
            HostKind::ChatGpt => planned.extend(plan_chatgpt(&req.home_dir, &binary)?),
            HostKind::OpenCode => {
                planned.extend(plan_opencode(req.repo_root.as_deref(), req.mode, &binary));
            }
            HostKind::Antigravity => planned.extend(plan_antigravity(&req.home_dir, &binary)?),
            HostKind::Zed => planned.extend(plan_zed(&req.home_dir, &binary)?),
        }
    }

    let mut changes = Vec::with_capacity(planned.len());
    let mut pending_mutations = Vec::new();

    for write in planned {
        let existing = std::fs::read_to_string(&write.path).ok();
        let action = match existing {
            None => SetupActionKind::Create,
            Some(ref old) if old == &write.content => SetupActionKind::Unchanged,
            Some(_) => SetupActionKind::Update,
        };
        changes.push(FileChange {
            host: write.host,
            path: write.path.to_string_lossy().to_string(),
            action,
            detail: write.detail.clone(),
        });
        if action != SetupActionKind::Unchanged {
            pending_mutations.push(write);
        }
    }

    if req.dry_run || pending_mutations.is_empty() {
        return Ok(SetupReport {
            mode: req.mode,
            dry_run: req.dry_run,
            backup_id: None,
            backup_dir: None,
            hosts_processed: targets,
            changes,
        });
    }

    let backups_root = req.home_dir.join(".kite-space").join("backups");
    let backup_id = make_backup_id(&backups_root);
    let backup_dir = backups_root.join(&backup_id);
    let files_dir = backup_dir.join("files");
    std::fs::create_dir_all(&files_dir)?;

    let mut manifest_entries = Vec::with_capacity(pending_mutations.len());
    for (idx, write) in pending_mutations.iter().enumerate() {
        let existed = write.path.is_file();
        let backup_file = if existed {
            let rel = format!("files/{idx}.bak");
            let bytes = std::fs::read(&write.path)?;
            std::fs::write(backup_dir.join(&rel), bytes)?;
            Some(rel)
        } else {
            None
        };
        manifest_entries.push(BackupFileEntry {
            path: write.path.to_string_lossy().to_string(),
            existed,
            backup_file,
        });
    }

    let manifest = BackupManifest {
        backup_id: backup_id.clone(),
        created_at: unix_timestamp_secs(),
        entries: manifest_entries,
    };
    std::fs::write(
        backup_dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)? + "\n",
    )?;

    for write in pending_mutations {
        if let Some(parent) = write.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&write.path, write.content.as_bytes())?;
    }

    Ok(SetupReport {
        mode: req.mode,
        dry_run: false,
        backup_id: Some(backup_id),
        backup_dir: Some(backup_dir.to_string_lossy().to_string()),
        hosts_processed: targets,
        changes,
    })
}

/// Restores exact original file bytes and removes newly created files from a backup manifest.
pub fn run_rollback(home_dir: &Path, backup_id: Option<&str>) -> Result<RollbackReport> {
    let backups_root = home_dir.join(".kite-space").join("backups");
    let chosen_id = match backup_id {
        Some(id) => {
            let trimmed = id.trim();
            if trimmed.is_empty()
                || trimmed.contains("..")
                || trimmed.contains('/')
                || trimmed.contains('\\')
            {
                return Err(SpaceError::invalid(format!("invalid backup_id: '{id}'")));
            }
            trimmed.to_string()
        }
        None => {
            if !backups_root.is_dir() {
                return Err(SpaceError::not_found("no KiteSpace backups found"));
            }
            let mut ids: Vec<String> = std::fs::read_dir(&backups_root)?
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir() && e.path().join("manifest.json").is_file())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            ids.sort();
            ids.pop()
                .ok_or_else(|| SpaceError::not_found("no KiteSpace backup manifests found"))?
        }
    };

    let backup_dir = backups_root.join(&chosen_id);
    let manifest_path = backup_dir.join("manifest.json");
    if !manifest_path.is_file() {
        return Err(SpaceError::not_found(format!(
            "backup manifest not found: '{}'",
            chosen_id
        )));
    }
    let manifest: BackupManifest = serde_json::from_str(&std::fs::read_to_string(&manifest_path)?)
        .map_err(|e| SpaceError::invalid(format!("invalid backup manifest: {e}")))?;

    let mut restored_files = Vec::new();
    let mut removed_files = Vec::new();

    for entry in &manifest.entries {
        let target = Path::new(&entry.path);
        if entry.existed {
            let rel = entry.backup_file.as_deref().ok_or_else(|| {
                SpaceError::invalid(format!(
                    "backup entry missing backup_file for '{}'",
                    entry.path
                ))
            })?;
            let bytes = std::fs::read(backup_dir.join(rel))?;
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(target, bytes)?;
            restored_files.push(entry.path.clone());
        } else if target.exists() {
            std::fs::remove_file(target)?;
            removed_files.push(entry.path.clone());
        }
    }

    Ok(RollbackReport {
        backup_id: chosen_id,
        restored_files,
        removed_files,
    })
}
