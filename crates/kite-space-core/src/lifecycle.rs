use crate::config::{build_slot_env, copy_env_files, load_config, load_config_diagnostics};
use crate::error::{ErrorCode, Result, SpaceError};
use crate::exec::{
    git_trimmed, program_exists, resolve_git_version, resolve_ref_sha_fast, run_git,
    run_git_checked,
};
use crate::fs_probe::detect_filesystem;
use crate::physical::{acquire_slot, pool_status, release_slot};
use crate::store::SpaceStore;
use crate::transaction::{
    capture_transaction_tree, create_commit_tree, parse_merge_tree_conflicts,
};
use crate::types::{
    BeginResult, DepsPolicy, DoctorReport, ParkOutcome, RebaseOutcome, SlotState, TxState,
};
use crate::validate::{normalize_target_ref, validate_id};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Snapshots tracked and untracked changes in the transaction slot into a commit on
/// `refs/kite-space/tx/<tx_id>/checkpoint/<n>`, marks the tx `parked`, clears `slot_id`,
/// and recycles/releases the physical slot for WarmPool reuse.
pub fn park_transaction(
    repo_root: &Path,
    state_dir: &Path,
    store: &SpaceStore,
    tx_id: &str,
) -> Result<ParkOutcome> {
    let tx_id = validate_id("tx_id", tx_id)?;
    let tx = store.get_transaction(&tx_id)?;
    if !tx.state.is_live() {
        return Err(SpaceError::invalid(format!(
            "transaction '{tx_id}' cannot be parked (state={})",
            tx.state.as_str()
        )));
    }
    let slot_path = tx
        .workspace_path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| {
            SpaceError::not_found(format!("transaction '{tx_id}' has no active workspace slot"))
        })?;

    let (_base_tree, tx_tree, files_changed) =
        capture_transaction_tree(repo_root, state_dir, &slot_path, &tx_id, &tx.base_sha)?;

    let next_num = next_checkpoint_number(repo_root, &tx_id);
    let checkpoint_ref = format!("refs/kite-space/tx/{tx_id}/checkpoint/{next_num}");
    let checkpoint_sha = create_commit_tree(
        repo_root,
        &tx_tree,
        &tx.base_sha,
        &format!("kite-space checkpoint {tx_id} #{next_num}"),
    )?;
    run_git_checked(repo_root, &["update-ref", &checkpoint_ref, &checkpoint_sha])?;

    let _ = store.update_sync(&tx_id, &files_changed, &tx.public_deltas);

    let (slot_recycled, _slot_removed) = if let Some(ref slot_id) = tx.slot_id {
        release_slot(repo_root, store, slot_id, false, true)?
    } else {
        (false, false)
    };
    store.set_tx_state(&tx_id, TxState::Parked, None, true)?;

    Ok(ParkOutcome {
        tx_id,
        slug: tx.slug,
        checkpoint_ref,
        checkpoint_sha,
        files_saved: files_changed.len(),
        slot_recycled,
    })
}

/// Acquires a fresh or warm slot at `tx.base_sha`, restores the latest checkpoint tree onto
/// the slot working tree (without altering `HEAD`), sets `state = 'active'`, reattaches `slot_id`,
/// and injects `.kitespace.toml` `.env` & `PORT` environment variables.
pub fn resume_transaction(
    repo_root: &Path,
    _git_common_dir: &Path,
    state_dir: &Path,
    store: &SpaceStore,
    tx_id: &str,
) -> Result<BeginResult> {
    let tx_id = validate_id("tx_id", tx_id)?;
    let tx = store.get_transaction(&tx_id)?;
    if tx.state != TxState::Parked {
        return Err(SpaceError::invalid(format!(
            "transaction '{tx_id}' is not parked (state={})",
            tx.state.as_str()
        )));
    }

    let checkpoint_ref = find_latest_checkpoint_ref(repo_root, &tx_id).ok_or_else(|| {
        SpaceError::not_found(format!(
            "no checkpoint ref found for parked transaction '{tx_id}'"
        ))
    })?;
    let checkpoint_tree = git_trimmed(
        repo_root,
        &["rev-parse", &format!("{checkpoint_ref}^{{tree}}")],
    )
    .ok_or_else(|| {
        SpaceError::git(format!(
            "unable to resolve tree for checkpoint ref '{checkpoint_ref}'"
        ))
    })?;

    let cfg = load_config(repo_root)?;
    let fs_name = detect_filesystem(state_dir);
    let strategy = cfg
        .as_ref()
        .and_then(|c| c.workspace.strategy)
        .unwrap_or(tx.strategy);
    let deps_policy = cfg
        .as_ref()
        .and_then(|c| c.workspace.deps)
        .unwrap_or(DepsPolicy::Auto);

    let acquired = acquire_slot(
        repo_root,
        state_dir,
        store,
        &tx.base_sha,
        strategy,
        &fs_name,
        &[],
        deps_policy,
    )?;
    let slot_path = PathBuf::from(&acquired.slot.path);

    // Restore checkpoint tree into index & working tree while keeping HEAD detached at base_sha.
    if let Err(err) = run_git_checked(&slot_path, &["read-tree", "--reset", "-u", &checkpoint_tree]) {
        let _ = release_slot(repo_root, store, &acquired.slot.slot_id, false, true);
        return Err(err);
    }

    if let Some(ref c) = cfg {
        if let Err(err) = copy_env_files(repo_root, &slot_path, &c.workspace.copy_env) {
            let _ = release_slot(repo_root, store, &acquired.slot.slot_id, false, true);
            return Err(err);
        }
    }

    let slot_index = match tx.slot_index {
        Some(idx) if idx > 0 => idx,
        _ => store.allocate_slot_index()?,
    };
    store.attach_slot_to_tx(&tx_id, &acquired.slot.slot_id, slot_index, TxState::Active)?;

    let updated_tx = store.get_transaction(&tx_id)?;
    let env = build_slot_env(repo_root, state_dir, &tx_id, Some(slot_index), cfg.as_ref());

    Ok(BeginResult {
        workspace_path: acquired.slot.path,
        tx: updated_tx,
        reused_warm_slot: acquired.reused_warm_slot,
        hydrated_deps: acquired.hydrated_deps,
        env,
    })
}

