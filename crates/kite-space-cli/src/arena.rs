use crate::plumbing::sync_with_semantics;
use crate::{emit_ok, next_val, semantic_wire};
use kite_space_core::error::{Result, SpaceError};
use kite_space_core::exec::{hidden_command, resolve_ref_sha_fast};
use kite_space_core::types::{BeginRequest, DepsPolicy, OverlapSeverity};
use kite_space_core::KiteSpaceEngine;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArenaCandidate {
    pub index: usize,
    pub slug: String,
    pub tx_id: String,
    pub workspace_path: String,
    pub command: String,
    pub exit_code: i32,
    pub touched_files: Vec<String>,
    pub public_deltas: Vec<String>,
    pub verify_passed: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArenaResult {
    pub intent: String,
    pub base_sha: String,
    pub candidates: Vec<ArenaCandidate>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompareRow {
    pub tx_id: String,
    pub slug: Option<String>,
    pub state: String,
    pub touched_count: usize,
    pub touched_files: Vec<String>,
    pub public_deltas: Vec<String>,
    pub verify_passed: Option<bool>,
    pub overlap_severity: OverlapSeverity,
    pub symbol_conflicts: Vec<String>,
}

fn run_shell_cmd(cmd_str: &str, cwd: &str, env: &std::collections::BTreeMap<String, String>) -> Result<i32> {
    let mut cmd = if cfg!(windows) {
        let mut c = hidden_command("cmd");
        c.args(["/C", cmd_str]);
        c
    } else {
        let mut c = hidden_command("sh");
        c.args(["-c", cmd_str]);
        c
    };
    cmd.current_dir(cwd);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd
        .output()
        .map_err(|e| SpaceError::invalid(format!("failed to run arena command '{cmd_str}': {e}")))?;
    Ok(out.status.code().unwrap_or(-1))
}

pub(crate) fn cmd_arena(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() || args[0].starts_with('-') {
        return Err(SpaceError::invalid(
            "arena requires <intent> --run \"<cmd1>\" [--run \"<cmd2>\"...] [--verify]",
        ));
    }
    let intent = args[0].clone();
    let mut runs = Vec::new();
    let mut do_verify = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--run" => {
                runs.push(next_val(args, i, "--run")?);
                i += 2;
            }
            "--verify" => {
                do_verify = true;
                i += 1;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for arena"
                )))
            }
        }
    }

    if runs.is_empty() {
        return Err(SpaceError::invalid("arena requires at least one --run \"<cmd>\""));
    }

    let base_sha = resolve_ref_sha_fast(engine.repo_root(), engine.git_common_dir(), "HEAD")
        .ok_or_else(|| SpaceError::git("unable to resolve HEAD for arena"))?;

    let mut candidates = Vec::with_capacity(runs.len());
    let mut lines = Vec::with_capacity(runs.len() + 2);
    lines.push(format!("arena: \"{intent}\" base={}", &base_sha[..base_sha.len().min(8)]));

    for (idx, run_cmd) in runs.into_iter().enumerate() {
        let slug = format!("arena-{}", idx + 1);
        let begin = engine.begin_with_options(
            BeginRequest {
                agent_id: format!("arena-{}", idx + 1),
                intent: format!("{intent} (candidate {})", idx + 1),
                role: Some("arena".to_string()),
                base_ref: Some(base_sha.clone()),
                target_ref: None,
                scope: Vec::new(),
                strategy: None,
                deps: DepsPolicy::Auto,
            },
            Some(slug.clone()),
            None,
        )?;
        let exit_code = run_shell_cmd(&run_cmd, &begin.workspace_path, &begin.env)?;
        let sync = sync_with_semantics(engine, &begin.tx.tx_id, &[])?;
        let verify_passed = if do_verify {
            let ev = engine.run_configured_verify(&begin.tx.tx_id, None)?;
            Some(ev.iter().all(|e| e.exit_code == 0))
        } else {
            None
        };

        lines.push(format!(
            "  [{slug}] tx={} exit={} touched={} deltas={} verify={:?}",
            begin.tx.tx_id,
            exit_code,
            sync.touched_files.len(),
            sync.public_deltas.len(),
            verify_passed
        ));
        candidates.push(ArenaCandidate {
            index: idx + 1,
            slug,
            tx_id: begin.tx.tx_id,
            workspace_path: begin.workspace_path,
            command: run_cmd,
            exit_code,
            touched_files: sync.touched_files,
            public_deltas: sync.public_deltas,
            verify_passed,
        });
    }

    let result = ArenaResult {
        intent,
        base_sha,
        candidates,
    };
    Ok(emit_ok("arena", json_mode, &result, &lines.join("\n")))
}

pub(crate) fn cmd_compare(
    engine: &KiteSpaceEngine,
    args: &[String],
    json_mode: bool,
) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid("compare requires <tx1> <tx2>..."));
    }
    let mut rows = Vec::with_capacity(args.len());
    let mut lines = Vec::with_capacity(args.len() + 2);
    lines.push(format!(
        "{:<14} {:<16} {:<8} {:<8} {:<8} {:<14} {}",
        "SLUG", "TX_ID", "FILES", "DELTAS", "VERIFY", "OVERLAP", "SYM_CONFLICTS"
    ));
    lines.push("-".repeat(88));

    for raw in args {
        let tx = engine.resolve_tx_ref(Some(raw), None)?;
        let overlap = engine.check_overlap(&tx.tx_id, &[], false)?;
        let sym_conflicts = semantic_wire::compute_symbol_conflicts(engine, &tx, &tx.touched_files);
        let verify_passed = if tx.evidence.is_empty() {
            None
        } else {
            Some(tx.evidence.iter().all(|e| e.exit_code == 0))
        };
        let verify_str = match verify_passed {
            Some(true) => "pass",
            Some(false) => "fail",
            None => "-",
        };
        lines.push(format!(
            "{:<14} {:<16} {:<8} {:<8} {:<8} {:<14} {}",
            tx.slug.as_deref().unwrap_or("-"),
            tx.tx_id,
            tx.touched_files.len(),
            tx.public_deltas.len(),
            verify_str,
            format!("{:?}", overlap.severity),
            sym_conflicts.len()
        ));
        rows.push(CompareRow {
            tx_id: tx.tx_id,
            slug: tx.slug,
            state: tx.state.as_str().to_string(),
            touched_count: tx.touched_files.len(),
            touched_files: tx.touched_files,
            public_deltas: tx.public_deltas,
            verify_passed,
            overlap_severity: overlap.severity,
            symbol_conflicts: sym_conflicts,
        });
    }

    Ok(emit_ok("compare", json_mode, &rows, &lines.join("\n")))
}
