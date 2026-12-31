use crate::plumbing::{resolve_optional_tx, sync_with_semantics};
use crate::{emit_ok, next_val};
use kite_space_core::error::{Result, SpaceError};
use kite_space_core::exec::{hidden_command, run_git_checked};
use kite_space_core::types::{BeginRequest, DepsPolicy, InspectMode, Strategy};
use kite_space_core::KiteSpaceEngine;
use serde_json::json;
use std::path::Path;

pub(crate) fn cmd_up(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() || args[0].starts_with('-') {
        return Err(SpaceError::invalid("up requires <intent>"));
    }
    let intent = args[0].clone();
    let mut slug: Option<String> = None;
    let mut from_ref: Option<String> = None;
    let mut target_ref: Option<String> = None;
    let mut scope = Vec::new();
    let mut strategy: Option<Strategy> = None;
    let mut deps = DepsPolicy::Auto;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--slug" => {
                slug = Some(next_val(args, i, "--slug")?);
                i += 2;
            }
            "--from" | "--base" => {
                from_ref = Some(next_val(args, i, "--from")?);
                i += 2;
            }
            "--target" => {
                target_ref = Some(next_val(args, i, "--target")?);
                i += 2;
            }
            "--scope" => {
                scope.push(next_val(args, i, "--scope")?);
                i += 2;
            }
            "--strategy" => {
                let raw = next_val(args, i, "--strategy")?;
                if raw.eq_ignore_ascii_case("auto") {
                    strategy = None;
                } else {
                    strategy = Some(Strategy::parse_opt(&raw).ok_or_else(|| {
                        SpaceError::invalid(format!("invalid strategy '{raw}'"))
                    })?);
                }
                i += 2;
            }
            "--deps" => {
                let raw = next_val(args, i, "--deps")?;
                deps = DepsPolicy::parse(&raw)
                    .ok_or_else(|| SpaceError::invalid(format!("invalid deps policy '{raw}'")))?;
                i += 2;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for up"
                )))
            }
        }
    }

    let mut parent_tx_id: Option<String> = None;
    let resolved_base = if let Some(raw_from) = from_ref {
        if let Some(parent_ref) = raw_from.strip_prefix("tx:") {
            let parent = engine.resolve_tx_ref(Some(parent_ref), None)?;
            parent_tx_id = Some(parent.tx_id.clone());
            if let Some(ref landed_sha) = parent.landed_sha {
                Some(landed_sha.clone())
            } else if let Some(ref ws) = parent.workspace_path {
                let ws_path = Path::new(ws);
                if ws_path.is_dir() {
                    let snap = snapshot_workspace_commit(ws_path, &parent.base_sha, &parent.tx_id)?;
                    Some(snap)
                } else {
                    Some(parent.base_sha.clone())
                }
            } else {
                Some(parent.base_sha.clone())
            }
        } else {
            Some(raw_from)
        }
    } else {
        None
    };

    let req = BeginRequest {
        agent_id: current_user_agent(),
        intent,
        role: Some("user".to_string()),
        base_ref: resolved_base,
        target_ref,
        scope,
        strategy,
        deps,
    };
    let res = engine.begin_with_options(req, slug, parent_tx_id)?;
    let slug_str = res.tx.slug.as_deref().unwrap_or("-");
    let human = format!(
        "space up: slug={} tx={} strategy={} path={}",
        slug_str,
        res.tx.tx_id,
        res.tx.strategy.as_str(),
        res.workspace_path
    );
    Ok(emit_ok("up", json_mode, &res, &human))
}

fn snapshot_workspace_commit(ws_path: &Path, base_sha: &str, parent_tx_id: &str) -> Result<String> {
    let _ = run_git_checked(ws_path, &["add", "-A"])?;
    let tree = run_git_checked(ws_path, &["write-tree"])?;
    let tree = tree.trim();
    let msg = format!("kite-space snapshot for {parent_tx_id}");
    let sha = run_git_checked(
        ws_path,
        &["commit-tree", tree, "-p", base_sha, "-m", &msg],
    )?;
    Ok(sha.trim().to_string())
}

fn current_user_agent() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!("cli-{s}"))
        .unwrap_or_else(|| "cli-user".to_string())
}

