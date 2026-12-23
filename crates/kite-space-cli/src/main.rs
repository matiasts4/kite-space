use kite_space_core::error::{ErrorCode, Result, SpaceError, EXIT_INVALID_INPUT, EXIT_OK};
use kite_space_core::types::{
    BeginRequest, ClaimKind, ClaimMode, DepsPolicy, InspectMode, LandMode, LandRequest, Strategy,
    DEFAULT_STALE_SECS, SCHEMA_VERSION,
};
use kite_space_core::KiteSpaceEngine;
use serde::Serialize;
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let json_mode = args.iter().any(|a| a == "--json");
    match run_cli(&args) {
        Ok(code) => ExitCode::from(code as u8),
        Err(err) => {
            let code = err.exit_code();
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

fn emit_ok<T: Serialize>(command: &str, json_mode: bool, data: &T, human: &str) -> i32 {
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

fn run_cli(raw_args: &[String]) -> Result<i32> {
    if raw_args.is_empty() || raw_args[0] == "--help" || raw_args[0] == "-h" || raw_args[0] == "help" {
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
    while i < raw_args.len() {
        match raw_args[i].as_str() {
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
        return Err(SpaceError::invalid("missing subcommand (run `kite-space --help`)"));
    }

    let repo_dir = repo.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let cmd = filtered[0].as_str();
    let rest = &filtered[1..];

    let engine = KiteSpaceEngine::open(&repo_dir)?;

    match cmd {
        "probe" => {
            let info = engine.probe()?;
            let human = format!(
                "repo: {}\ncommon-dir: {}\nstate-dir: {}\nos/fs: {}/{}\nrecommended: {}\nwarm-slots: {} | active-tx: {}",
                info.repo_root,
                info.git_common_dir,
                info.state_dir,
                info.os,
                info.filesystem,
                info.recommended_strategy.as_str(),
                info.warm_slots,
                info.active_transactions
            );
            Ok(emit_ok("probe", json_mode, &info, &human))
        }
        "begin" => cmd_begin(&engine, rest, json_mode),
        "claim" => cmd_claim(&engine, rest, json_mode),
        "unclaim" => cmd_unclaim(&engine, rest, json_mode),
        "sync" => cmd_sync(&engine, rest, json_mode),
        "radar" => cmd_radar(&engine, rest, json_mode),
        "inspect" => cmd_inspect(&engine, rest, json_mode),
        "check-overlap" => cmd_check_overlap(&engine, rest, json_mode),
        "verify" => cmd_verify(&engine, rest, json_mode),
        "land" => cmd_land(&engine, rest, json_mode),
        "abort" => cmd_abort(&engine, rest, json_mode),
        "pool" => cmd_pool(&engine, rest, json_mode),
        other => Err(SpaceError::new(
            ErrorCode::InvalidInput,
            format!("unknown command '{other}' (run `kite-space --help`)"),
        )),
    }
}

fn cmd_begin(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    let mut agent_id: Option<String> = None;
    let mut intent: Option<String> = None;
    let mut role: Option<String> = None;
    let mut base_ref: Option<String> = None;
    let mut target_ref: Option<String> = None;
    let mut scope: Vec<String> = Vec::new();
    let mut strategy: Option<Strategy> = None;
    let mut deps = DepsPolicy::Auto;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--agent" => {
                agent_id = Some(next_val(args, i, "--agent")?);
                i += 2;
            }
            "--intent" => {
                intent = Some(next_val(args, i, "--intent")?);
                i += 2;
            }
            "--role" => {
                role = Some(next_val(args, i, "--role")?);
                i += 2;
            }
            "--base" => {
                base_ref = Some(next_val(args, i, "--base")?);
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
            other => return Err(SpaceError::invalid(format!("unexpected flag '{other}' for begin"))),
        }
    }

    let req = BeginRequest {
        agent_id: agent_id.ok_or_else(|| SpaceError::invalid("--agent is required"))?,
        intent: intent.ok_or_else(|| SpaceError::invalid("--intent is required"))?,
        role,
        base_ref,
        target_ref,
        scope,
        strategy,
        deps,
    };
    let res = engine.begin(req)?;
    let human = format!(
        "tx={} strategy={} reused_warm={} path={}",
        res.tx.tx_id,
        res.tx.strategy.as_str(),
        res.reused_warm_slot,
        res.workspace_path
    );
    Ok(emit_ok("begin", json_mode, &res, &human))
}

fn cmd_claim(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid("claim requires <tx-id>"));
    }
    let tx_id = &args[0];
    let mut kind_target: Option<(ClaimKind, String)> = None;
    let mut mode = ClaimMode::Write;
    let mut note: Option<String> = None;
    let mut ttl_secs: Option<i64> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--path" => {
                kind_target = Some((ClaimKind::Path, next_val(args, i, "--path")?));
                i += 2;
            }
            "--glob" => {
                kind_target = Some((ClaimKind::Glob, next_val(args, i, "--glob")?));
                i += 2;
            }
            "--symbol" => {
                kind_target = Some((ClaimKind::Symbol, next_val(args, i, "--symbol")?));
                i += 2;
            }
            "--mode" => {
                let raw = next_val(args, i, "--mode")?;
                mode = ClaimMode::parse(&raw)
                    .ok_or_else(|| SpaceError::invalid(format!("invalid claim mode '{raw}'")))?;
                i += 2;
            }
            "--note" => {
                note = Some(next_val(args, i, "--note")?);
                i += 2;
            }
            "--ttl" => {
                let raw = next_val(args, i, "--ttl")?;
                ttl_secs = Some(raw.parse::<i64>().map_err(|_| SpaceError::invalid("invalid --ttl"))?);
                i += 2;
            }
            other => return Err(SpaceError::invalid(format!("unexpected flag '{other}' for claim"))),
        }
    }
    let (kind, target) = kind_target
        .ok_or_else(|| SpaceError::invalid("claim requires one of --path, --glob, or --symbol"))?;
    let claim = engine.claim(tx_id, kind, &target, mode, note, ttl_secs)?;
    let human = format!(
        "claim={} tx={} {}:{} ({})",
        claim.claim_id,
        claim.tx_id,
        claim.kind.as_str(),
        claim.target,
        claim.mode.as_str()
    );
    Ok(emit_ok("claim", json_mode, &claim, &human))
}

