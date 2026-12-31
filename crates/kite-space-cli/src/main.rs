mod arena;
mod host_cmds;
mod mcp_cmds;
mod plumbing;
mod porcelain;
mod semantic_wire;
mod ui;

use kite_space_core::error::{ErrorCode, Result, SpaceError, EXIT_INVALID_INPUT, EXIT_OK};
use kite_space_core::types::SCHEMA_VERSION;
use kite_space_core::KiteSpaceEngine;
use serde::Serialize;
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let is_raw_worktree_create = is_claude_worktree_create(&args);
    let json_mode = !is_raw_worktree_create && args.iter().any(|a| a == "--json");

    match run_cli(&args) {
        Ok(code) => ExitCode::from(code as u8),
        Err(err) => {
            let code = if is_raw_worktree_create {
                EXIT_INVALID_INPUT
            } else {
                err.exit_code()
            };
            if json_mode {
                let mut err_obj = json!({
                    "code": err.code.as_str(),
                    "message": err.message,
                });
                if let Some(details) = err.details {
                    err_obj["details"] = details;
                }
                let env = json!({
                    "schemaVersion": SCHEMA_VERSION,
                    "ok": false,
                    "error": err_obj,
                });
                println!("{}", serde_json::to_string_pretty(&env).unwrap_or_default());
            } else {
                eprintln!("kite-space error [{}]: {}", err.code.as_str(), err.message);
            }
            ExitCode::from(code as u8)
        }
    }
}

fn is_claude_worktree_create(args: &[String]) -> bool {
    let non_flags: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--json")
        .collect();
    matches!(
        non_flags.as_slice(),
        ["hook", "claude-worktree-create", ..]
            | ["hook", "claude", "worktree-create", ..]
            | [.., "hook", "claude-worktree-create"]
            | [.., "hook", "claude", "worktree-create"]
    )
}

pub(crate) fn emit_ok<T: Serialize>(command: &str, json_mode: bool, data: &T, human: &str) -> i32 {
    if json_mode {
        let env = json!({
            "schemaVersion": SCHEMA_VERSION,
            "ok": true,
            "command": command,
            "data": data,
        });
        println!("{}", serde_json::to_string_pretty(&env).unwrap_or_default());
    } else {
        println!("{human}");
    }
    EXIT_OK
}

pub(crate) fn next_val(args: &[String], idx: usize, flag: &str) -> Result<String> {
    args.get(idx + 1)
        .cloned()
        .ok_or_else(|| SpaceError::invalid(format!("flag {flag} requires a value")))
}

pub(crate) fn parse_line_range(raw: &str) -> Result<(Option<usize>, Option<usize>)> {
    let trimmed = raw.trim();
    if let Some((a, b)) = trimmed.split_once('-') {
        let start = if a.is_empty() {
            None
        } else {
            Some(
                a.parse::<usize>()
                    .map_err(|_| SpaceError::invalid("invalid --lines start"))?,
            )
        };
        let end = if b.is_empty() {
            None
        } else {
            Some(
                b.parse::<usize>()
                    .map_err(|_| SpaceError::invalid("invalid --lines end"))?,
            )
        };
        Ok((start, end))
    } else {
        let n = trimmed
            .parse::<usize>()
            .map_err(|_| SpaceError::invalid("invalid --lines value (expected A-B or N)"))?;
        Ok((Some(n), Some(n)))
    }
}