pub(crate) fn cmd_ls(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    let include_all = args.iter().any(|a| a == "--all" || a == "-a");
    let txs = engine.list_transactions(include_all)?;
    let mut lines = Vec::with_capacity(txs.len() + 2);
    lines.push(format!(
        "{:<18} {:<16} {:<10} {:<5} {:<8} {}",
        "SLUG", "TX_ID", "STATE", "SLOT", "TOUCHED", "INTENT"
    ));
    lines.push("-".repeat(88));
    for tx in &txs {
        let slug = tx.slug.as_deref().unwrap_or("-");
        let slot = tx
            .slot_index
            .map(|n| n.to_string())
            .unwrap_or_else(|| "-".to_string());
        lines.push(format!(
            "{:<18} {:<16} {:<10} {:<5} {:<8} {}",
            slug,
            tx.tx_id,
            tx.state.as_str(),
            slot,
            tx.touched_files.len(),
            tx.intent
        ));
    }
    if txs.is_empty() {
        lines.push("(no spaces)".to_string());
    }
    Ok(emit_ok("ls", json_mode, &txs, &lines.join("\n")))
}

pub(crate) fn cmd_diff(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    let (tx, _) = resolve_optional_tx(engine, args)?;
    let res = engine.inspect(&tx.tx_id, InspectMode::Diff, None)?;
    Ok(emit_ok("diff", json_mode, &res, &res.content))
}

pub(crate) fn cmd_shell(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    let mut print_env = false;
    let mut positional = Vec::new();
    for a in args {
        if a == "--print-env" {
            print_env = true;
        } else {
            positional.push(a.clone());
        }
    }
    let (tx, _) = resolve_optional_tx(engine, &positional)?;
    let ws = tx
        .workspace_path
        .clone()
        .ok_or_else(|| SpaceError::not_found(format!("tx '{}' has no live workspace", tx.tx_id)))?;
    let slug = tx.slug.clone().unwrap_or_default();
    let payload = json!({
        "txId": tx.tx_id,
        "slug": tx.slug,
        "workspacePath": ws,
        "env": {
            "KITE_SPACE_TX_ID": tx.tx_id,
            "KITE_SPACE_SLOT_PATH": ws,
            "KITE_SPACE_SLUG": slug,
        }
    });
    let human = if print_env || cfg!(windows) {
        if cfg!(windows) {
            format!(
                "Set-Location '{}'\n$env:KITE_SPACE_TX_ID = '{}'\n$env:KITE_SPACE_SLOT_PATH = '{}'\n$env:KITE_SPACE_SLUG = '{}'",
                ws, tx.tx_id, ws, slug
            )
        } else {
            format!(
                "cd '{}'\nexport KITE_SPACE_TX_ID='{}'\nexport KITE_SPACE_SLOT_PATH='{}'\nexport KITE_SPACE_SLUG='{}'",
                ws, tx.tx_id, ws, slug
            )
        }
    } else {
        format!(
            "cd '{}'\nexport KITE_SPACE_TX_ID='{}'\nexport KITE_SPACE_SLOT_PATH='{}'\nexport KITE_SPACE_SLUG='{}'",
            ws, tx.tx_id, ws, slug
        )
    };
    Ok(emit_ok("shell", json_mode, &payload, &human))
}

pub(crate) fn cmd_run(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() || args[0].starts_with('-') {
        return Err(SpaceError::invalid("run requires <intent> -- <cmd...>"));
    }
    let intent = args[0].clone();
    let mut slug: Option<String> = None;
    let mut _keep = true;
    let mut cmd_parts: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--" {
            cmd_parts = args[i + 1..].to_vec();
            break;
        }
        match args[i].as_str() {
            "--slug" => {
                slug = Some(next_val(args, i, "--slug")?);
                i += 2;
            }
            "--keep" => {
                _keep = true;
                i += 1;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for run (use `--` before command)"
                )))
            }
        }
    }
    if cmd_parts.is_empty() {
        return Err(SpaceError::invalid("run requires a command after `--`"));
    }

    let begin = engine.begin_with_options(
        BeginRequest {
            agent_id: current_user_agent(),
            intent,
            role: Some("run".to_string()),
            base_ref: None,
            target_ref: None,
            scope: Vec::new(),
            strategy: None,
            deps: DepsPolicy::Auto,
        },
        slug,
        None,
    )?;

    let mut cmd = hidden_command(&cmd_parts[0]);
    cmd.args(&cmd_parts[1..]);
    cmd.current_dir(&begin.workspace_path);
    for (k, v) in &begin.env {
        cmd.env(k, v);
    }
    let output = cmd
        .output()
        .map_err(|e| SpaceError::invalid(format!("failed to run '{}': {e}", cmd_parts[0])))?;
    let exit_code = output.status.code().unwrap_or(-1);
    let sync = sync_with_semantics(engine, &begin.tx.tx_id, &[])?;

    let payload = json!({
        "txId": begin.tx.tx_id,
        "slug": begin.tx.slug,
        "workspacePath": begin.workspace_path,
        "exitCode": exit_code,
        "touchedFiles": sync.touched_files,
        "publicDeltas": sync.public_deltas,
        "stdout": String::from_utf8_lossy(&output.stdout),
        "stderr": String::from_utf8_lossy(&output.stderr),
    });
    let target_ref = begin.tx.slug.as_deref().unwrap_or(&begin.tx.tx_id);
    let human = format!(
        "run {} exit={} touched={} deltas={}\nnext: kite-space land {target_ref} | kite-space park {target_ref} | kite-space abort {}",
        begin.tx.tx_id,
        exit_code,
        sync.touched_files.len(),
        sync.public_deltas.len(),
        begin.tx.tx_id
    );
    Ok(emit_ok("run", json_mode, &payload, &human))
}