fn cmd_unclaim(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid("unclaim requires <tx-id> --claim-id <id>"));
    }
    let tx_id = &args[0];
    let mut claim_id: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--claim-id" => {
                claim_id = Some(next_val(args, i, "--claim-id")?);
                i += 2;
            }
            other => return Err(SpaceError::invalid(format!("unexpected flag '{other}' for unclaim"))),
        }
    }
    let cid = claim_id.ok_or_else(|| SpaceError::invalid("--claim-id is required"))?;
    let removed = engine.unclaim(tx_id, &cid)?;
    let data = json!({ "txId": tx_id, "claimId": cid, "removed": removed });
    let human = format!("unclaim {cid}: removed={removed}");
    Ok(emit_ok("unclaim", json_mode, &data, &human))
}

fn cmd_sync(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid("sync requires <tx-id>"));
    }
    let tx_id = &args[0];
    let mut deltas = Vec::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--delta" => {
                deltas.push(next_val(args, i, "--delta")?);
                i += 2;
            }
            other => return Err(SpaceError::invalid(format!("unexpected flag '{other}' for sync"))),
        }
    }
    let res = engine.sync(tx_id, &deltas)?;
    let human = format!(
        "sync {} touched={} deltas={}",
        res.tx_id,
        res.touched_files.len(),
        res.public_deltas.len()
    );
    Ok(emit_ok("sync", json_mode, &res, &human))
}