/// Computes an in-memory 3-way merge of the transaction's changes onto the latest `onto_ref`
/// (default `tx.target_ref`, falling back to `HEAD` when `target_ref` does not exist yet).
/// On conflict, returns `ErrorCode::Conflict` (exit 3) leaving slot and tx completely untouched.
pub fn rebase_transaction(
    repo_root: &Path,
    git_common_dir: &Path,
    state_dir: &Path,
    store: &SpaceStore,
    tx_id: &str,
    onto_ref: Option<&str>,
) -> Result<RebaseOutcome> {
    let tx_id = validate_id("tx_id", tx_id)?;
    let tx = store.get_transaction(&tx_id)?;
    if !tx.state.is_live() {
        return Err(SpaceError::invalid(format!(
            "transaction '{tx_id}' cannot be rebased (state={})",
            tx.state.as_str()
        )));
    }
    let slot_path = tx
        .workspace_path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| {
            SpaceError::not_found(format!("transaction '{tx_id}' has no active workspace slot"))
        })?;

    let (resolved_ref, new_base_sha) = match onto_ref.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let norm = normalize_target_ref(raw)?;
            let sha = resolve_ref_sha_fast(repo_root, git_common_dir, &norm)
                .or_else(|| resolve_ref_sha_fast(repo_root, git_common_dir, raw))
                .ok_or_else(|| SpaceError::invalid(format!("unable to resolve onto ref '{raw}'")))?;
            (norm, sha)
        }
        None => {
            if let Some(sha) = resolve_ref_sha_fast(repo_root, git_common_dir, &tx.target_ref) {
                (tx.target_ref.clone(), sha)
            } else {
                let sha = resolve_ref_sha_fast(repo_root, git_common_dir, "HEAD")
                    .ok_or_else(|| SpaceError::invalid("unable to resolve HEAD for rebase"))?;
                ("HEAD".to_string(), sha)
            }
        }
    };

    if new_base_sha == tx.base_sha {
        return Ok(RebaseOutcome {
            tx_id,
            slug: tx.slug,
            onto_ref: resolved_ref,
            old_base_sha: tx.base_sha.clone(),
            new_base_sha,
            files_rebased: 0,
            clean: true,
        });
    }

    let (_base_tree, tx_tree, files_changed) =
        capture_transaction_tree(repo_root, state_dir, &slot_path, &tx_id, &tx.base_sha)?;

    if files_changed.is_empty() {
        run_git_checked(&slot_path, &["checkout", "--detach", &new_base_sha])?;
        store.set_tx_base_sha(&tx_id, &new_base_sha)?;
        if let Some(ref slot_id) = tx.slot_id {
            let _ = store.update_slot_state(slot_id, SlotState::Leased, Some(&new_base_sha), None, None);
        }
        return Ok(RebaseOutcome {
            tx_id,
            slug: tx.slug,
            onto_ref: resolved_ref,
            old_base_sha: tx.base_sha,
            new_base_sha,
            files_rebased: 0,
            clean: true,
        });
    }

    let tx_commit = create_commit_tree(
        repo_root,
        &tx_tree,
        &tx.base_sha,
        &format!("kite-space rebase snapshot {tx_id}"),
    )?;
    let merge_base_arg = format!("--merge-base={}", tx.base_sha);
    let out = run_git(
        repo_root,
        &[
            "merge-tree",
            "--write-tree",
            "--name-only",
            &merge_base_arg,
            &new_base_sha,
            &tx_commit,
        ],
    )?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        let conflicts = parse_merge_tree_conflicts(&stdout);
        return Err(SpaceError::new(
            ErrorCode::Conflict,
            format!(
                "rebase conflict for '{tx_id}' onto '{resolved_ref}' on [{}]; workspace preserved at {}",
                conflicts.join(", "),
                slot_path.display()
            ),
        )
        .with_details(json!({
            "txId": tx_id,
            "ontoRef": resolved_ref,
            "conflicts": conflicts,
            "workspacePath": slot_path.to_string_lossy(),
        })));
    }

    let merged_tree = stdout
        .lines()
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| SpaceError::git("git merge-tree returned empty tree OID"))?
        .to_string();

    // Advance slot HEAD to new_base_sha and materialize merged_tree cleanly.
    run_git_checked(&slot_path, &["read-tree", "--reset", "-u", &merged_tree])?;
    run_git_checked(&slot_path, &["update-ref", "--no-deref", "HEAD", &new_base_sha])?;

    store.set_tx_base_sha(&tx_id, &new_base_sha)?;
    let _ = store.update_sync(&tx_id, &files_changed, &tx.public_deltas);
    if let Some(ref slot_id) = tx.slot_id {
        let _ = store.update_slot_state(slot_id, SlotState::Leased, Some(&new_base_sha), None, None);
    }

    Ok(RebaseOutcome {
        tx_id,
        slug: tx.slug,
        onto_ref: resolved_ref,
        old_base_sha: tx.base_sha,
        new_base_sha,
        files_rebased: files_changed.len(),
        clean: true,
    })
}