fn run_cli(raw_args: &[String]) -> Result<i32> {
    if raw_args.is_empty()
        || raw_args[0] == "--help"
        || raw_args[0] == "-h"
        || raw_args[0] == "help"
    {
        print_help();
        return Ok(EXIT_OK);
    }
    if raw_args[0] == "--version" || raw_args[0] == "-V" {
        println!("kite-space {}", env!("CARGO_PKG_VERSION"));
        return Ok(EXIT_OK);
    }

    let mut repo: Option<PathBuf> = None;
    let mut json_mode = false;
    let mut filtered: Vec<String> = Vec::with_capacity(raw_args.len());
    let mut i = 0;
    let mut after_double_dash = false;
    while i < raw_args.len() {
        if after_double_dash {
            filtered.push(raw_args[i].clone());
            i += 1;
            continue;
        }
        match raw_args[i].as_str() {
            "--" => {
                after_double_dash = true;
                filtered.push(raw_args[i].clone());
                i += 1;
            }
            "--json" => {
                json_mode = true;
                i += 1;
            }
            "--repo" => {
                let val = next_val(raw_args, i, "--repo")?;
                repo = Some(PathBuf::from(val));
                i += 2;
            }
            _ => {
                filtered.push(raw_args[i].clone());
                i += 1;
            }
        }
    }

    if filtered.is_empty() {
        return Err(SpaceError::invalid(
            "missing subcommand (run `kite-space --help`)",
        ));
    }

    let cmd = filtered[0].as_str();
    let rest = &filtered[1..];
    let repo_dir = repo
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    // Commands that operate without requiring an open Git repository upfront.
    match cmd {
        "matrix" => return host_cmds::cmd_matrix(repo.as_deref(), json_mode),
        "setup" => return host_cmds::cmd_setup(repo.as_deref(), rest, json_mode),
        "rollback" => return host_cmds::cmd_rollback(rest, json_mode),
        "export-plugin" => return host_cmds::cmd_export_plugin(rest, json_mode),
        "hook" => return host_cmds::cmd_hook(rest, json_mode),
        "mcp" => return mcp_cmds::cmd_mcp(&repo_dir, rest),
        "serve" => return mcp_cmds::cmd_serve(&repo_dir, rest),
        _ => {}
    }

    let engine = KiteSpaceEngine::open(&repo_dir)?;

    match cmd {
        // v1.0 plumbing commands
        "probe" => plumbing::cmd_probe(&engine, json_mode),
        "begin" => plumbing::cmd_begin(&engine, rest, json_mode),
        "claim" => plumbing::cmd_claim(&engine, rest, json_mode),
        "unclaim" => plumbing::cmd_unclaim(&engine, rest, json_mode),
        "sync" => plumbing::cmd_sync(&engine, rest, json_mode),
        "radar" => plumbing::cmd_radar(&engine, rest, json_mode),
        "inspect" => plumbing::cmd_inspect(&engine, rest, json_mode),
        "check-overlap" => plumbing::cmd_check_overlap(&engine, rest, json_mode),
        "verify" => plumbing::cmd_verify(&engine, rest, json_mode),
        "land" => plumbing::cmd_land(&engine, rest, json_mode),
        "abort" => plumbing::cmd_abort(&engine, rest, json_mode),
        "pool" => plumbing::cmd_pool(&engine, rest, json_mode),
        // Porcelain daily commands
        "up" => porcelain::cmd_up(&engine, rest, json_mode),
        "ls" => porcelain::cmd_ls(&engine, rest, json_mode),
        "diff" => porcelain::cmd_diff(&engine, rest, json_mode),
        "shell" => porcelain::cmd_shell(&engine, rest, json_mode),
        "run" => porcelain::cmd_run(&engine, rest, json_mode),
        "park" => porcelain::cmd_park(&engine, rest, json_mode),
        "resume" => porcelain::cmd_resume(&engine, rest, json_mode),
        "rebase" => porcelain::cmd_rebase(&engine, rest, json_mode),
        "doctor" => porcelain::cmd_doctor(&engine, json_mode),
        "pr" => porcelain::cmd_pr(&engine, rest, json_mode),
        // Best-of-N arena & compare
        "arena" => arena::cmd_arena(&engine, rest, json_mode),
        "compare" => arena::cmd_compare(&engine, rest, json_mode),
        // Terminal dashboard
        "ui" => ui::cmd_ui(&engine, rest, json_mode),
        other => Err(SpaceError::new(
            ErrorCode::InvalidInput,
            format!("unknown command '{other}' (run `kite-space --help`)"),
        )),
    }
}

fn print_help() {
    println!(
        "kite-space {} — Open Standard for Agentic Workspaces over Git\n\n\
USAGE:\n  kite-space [--repo <path>] [--json] <COMMAND> [ARGS]\n\n\
PORCELAIN:\n  \
up <intent> [--slug <name>] [--from <ref|tx:<slug>>] [--target <ref>] [--scope <dir>...] [--strategy auto|cow|overlay|warm-pool|plain] [--deps auto|readonly|none]\n  \
ls [--all]\n  \
diff [tx-or-slug]\n  \
shell [tx-or-slug] [--print-env]\n  \
run <intent> [--slug <name>] [--keep] -- <cmd...>\n  \
park [tx-or-slug]\n  \
resume <tx-or-slug>\n  \
rebase [tx-or-slug] [--onto <ref>]\n  \
doctor\n  \
pr <number> [--remote <name>]\n  \
arena <intent> --run \"<cmd>\" [--run \"<cmd>\"...] [--verify]\n  \
compare <tx1> <tx2>...\n  \
ui [--once]\n\n\
HOSTS & MCP:\n  \
matrix\n  \
setup [--host <name>...] [--mode optimal|hooks|mcp|full] [--dry-run] [--binary <path>]\n  \
rollback [--id <backup-id>]\n  \
export-plugin --host <name> --out <dir> [--binary <path>]\n  \
hook <claude-worktree-create | claude-worktree-remove | subagent-start | post-tool-use>\n  \
mcp [--tools core|full] [--allow-repo <path>...]\n  \
serve --http [--bind 127.0.0.1:7842] [--token <tok>] --allow-repo <path>...\n\n\
PLUMBING (v1.0):\n  \
probe\n  \
begin --agent <id> --intent <text> [--role <r>] [--base <ref>] [--target <ref>] [--scope <dir>...] [--strategy ...] [--deps ...]\n  \
claim <tx-id> (--path <p> | --glob <g> | --symbol <s>) [--mode write|read_dep|contract] [--note <text>]\n  \
unclaim <tx-id> --claim-id <id>\n  \
sync [tx-or-slug] [--delta <sig>...]\n  \
radar [--exclude <tx-id>] [--since-seq <N>] [--format compact|json] [--max-tokens 250]\n  \
inspect <tx-id> (--summary | --diff | --file <rel-path> [--lines A-B]) [--max-bytes 16384]\n  \
check-overlap [tx-or-slug] [--paths <p,...>] [--pre-land]\n  \
verify [tx-or-slug] (--run [check-name] | --check <name> --exit-code <N> [--cmd <str>] [--digest <hash>])\n  \
land [tx-or-slug] [--stack] [--target <ref>] [--mode ref-commit|apply-working-tree] [--message <msg>] [--require-evidence] [--dry-run] [--keep-slot]\n  \
abort <tx-id> [--discard-dirty]\n  \
pool <status | warm --count <N> | prune [--stale-secs <N>]>",
        env!("CARGO_PKG_VERSION")
    );
}