fn cmd_radar(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    let mut exclude: Option<String> = None;
    let mut since_seq: Option<i64> = None;
    let mut max_tokens: Option<usize> = None;
    let mut format_json = json_mode;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--exclude" => {
                exclude = Some(next_val(args, i, "--exclude")?);
                i += 2;
            }
            "--since-seq" => {
                let raw = next_val(args, i, "--since-seq")?;
                since_seq = Some(
                    raw.parse::<i64>()
                        .map_err(|_| SpaceError::invalid("invalid --since-seq"))?,
                );
                i += 2;
            }
            "--max-tokens" => {
                let raw = next_val(args, i, "--max-tokens")?;
                max_tokens = Some(
                    raw.parse::<usize>()
                        .map_err(|_| SpaceError::invalid("invalid --max-tokens"))?,
                );
                i += 2;
            }
            "--format" => {
                let raw = next_val(args, i, "--format")?;
                match raw.as_str() {
                    "json" => format_json = true,
                    "compact" => format_json = false,
                    other => return Err(SpaceError::invalid(format!("invalid radar format '{other}'"))),
                }
                i += 2;
            }
            other => return Err(SpaceError::invalid(format!("unexpected flag '{other}' for radar"))),
        }
    }
    let snap = engine.radar(exclude.as_deref(), since_seq, max_tokens)?;
    Ok(emit_ok("radar", format_json, &snap, &snap.compact_text))
}

fn cmd_inspect(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid("inspect requires <tx-id>"));
    }
    let tx_id = &args[0];
    let mut mode: Option<InspectMode> = None;
    let mut file_path: Option<String> = None;
    let mut line_range: Option<(Option<usize>, Option<usize>)> = None;
    let mut max_bytes: Option<usize> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--summary" => {
                mode = Some(InspectMode::Summary);
                i += 1;
            }
            "--diff" => {
                mode = Some(InspectMode::Diff);
                i += 1;
            }
            "--file" => {
                file_path = Some(next_val(args, i, "--file")?);
                i += 2;
            }
            "--lines" => {
                let raw = next_val(args, i, "--lines")?;
                line_range = Some(parse_line_range(&raw)?);
                i += 2;
            }
            "--max-bytes" => {
                let raw = next_val(args, i, "--max-bytes")?;
                max_bytes = Some(
                    raw.parse::<usize>()
                        .map_err(|_| SpaceError::invalid("invalid --max-bytes"))?,
                );
                i += 2;
            }
            other => return Err(SpaceError::invalid(format!("unexpected flag '{other}' for inspect"))),
        }
    }

    let final_mode = if let Some(p) = file_path {
        let (start_line, end_line) = line_range.unwrap_or((None, None));
        InspectMode::File {
            path: p,
            start_line,
            end_line,
        }
    } else {
        mode.unwrap_or(InspectMode::Summary)
    };

    let res = engine.inspect(tx_id, final_mode, max_bytes)?;
    Ok(emit_ok("inspect", json_mode, &res, &res.content))
}

fn cmd_check_overlap(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid("check-overlap requires <tx-id>"));
    }
    let tx_id = &args[0];
    let mut paths = Vec::new();
    let mut pre_land = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--paths" | "--path" => {
                let raw = next_val(args, i, "--paths")?;
                for part in raw.split(',').filter(|s| !s.trim().is_empty()) {
                    paths.push(part.trim().to_string());
                }
                i += 2;
            }
            "--pre-land" => {
                pre_land = true;
                i += 1;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for check-overlap"
                )))
            }
        }
    }
    let rep = engine.check_overlap(tx_id, &paths, pre_land)?;
    let human = format!(
        "overlap {} severity={:?} path_overlaps={} contract_overlaps={} base_drift={}",
        rep.tx_id,
        rep.severity,
        rep.path_overlaps.len(),
        rep.contract_overlaps.len(),
        rep.base_drift.len()
    );
    Ok(emit_ok("check-overlap", json_mode, &rep, &human))
}