/// Runs environment and store health diagnostics for the repository.
pub fn doctor(repo_root: &Path, state_dir: &Path, store: &SpaceStore) -> Result<DoctorReport> {
    let git_version = resolve_git_version(repo_root);
    let os = std::env::consts::OS.to_string();
    let filesystem = detect_filesystem(state_dir);
    let journal_mode = store.journal_mode().unwrap_or_else(|_| "unknown".to_string());
    let pool = pool_status(store)?;
    let (stale_tx_count, parked_tx_count) = store.tx_state_counts()?;

    let known_slot_ids: BTreeSet<String> = pool.slots.iter().map(|s| s.slot_id.clone()).collect();
    let mut orphan_slot_dirs = Vec::new();
    let slots_dir = state_dir.join("slots");
    if slots_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&slots_dir) {
            for entry in entries.flatten() {
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if !known_slot_ids.contains(&name) {
                        orphan_slot_dirs.push(name);
                    }
                }
            }
        }
        orphan_slot_dirs.sort();
    }

    let (config_present, config_valid, config_warnings) = load_config_diagnostics(repo_root);
    let kite_ctx_detected = program_exists("kite-ctx");

    Ok(DoctorReport {
        git_version,
        os,
        filesystem,
        journal_mode,
        warm_slots: pool.warm,
        leased_slots: pool.leased,
        dirty_slots: pool.dirty,
        broken_slots: pool.broken,
        orphan_slot_dirs,
        stale_tx_count,
        parked_tx_count,
        config_present,
        config_valid,
        config_warnings,
        kite_ctx_detected,
    })
}

fn next_checkpoint_number(repo_root: &Path, tx_id: &str) -> u64 {
    list_checkpoint_numbers(repo_root, tx_id)
        .into_iter()
        .max()
        .unwrap_or(0)
        + 1
}

fn find_latest_checkpoint_ref(repo_root: &Path, tx_id: &str) -> Option<String> {
    let max_n = list_checkpoint_numbers(repo_root, tx_id).into_iter().max()?;
    Some(format!("refs/kite-space/tx/{tx_id}/checkpoint/{max_n}"))
}

fn list_checkpoint_numbers(repo_root: &Path, tx_id: &str) -> Vec<u64> {
    let prefix = format!("refs/kite-space/tx/{tx_id}/checkpoint/");
    let Ok(out) = run_git(repo_root, &["for-each-ref", "--format=%(refname)", &prefix]) else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let suffix = trimmed.strip_prefix(&prefix)?;
            suffix.parse::<u64>().ok()
        })
        .collect()
}
