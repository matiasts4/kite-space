use crate::{emit_ok, next_val};
use kite_space_core::error::{Result, SpaceError, EXIT_OK};
use kite_space_hosts::{
    detect_host_matrix, export_plugin, format_matrix_table, handle_claude_worktree_create,
    handle_claude_worktree_remove, handle_post_tool_use, handle_subagent_start, run_rollback,
    run_setup, HostKind, SetupMode, SetupRequest,
};
use std::io::Read;
use std::path::{Path, PathBuf};

fn resolve_home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub(crate) fn cmd_matrix(repo_root: Option<&Path>, json_mode: bool) -> Result<i32> {
    let home = resolve_home_dir();
    let report = detect_host_matrix(&home, repo_root);
    let human = format_matrix_table(&report);
    Ok(emit_ok("matrix", json_mode, &report, &human))
}

pub(crate) fn cmd_setup(
    repo_root: Option<&Path>,
    args: &[String],
    json_mode: bool,
) -> Result<i32> {
    let mut hosts = Vec::new();
    let mut mode = SetupMode::Optimal;
    let mut dry_run = false;
    let mut binary = "kite-space".to_string();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host" => {
                let raw = next_val(args, i, "--host")?;
                let host = HostKind::parse(&raw)
                    .ok_or_else(|| SpaceError::invalid(format!("unknown host '{raw}'")))?;
                hosts.push(host);
                i += 2;
            }
            "--mode" => {
                let raw = next_val(args, i, "--mode")?;
                mode = SetupMode::parse(&raw)
                    .ok_or_else(|| SpaceError::invalid(format!("invalid setup mode '{raw}'")))?;
                i += 2;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            "--binary" => {
                binary = next_val(args, i, "--binary")?;
                i += 2;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for setup"
                )))
            }
        }
    }

    let report = run_setup(SetupRequest {
        home_dir: resolve_home_dir(),
        repo_root: repo_root.map(Path::to_path_buf),
        hosts,
        mode,
        binary,
        dry_run,
    })?;

    let human = format!(
        "setup mode={} dry_run={} hosts={} changes={} backup={}",
        report.mode.as_str(),
        report.dry_run,
        report.hosts_processed.len(),
        report.changes.len(),
        report.backup_id.as_deref().unwrap_or("-")
    );
    Ok(emit_ok("setup", json_mode, &report, &human))
}

pub(crate) fn cmd_rollback(args: &[String], json_mode: bool) -> Result<i32> {
    let mut backup_id: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--id" => {
                backup_id = Some(next_val(args, i, "--id")?);
                i += 2;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for rollback"
                )))
            }
        }
    }
    let report = run_rollback(&resolve_home_dir(), backup_id.as_deref())?;
    let human = format!(
        "rollback {} restored={} removed={}",
        report.backup_id,
        report.restored_files.len(),
        report.removed_files.len()
    );
    Ok(emit_ok("rollback", json_mode, &report, &human))
}

pub(crate) fn cmd_export_plugin(args: &[String], json_mode: bool) -> Result<i32> {
    let mut host: Option<HostKind> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut binary = "kite-space".to_string();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host" => {
                let raw = next_val(args, i, "--host")?;
                host = Some(
                    HostKind::parse(&raw)
                        .ok_or_else(|| SpaceError::invalid(format!("unknown host '{raw}'")))?,
                );
                i += 2;
            }
            "--out" => {
                out_dir = Some(PathBuf::from(next_val(args, i, "--out")?));
                i += 2;
            }
            "--binary" => {
                binary = next_val(args, i, "--binary")?;
                i += 2;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for export-plugin"
                )))
            }
        }
    }
    let h = host.ok_or_else(|| SpaceError::invalid("--host is required"))?;
    let out = out_dir.ok_or_else(|| SpaceError::invalid("--out is required"))?;
    let report = export_plugin(h, &out, &binary)?;
    let human = format!(
        "exported {} plugin ({} file(s)) to {}",
        report.host.as_str(),
        report.files.len(),
        report.out_dir
    );
    Ok(emit_ok("export-plugin", json_mode, &report, &human))
}

fn read_stdin_all() -> Result<String> {
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| SpaceError::invalid(format!("failed to read hook stdin: {e}")))?;
    Ok(buf)
}

pub(crate) fn cmd_hook(args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid(
            "hook requires a subcommand: claude-worktree-create | claude-worktree-remove | subagent-start | post-tool-use",
        ));
    }

    let sub = if args[0] == "claude" {
        match args.get(1).map(String::as_str) {
            Some("worktree-create") => "claude-worktree-create",
            Some("worktree-remove") => "claude-worktree-remove",
            _ => {
                return Err(SpaceError::invalid(
                    "expected `hook claude worktree-create` or `hook claude worktree-remove`",
                ))
            }
        }
    } else {
        args[0].as_str()
    };

    let stdin_json = read_stdin_all()?;

    match sub {
        // CRITICAL CONTRACT: raw absolute path ONLY on stdout, zero JSON, exit 0.
        "claude-worktree-create" => {
            let path = handle_claude_worktree_create(&stdin_json)?;
            println!("{path}");
            Ok(EXIT_OK)
        }
        "claude-worktree-remove" => {
            let out = handle_claude_worktree_remove(&stdin_json)?;
            let human = format!(
                "removed worktree {} tx={} recycled={}",
                out.worktree_path, out.tx_id, out.recycled
            );
            Ok(emit_ok("hook.claude-worktree-remove", json_mode, &out, &human))
        }
        "subagent-start" => {
            let val = handle_subagent_start(&stdin_json)?;
            println!("{}", serde_json::to_string(&val)?);
            Ok(EXIT_OK)
        }
        "post-tool-use" => {
            let val = handle_post_tool_use(&stdin_json)?;
            println!("{}", serde_json::to_string(&val)?);
            Ok(EXIT_OK)
        }
        other => Err(SpaceError::invalid(format!("unknown hook '{other}'"))),
    }
}