fn cmd_verify(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid("verify requires <tx-id>"));
    }
    let tx_id = &args[0];
    let mut check: Option<String> = None;
    let mut exit_code: Option<i32> = None;
    let mut cmd_str: Option<String> = None;
    let mut digest: Option<String> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--check" => {
                check = Some(next_val(args, i, "--check")?);
                i += 2;
            }
            "--exit-code" => {
                let raw = next_val(args, i, "--exit-code")?;
                exit_code = Some(
                    raw.parse::<i32>()
                        .map_err(|_| SpaceError::invalid("invalid --exit-code"))?,
                );
                i += 2;
            }
            "--cmd" => {
                cmd_str = Some(next_val(args, i, "--cmd")?);
                i += 2;
            }
            "--digest" => {
                digest = Some(next_val(args, i, "--digest")?);
                i += 2;
            }
            other => return Err(SpaceError::invalid(format!("unexpected flag '{other}' for verify"))),
        }
    }
    let check_name = check.ok_or_else(|| SpaceError::invalid("--check is required"))?;
    let code = exit_code.ok_or_else(|| SpaceError::invalid("--exit-code is required"))?;
    let rec = engine.verify(tx_id, &check_name, code, cmd_str, digest)?;
    let human = format!(
        "verified {} check={} exit={} total_evidence={}",
        rec.tx_id,
        check_name,
        code,
        rec.evidence.len()
    );
    Ok(emit_ok("verify", json_mode, &rec, &human))
}

fn cmd_land(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid("land requires <tx-id>"));
    }
    let tx_id = args[0].clone();
    let mut target_ref: Option<String> = None;
    let mut mode = LandMode::RefCommit;
    let mut message: Option<String> = None;
    let mut require_evidence = false;
    let mut dry_run = false;
    let mut keep_slot = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--target" => {
                target_ref = Some(next_val(args, i, "--target")?);
                i += 2;
            }
            "--mode" => {
                let raw = next_val(args, i, "--mode")?;
                mode = LandMode::parse(&raw)
                    .ok_or_else(|| SpaceError::invalid(format!("invalid land mode '{raw}'")))?;
                i += 2;
            }
            "--message" | "-m" => {
                message = Some(next_val(args, i, "--message")?);
                i += 2;
            }
            "--require-evidence" => {
                require_evidence = true;
                i += 1;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            "--keep-slot" => {
                keep_slot = true;
                i += 1;
            }
            other => return Err(SpaceError::invalid(format!("unexpected flag '{other}' for land"))),
        }
    }

    let out = engine.land(LandRequest {
        tx_id,
        target_ref,
        mode,
        message,
        require_evidence,
        dry_run,
        keep_slot,
    })?;
    Ok(emit_ok("land", json_mode, &out, &out.summary))
}

fn cmd_abort(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid("abort requires <tx-id>"));
    }
    let tx_id = &args[0];
    let mut discard_dirty = false;
    for flag in &args[1..] {
        match flag.as_str() {
            "--discard-dirty" => discard_dirty = true,
            other => return Err(SpaceError::invalid(format!("unexpected flag '{other}' for abort"))),
        }
    }
    let out = engine.abort(tx_id, discard_dirty)?;
    let human = format!(
        "aborted {} recycled={} removed={}",
        out.tx_id, out.slot_recycled, out.slot_removed
    );
    Ok(emit_ok("abort", json_mode, &out, &human))
}

