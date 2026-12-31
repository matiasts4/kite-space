use crate::{emit_ok, next_val, parse_line_range, semantic_wire};
use kite_space_core::error::{Result, SpaceError};
use kite_space_core::types::{
    BeginRequest, ClaimKind, ClaimMode, DepsPolicy, InspectMode, LandMode, LandRequest,
    OverlapSeverity, Strategy, TransactionRecord, DEFAULT_STALE_SECS,
};
use kite_space_core::KiteSpaceEngine;
use serde_json::json;
use std::collections::HashSet;

pub(crate) fn cmd_probe(engine: &KiteSpaceEngine, json_mode: bool) -> Result<i32> {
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

pub(crate) fn cmd_begin(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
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
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for begin"
                )))
            }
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

pub(crate) fn cmd_claim(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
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
                ttl_secs = Some(
                    raw.parse::<i64>()
                        .map_err(|_| SpaceError::invalid("invalid --ttl"))?,
                );
                i += 2;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for claim"
                )))
            }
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

pub(crate) fn cmd_unclaim(
    engine: &KiteSpaceEngine,
    args: &[String],
    json_mode: bool,
) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid(
            "unclaim requires <tx-id> --claim-id <id>",
        ));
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
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for unclaim"
                )))
            }
        }
    }
    let cid = claim_id.ok_or_else(|| SpaceError::invalid("--claim-id is required"))?;
    let removed = engine.unclaim(tx_id, &cid)?;
    let data = json!({ "txId": tx_id, "claimId": cid, "removed": removed });
    let human = format!("unclaim {cid}: removed={removed}");
    Ok(emit_ok("unclaim", json_mode, &data, &human))
}

pub(crate) fn resolve_optional_tx(
    engine: &KiteSpaceEngine,
    args: &[String],
) -> Result<(TransactionRecord, usize)> {
    let cwd = std::env::current_dir().ok();
    if let Some(first) = args.first() {
        if !first.starts_with('-') {
            let tx = engine.resolve_tx_ref(Some(first), cwd.as_deref())?;
            return Ok((tx, 1));
        }
    }
    let tx = engine.resolve_tx_ref(None, cwd.as_deref())?;
    Ok((tx, 0))
}

pub(crate) fn sync_with_semantics(
    engine: &KiteSpaceEngine,
    tx_id: &str,
    manual_deltas: &[String],
) -> Result<kite_space_core::types::SyncResult> {
    let first = engine.sync(tx_id, manual_deltas)?;
    let tx = engine.get_transaction(tx_id)?;
    let auto_deltas = semantic_wire::compute_public_deltas(engine, &tx, &first.touched_files);
    if auto_deltas.is_empty() {
        return Ok(first);
    }
    let mut combined: Vec<String> = manual_deltas.to_vec();
    let mut seen: HashSet<String> = combined.iter().cloned().collect();
    let mut added = false;
    for d in auto_deltas {
        if seen.insert(d.clone()) {
            combined.push(d);
            added = true;
        }
    }
    if added {
        engine.sync(tx_id, &combined)
    } else {
        Ok(first)
    }
}

pub(crate) fn cmd_sync(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    let (tx, start) = resolve_optional_tx(engine, args)?;
    let mut deltas = Vec::new();
    let mut i = start;
    while i < args.len() {
        match args[i].as_str() {
            "--delta" => {
                deltas.push(next_val(args, i, "--delta")?);
                i += 2;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for sync"
                )))
            }
        }
    }
    let res = sync_with_semantics(engine, &tx.tx_id, &deltas)?;
    let human = format!(
        "sync {} touched={} deltas={}",
        res.tx_id,
        res.touched_files.len(),
        res.public_deltas.len()
    );
    Ok(emit_ok("sync", json_mode, &res, &human))
}

pub(crate) fn cmd_radar(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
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
                    other => {
                        return Err(SpaceError::invalid(format!(
                            "invalid radar format '{other}'"
                        )))
                    }
                }
                i += 2;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for radar"
                )))
            }
        }
    }
    let snap = engine.radar(exclude.as_deref(), since_seq, max_tokens)?;
    Ok(emit_ok("radar", format_json, &snap, &snap.compact_text))
}

pub(crate) fn cmd_inspect(
    engine: &KiteSpaceEngine,
    args: &[String],
    json_mode: bool,
) -> Result<i32> {
    let (tx, start) = resolve_optional_tx(engine, args)?;
    let mut mode: Option<InspectMode> = None;
    let mut file_path: Option<String> = None;
    let mut line_range: Option<(Option<usize>, Option<usize>)> = None;
    let mut max_bytes: Option<usize> = None;

    let mut i = start;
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
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for inspect"
                )))
            }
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

    let res = engine.inspect(&tx.tx_id, final_mode, max_bytes)?;
    Ok(emit_ok("inspect", json_mode, &res, &res.content))
}

pub(crate) fn cmd_check_overlap(
    engine: &KiteSpaceEngine,
    args: &[String],
    json_mode: bool,
) -> Result<i32> {
    let (tx, start) = resolve_optional_tx(engine, args)?;
    let mut paths = Vec::new();
    let mut pre_land = false;
    let mut i = start;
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
    let mut rep = engine.check_overlap(&tx.tx_id, &paths, pre_land)?;
    let fresh_tx = engine.get_transaction(&tx.tx_id).unwrap_or(tx);
    let sym_conflicts = semantic_wire::compute_symbol_conflicts(engine, &fresh_tx, &paths);
    if !sym_conflicts.is_empty() {
        for c in sym_conflicts {
            if !rep.symbol_conflicts.contains(&c) {
                rep.symbol_conflicts.push(c);
            }
        }
        if rep.severity == OverlapSeverity::None {
            rep.severity = OverlapSeverity::ConflictLikely;
        }
    }
    let human = format!(
        "overlap {} severity={:?} path_overlaps={} contract_overlaps={} base_drift={} symbol_conflicts={}",
        rep.tx_id,
        rep.severity,
        rep.path_overlaps.len(),
        rep.contract_overlaps.len(),
        rep.base_drift.len(),
        rep.symbol_conflicts.len()
    );
    Ok(emit_ok("check-overlap", json_mode, &rep, &human))
}