pub(crate) fn cmd_park(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    let (tx, _) = resolve_optional_tx(engine, args)?;
    let out = engine.park(&tx.tx_id)?;
    let human = format!(
        "parked {} ref={} files={} recycled={}",
        out.tx_id, out.checkpoint_ref, out.files_saved, out.slot_recycled
    );
    Ok(emit_ok("park", json_mode, &out, &human))
}

pub(crate) fn cmd_resume(
    engine: &KiteSpaceEngine,
    args: &[String],
    json_mode: bool,
) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid("resume requires <tx-or-slug>"));
    }
    let tx = engine.resolve_tx_ref(Some(&args[0]), None)?;
    let res = engine.resume(&tx.tx_id)?;
    let human = format!("resumed {} path={}", res.tx.tx_id, res.workspace_path);
    Ok(emit_ok("resume", json_mode, &res, &human))
}

pub(crate) fn cmd_rebase(
    engine: &KiteSpaceEngine,
    args: &[String],
    json_mode: bool,
) -> Result<i32> {
    let (tx, start) = resolve_optional_tx(engine, args)?;
    let mut onto_ref: Option<String> = None;
    let mut i = start;
    while i < args.len() {
        match args[i].as_str() {
            "--onto" => {
                onto_ref = Some(next_val(args, i, "--onto")?);
                i += 2;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for rebase"
                )))
            }
        }
    }
    let out = engine.rebase(&tx.tx_id, onto_ref.as_deref())?;
    let human = format!(
        "rebased {} onto={} files={} clean={}",
        out.tx_id, out.onto_ref, out.files_rebased, out.clean
    );
    Ok(emit_ok("rebase", json_mode, &out, &human))
}

pub(crate) fn cmd_doctor(engine: &KiteSpaceEngine, json_mode: bool) -> Result<i32> {
    let rep = engine.doctor()?;
    let human = format!(
        "doctor: git={} os/fs={}/{} journal={}\nslots: warm={} leased={} dirty={} broken={} orphans={}\ntxs: stale={} parked={} | config: present={} valid={} | kite-ctx={}",
        rep.git_version,
        rep.os,
        rep.filesystem,
        rep.journal_mode,
        rep.warm_slots,
        rep.leased_slots,
        rep.dirty_slots,
        rep.broken_slots,
        rep.orphan_slot_dirs.len(),
        rep.stale_tx_count,
        rep.parked_tx_count,
        rep.config_present,
        rep.config_valid,
        rep.kite_ctx_detected
    );
    Ok(emit_ok("doctor", json_mode, &rep, &human))
}

pub(crate) fn cmd_pr(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid("pr requires <number> [--remote <name>]"));
    }
    let pr_num: u64 = args[0]
        .trim_start_matches('#')
        .parse()
        .map_err(|_| SpaceError::invalid(format!("invalid PR number '{}'", args[0])))?;
    let mut remote = "origin".to_string();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--remote" => {
                remote = next_val(args, i, "--remote")?;
                i += 2;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for pr"
                )))
            }
        }
    }

    let ref_name = format!("refs/kite-space/pr/{pr_num}");
    let fetch_spec = format!("refs/pull/{pr_num}/head:{ref_name}");
    run_git_checked(engine.repo_root(), &["fetch", &remote, &fetch_spec])?;

    let res = engine.begin_with_options(
        BeginRequest {
            agent_id: current_user_agent(),
            intent: format!("Review PR #{pr_num}"),
            role: Some("pr-review".to_string()),
            base_ref: Some(ref_name),
            target_ref: None,
            scope: Vec::new(),
            strategy: None,
            deps: DepsPolicy::Auto,
        },
        Some(format!("pr-{pr_num}")),
        None,
    )?;
    let human = format!(
        "pr #{pr_num} ready: tx={} path={}",
        res.tx.tx_id, res.workspace_path
    );
    Ok(emit_ok("pr", json_mode, &res, &human))
}