fn cmd_pool(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid("pool requires a subcommand: status | warm | prune"));
    }
    match args[0].as_str() {
        "status" => {
            let st = engine.pool_status()?;
            let human = format!(
                "pool warm={} leased={} dirty={} broken={}",
                st.warm, st.leased, st.dirty, st.broken
            );
            Ok(emit_ok("pool.status", json_mode, &st, &human))
        }
        "warm" => {
            let mut count = 1usize;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--count" => {
                        let raw = next_val(args, i, "--count")?;
                        count = raw
                            .parse::<usize>()
                            .map_err(|_| SpaceError::invalid("invalid --count"))?;
                        i += 2;
                    }
                    other => {
                        return Err(SpaceError::invalid(format!(
                            "unexpected flag '{other}' for pool warm"
                        )))
                    }
                }
            }
            let slots = engine.pool_warm(count)?;
            let human = format!("warmed {} slot(s)", slots.len());
            Ok(emit_ok("pool.warm", json_mode, &slots, &human))
        }
        "prune" => {
            let mut stale_secs = DEFAULT_STALE_SECS;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--stale-secs" => {
                        let raw = next_val(args, i, "--stale-secs")?;
                        stale_secs = raw
                            .parse::<i64>()
                            .map_err(|_| SpaceError::invalid("invalid --stale-secs"))?;
                        i += 2;
                    }
                    other => {
                        return Err(SpaceError::invalid(format!(
                            "unexpected flag '{other}' for pool prune"
                        )))
                    }
                }
            }
            let res = engine.pool_prune(stale_secs)?;
            let human = format!(
                "pruned stale={} recycled={} removed={}",
                res.stale_transactions_marked, res.slots_recycled, res.slots_removed
            );
            Ok(emit_ok("pool.prune", json_mode, &res, &human))
        }
        other => Err(SpaceError::invalid(format!(
            "unknown pool subcommand '{other}' (expected status|warm|prune)"
        ))),
    }
}

fn next_val(args: &[String], idx: usize, flag: &str) -> Result<String> {
    args.get(idx + 1)
        .cloned()
        .ok_or_else(|| SpaceError::invalid(format!("flag {flag} requires a value")))
}

fn parse_line_range(raw: &str) -> Result<(Option<usize>, Option<usize>)> {
    let trimmed = raw.trim();
    if let Some((a, b)) = trimmed.split_once('-') {
        let start = if a.is_empty() {
            None
        } else {
            Some(a.parse::<usize>().map_err(|_| SpaceError::invalid("invalid --lines start"))?)
        };
        let end = if b.is_empty() {
            None
        } else {
            Some(b.parse::<usize>().map_err(|_| SpaceError::invalid("invalid --lines end"))?)
        };
        Ok((start, end))
    } else {
        let n = trimmed
            .parse::<usize>()
            .map_err(|_| SpaceError::invalid("invalid --lines value (expected A-B or N)"))?;
        Ok((Some(n), Some(n)))
    }
}

fn print_help() {
    let _ = EXIT_INVALID_INPUT;
    println!(
        "kite-space {} — Open Standard for Agentic Workspaces over Git\n\n\
USAGE:\n  kite-space [--repo <path>] [--json] <COMMAND> [ARGS]\n\n\
COMMANDS:\n  probe\n  begin --agent <id> --intent <text> [--role <r>] [--base <ref>] [--target <ref>] [--scope <dir>...] [--strategy auto|cow|overlay|warm-pool|plain] [--deps auto|readonly|none]\n  claim <tx-id> (--path <p> | --glob <g> | --symbol <s>) [--mode write|read_dep|contract] [--note <text>]\n  unclaim <tx-id> --claim-id <id>\n  sync <tx-id> [--delta <sig>...]\n  radar [--exclude <tx-id>] [--since-seq <N>] [--format compact|json] [--max-tokens 250]\n  inspect <tx-id> (--summary | --diff | --file <rel-path> [--lines A-B]) [--max-bytes 16384]\n  check-overlap <tx-id> [--paths <p,...>] [--pre-land]\n  verify <tx-id> --check <name> --exit-code <N> [--cmd <str>] [--digest <hash>]\n  land <tx-id> [--target <ref>] [--mode ref-commit|apply-working-tree] [--message <msg>] [--require-evidence] [--dry-run] [--keep-slot]\n  abort <tx-id> [--discard-dirty]\n  pool <status | warm --count <N> | prune [--stale-secs <N>]>",
        env!("CARGO_PKG_VERSION")
    );
}