pub(crate) fn cmd_verify(
    engine: &KiteSpaceEngine,
    args: &[String],
    json_mode: bool,
) -> Result<i32> {
    let (tx, start) = resolve_optional_tx(engine, args)?;
    let mut check: Option<String> = None;
    let mut exit_code: Option<i32> = None;
    let mut cmd_str: Option<String> = None;
    let mut digest: Option<String> = None;
    let mut run_configured = false;
    let mut run_check_name: Option<String> = None;

    let mut i = start;
    while i < args.len() {
        match args[i].as_str() {
            "--run" => {
                run_configured = true;
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') {
                        run_check_name = Some(next.clone());
                        i += 2;
                        continue;
                    }
                }
                i += 1;
            }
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
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for verify"
                )))
            }
        }
    }

    if run_configured {
        let evidence = engine.run_configured_verify(&tx.tx_id, run_check_name.as_deref())?;
        let passed = evidence.iter().filter(|e| e.exit_code == 0).count();
        let human = format!(
            "verified {} configured_checks={} passed={}",
            tx.tx_id,
            evidence.len(),
            passed
        );
        return Ok(emit_ok("verify", json_mode, &evidence, &human));
    }

    let check_name = check.ok_or_else(|| SpaceError::invalid("--check or --run is required"))?;
    let code = exit_code.ok_or_else(|| SpaceError::invalid("--exit-code is required"))?;
    let rec = engine.verify(&tx.tx_id, &check_name, code, cmd_str, digest)?;
    let human = format!(
        "verified {} check={} exit={} total_evidence={}",
        rec.tx_id,
        check_name,
        code,
        rec.evidence.len()
    );
    Ok(emit_ok("verify", json_mode, &rec, &human))
}

pub(crate) fn cmd_land(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    let (tx, start) = resolve_optional_tx(engine, args)?;
    let mut target_ref: Option<String> = None;
    let mut mode = LandMode::RefCommit;
    let mut message: Option<String> = None;
    let mut require_evidence = false;
    let mut dry_run = false;
    let mut keep_slot = false;
    let mut stack = false;

    let mut i = start;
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
            "--stack" => {
                stack = true;
                i += 1;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for land"
                )))
            }
        }
    }

    if stack {
        let mut chain = Vec::new();
        let mut cursor = Some(tx);
        let mut visited = HashSet::new();
        while let Some(node) = cursor {
            if !visited.insert(node.tx_id.clone()) {
                break;
            }
            let parent_id = node.parent_tx_id.clone();
            if node.state.is_live() {
                chain.push(node);
            }
            cursor = parent_id.and_then(|pid| engine.get_transaction(&pid).ok());
        }
        chain.reverse();

        let mut outcomes = Vec::with_capacity(chain.len());
        let mut summaries = Vec::with_capacity(chain.len());
        for node in chain {
            let sym_conflicts =
                semantic_wire::compute_symbol_conflicts(engine, &node, &node.touched_files);
            let msg = message
                .clone()
                .unwrap_or_else(|| format!("feat: {}", node.intent));
            let mut out = engine.land(LandRequest {
                tx_id: node.tx_id.clone(),
                target_ref: target_ref.clone(),
                mode,
                message: Some(msg),
                require_evidence,
                dry_run,
                keep_slot,
            })?;
            out.symbol_conflicts = sym_conflicts;
            summaries.push(out.summary.clone());
            outcomes.push(out);
        }
        let human = format!(
            "landed stack ({} commit(s)):\n{}",
            outcomes.len(),
            summaries.join("\n")
        );
        return Ok(emit_ok("land.stack", json_mode, &outcomes, &human));
    }

    let sym_conflicts = semantic_wire::compute_symbol_conflicts(engine, &tx, &tx.touched_files);
    let mut out = engine.land(LandRequest {
        tx_id: tx.tx_id.clone(),
        target_ref,
        mode,
        message,
        require_evidence,
        dry_run,
        keep_slot,
    })?;
    out.symbol_conflicts = sym_conflicts;
    let human = if out.symbol_conflicts.is_empty() {
        out.summary.clone()
    } else {
        format!(
            "{}\nwarning: {} semantic symbol conflict(s):\n  {}",
            out.summary,
            out.symbol_conflicts.len(),
            out.symbol_conflicts.join("\n  ")
        )
    };
    Ok(emit_ok("land", json_mode, &out, &human))
}

pub(crate) fn cmd_abort(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid("abort requires <tx-id>"));
    }
    let tx_id = &args[0];
    let mut discard_dirty = false;
    for flag in &args[1..] {
        match flag.as_str() {
            "--discard-dirty" => discard_dirty = true,
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for abort"
                )))
            }
        }
    }
    let out = engine.abort(tx_id, discard_dirty)?;
    let human = format!(
        "aborted {} recycled={} removed={}",
        out.tx_id, out.slot_recycled, out.slot_removed
    );
    Ok(emit_ok("abort", json_mode, &out, &human))
}

pub(crate) fn cmd_pool(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    if args.is_empty() {
        return Err(SpaceError::invalid(
            "pool requires a subcommand: status | warm | prune",
        ));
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
