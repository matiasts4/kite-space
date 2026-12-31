use kite_space_core::error::{ErrorCode, Result, SpaceError};
use kite_space_core::exec::normalize_native_path;
use kite_space_core::types::{BeginRequest, DepsPolicy, OverlapSeverity, TransactionRecord};
use kite_space_core::KiteSpaceEngine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
struct ClaudeWorktreeCreateInput {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    transcript_path: Option<String>,
    cwd: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct ClaudeWorktreeRemoveInput {
    worktree_path: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    session_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct SubagentStartInput {
    cwd: String,
    #[serde(default)]
    #[allow(dead_code)]
    session_id: Option<String>,
    #[serde(default)]
    tx_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct PostToolUseInput {
    cwd: String,
    #[serde(default)]
    #[allow(dead_code)]
    tool_name: Option<String>,
    #[serde(default)]
    tool_input: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRemoveOutcome {
    pub tx_id: String,
    pub worktree_path: String,
    pub recycled: bool,
    pub removed: bool,
}

fn sanitize_id_segment(raw: &str, max_len: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_len));
    for ch in raw.chars() {
        if out.len() >= max_len {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out
        .trim_matches(|c| c == '-' || c == '.')
        .replace("..", ".");
    let trimmed = trimmed.strip_suffix(".lock").unwrap_or(&trimmed);
    if trimmed.is_empty() {
        "session".to_string()
    } else {
        trimmed.to_string()
    }
}

fn normalize_path_for_compare(raw: &str) -> String {
    let stripped = raw.trim().strip_prefix(r"\\?\").unwrap_or(raw.trim());
    let unified = stripped.replace('\\', "/");
    let trimmed = unified.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

fn path_is_within(candidate: &str, slot_root: &str) -> bool {
    let cand = normalize_path_for_compare(candidate);
    let root = normalize_path_for_compare(slot_root);
    if cand == root {
        return true;
    }
    let prefix = if root.ends_with('/') {
        root
    } else {
        format!("{root}/")
    };
    cand.starts_with(&prefix)
}

fn find_matching_tx<'a>(
    txs: &'a [TransactionRecord],
    target_path: &str,
    exact_only: bool,
) -> Option<&'a TransactionRecord> {
    let target_norm = normalize_path_for_compare(target_path);
    txs.iter().find(|tx| {
        let Some(ref ws) = tx.workspace_path else {
            return false;
        };
        if exact_only {
            normalize_path_for_compare(ws) == target_norm
        } else {
            path_is_within(target_path, ws)
        }
    })
}

/// Handles Claude Code `WorktreeCreate`.
///
/// CRITICAL CONTRACT: returns ONLY the raw canonical absolute workspace directory path
/// (zero JSON wrapper, zero extra lines, zero ANSI).
pub fn handle_claude_worktree_create(stdin_json: &str) -> Result<String> {
    let input: ClaudeWorktreeCreateInput = serde_json::from_str(stdin_json)
        .map_err(|e| SpaceError::invalid(format!("invalid WorktreeCreate JSON: {e}")))?;
    let cwd = input.cwd.trim();
    if cwd.is_empty() {
        return Err(SpaceError::invalid("WorktreeCreate requires non-empty cwd"));
    }

    let raw_label = input
        .name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or(input.session_id.as_deref().filter(|s| !s.trim().is_empty()))
        .unwrap_or("session");
    let safe_label = sanitize_id_segment(raw_label, 80);
    let agent_id = format!("claude-{safe_label}");
    let intent = format!("Claude worktree {}", raw_label.trim());

    let engine = KiteSpaceEngine::open(Path::new(cwd))?;
    let res = engine.begin(BeginRequest {
        agent_id,
        intent,
        role: Some("claude-worktree".to_string()),
        base_ref: None,
        target_ref: None,
        scope: Vec::new(),
        strategy: None,
        deps: DepsPolicy::Auto,
    })?;

    let ws_path = Path::new(&res.workspace_path);
    let canonical = std::fs::canonicalize(ws_path).unwrap_or_else(|_| ws_path.to_path_buf());
    Ok(normalize_native_path(&canonical).to_string_lossy().to_string())
}

/// Handles Claude Code `WorktreeRemove`.
///
/// If uncommitted changes exist in the matching slot, preserves the dirty slot and returns
/// `ErrorCode::Conflict` so the CLI exits non-zero instead of silently destroying edits.
pub fn handle_claude_worktree_remove(stdin_json: &str) -> Result<WorktreeRemoveOutcome> {
    let input: ClaudeWorktreeRemoveInput = serde_json::from_str(stdin_json)
        .map_err(|e| SpaceError::invalid(format!("invalid WorktreeRemove JSON: {e}")))?;
    let worktree_path = input.worktree_path.trim();
    if worktree_path.is_empty() {
        return Err(SpaceError::invalid(
            "WorktreeRemove requires non-empty worktree_path",
        ));
    }

    let open_path = input
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(worktree_path);
    let engine = KiteSpaceEngine::open(Path::new(open_path))?;
    let txs = engine.list_actionable_transactions()?;
    let tx = find_matching_tx(&txs, worktree_path, true).ok_or_else(|| {
        SpaceError::not_found(format!(
            "no active KiteSpace transaction matches worktree '{worktree_path}'"
        ))
    })?;

    match engine.abort(&tx.tx_id, false) {
        Ok(outcome) => Ok(WorktreeRemoveOutcome {
            tx_id: outcome.tx_id,
            worktree_path: worktree_path.to_string(),
            recycled: outcome.slot_recycled,
            removed: outcome.slot_removed,
        }),
        Err(err) if err.code == ErrorCode::DirtyTarget => Err(SpaceError::new(
            ErrorCode::Conflict,
            format!(
                "preserving dirty worktree '{}' for tx '{}': {}",
                worktree_path, tx.tx_id, err.message
            ),
        )),
        Err(err) => Err(err),
    }
}

/// Handles `SubagentStart`: injects <= 250-token Level 0 radar context when sibling peers exist,
/// or returns `{}` (zero noise) when none exist.
pub fn handle_subagent_start(stdin_json: &str) -> Result<Value> {
    let input: SubagentStartInput = serde_json::from_str(stdin_json)
        .map_err(|e| SpaceError::invalid(format!("invalid SubagentStart JSON: {e}")))?;
    let cwd = input.cwd.trim();
    if cwd.is_empty() {
        return Err(SpaceError::invalid("SubagentStart requires non-empty cwd"));
    }

    let engine = KiteSpaceEngine::open(Path::new(cwd))?;
    let snapshot = engine.radar(input.tx_id.as_deref(), None, Some(250))?;
    if snapshot.peers.is_empty() {
        return Ok(json!({}));
    }

    Ok(json!({
        "hookSpecificOutput": {
            "hookEventName": "SubagentStart",
            "additionalContext": snapshot.compact_text
        }
    }))
}

fn extract_tool_file_path(tool_input: Option<&Value>) -> Option<String> {
    let obj = tool_input?.as_object()?;
    for key in ["file_path", "filePath", "path"] {
        if let Some(s) = obj.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn relative_to_slot(file_path: &str, slot_root: &str) -> Option<String> {
    let file_norm = file_path.trim().strip_prefix(r"\\?\").unwrap_or(file_path.trim()).replace('\\', "/");
    let root_norm = slot_root.trim().strip_prefix(r"\\?\").unwrap_or(slot_root.trim()).replace('\\', "/");
    let file_cmp = normalize_path_for_compare(&file_norm);
    let root_cmp = normalize_path_for_compare(&root_norm);
    let prefix = if root_cmp.ends_with('/') {
        root_cmp
    } else {
        format!("{root_cmp}/")
    };
    if !file_cmp.starts_with(&prefix) {
        return None;
    }
    let rel = &file_norm[prefix.len()..];
    if rel.is_empty() {
        None
    } else {
        Some(rel.to_string())
    }
}

/// Handles `PostToolUse`: syncs the active KiteSpace slot and emits a concise advisory warning
/// only when peer overlap is detected; returns `{}` (zero noise) when clean or outside any slot.
pub fn handle_post_tool_use(stdin_json: &str) -> Result<Value> {
    let input: PostToolUseInput = serde_json::from_str(stdin_json)
        .map_err(|e| SpaceError::invalid(format!("invalid PostToolUse JSON: {e}")))?;
    let cwd = input.cwd.trim();
    if cwd.is_empty() {
        return Err(SpaceError::invalid("PostToolUse requires non-empty cwd"));
    }

    let engine = match KiteSpaceEngine::open(Path::new(cwd)) {
        Ok(e) => e,
        Err(err) if err.code == ErrorCode::NotAGitRepo => return Ok(json!({})),
        Err(err) => return Err(err),
    };

    let txs = engine.list_actionable_transactions()?;
    let edited_path = extract_tool_file_path(input.tool_input.as_ref());
    let matched_tx = edited_path
        .as_deref()
        .and_then(|fp| find_matching_tx(&txs, fp, false))
        .or_else(|| find_matching_tx(&txs, cwd, false));

    let Some(tx) = matched_tx else {
        return Ok(json!({}));
    };

    let sync = engine.sync(&tx.tx_id, &[])?;
    let mut candidate_paths = sync.touched_files;
    if let (Some(fp), Some(ws)) = (edited_path.as_deref(), tx.workspace_path.as_deref()) {
        if let Some(rel) = relative_to_slot(fp, ws) {
            if !candidate_paths.contains(&rel) {
                candidate_paths.push(rel);
            }
        }
    }

    let report = engine.check_overlap(&tx.tx_id, &candidate_paths, false)?;
    if report.severity == OverlapSeverity::None {
        return Ok(json!({}));
    }

    let mut summary_parts = Vec::new();
    if !report.path_overlaps.is_empty() {
        let paths: Vec<String> = report
            .path_overlaps
            .iter()
            .take(5)
            .map(|o| format!("{} ({})", o.path, o.peer_agent_id))
            .collect();
        summary_parts.push(format!("paths: {}", paths.join(", ")));
    }
    if !report.contract_overlaps.is_empty() {
        let contracts: Vec<String> = report
            .contract_overlaps
            .iter()
            .take(3)
            .map(|c| format!("{} ({})", c.target, c.peer_agent_id))
            .collect();
        summary_parts.push(format!("contracts: {}", contracts.join(", ")));
    }
    if !report.symbol_conflicts.is_empty() {
        let syms: Vec<String> = report.symbol_conflicts.iter().take(3).cloned().collect();
        summary_parts.push(format!("symbols: {}", syms.join(", ")));
    }

    let severity_label = match report.severity {
        OverlapSeverity::None => "none",
        OverlapSeverity::Advisory => "advisory",
        OverlapSeverity::ConflictLikely => "conflict-likely",
    };

    let context = format!(
        "KiteSpace overlap ({severity_label}): {}",
        summary_parts.join("; ")
    );

    Ok(json!({
        "hookSpecificOutput": {
            "hookEventName": "PostToolUse",
            "additionalContext": context
        }
    }))
}
