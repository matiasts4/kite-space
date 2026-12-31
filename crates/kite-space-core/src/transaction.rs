use crate::config::{
    build_slot_env, check_protected_paths, copy_env_files, load_config, run_shell_command,
};
use crate::error::{ErrorCode, Result, SpaceError};
use crate::exec::{
    git_has_author_identity, git_trimmed, normalize_native_path, resolve_ref_sha_fast,
    resolve_slot_git_dir_fast, run_git, run_git_checked, run_git_checked_with_env,
    run_git_hash_object_stdin, run_git_with_env,
};
use crate::fs_probe::{compute_strategies, detect_filesystem};
use crate::physical::{acquire_slot, release_slot};
use crate::store::{now_unix_secs, SpaceStore};
use crate::types::{
    AbortOutcome, BeginRequest, BeginResult, LandMode, LandOutcome, LandRequest, SyncResult,
    TransactionRecord, TxState, VerificationEvidence, DEFAULT_INTEGRATION_REF, SCHEMA_VERSION,
};
use crate::validate::{normalize_target_ref, validate_id};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const ZERO_OID: &str = "0000000000000000000000000000000000000000";

struct TempFileGuard(PathBuf);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn begin_transaction(
    repo_root: &Path,
    git_common_dir: &Path,
    state_dir: &Path,
    store: &SpaceStore,
    req: BeginRequest,
) -> Result<BeginResult> {
    begin_transaction_with_options(repo_root, git_common_dir, state_dir, store, req, None, None)
}

pub fn begin_transaction_with_options(
    repo_root: &Path,
    git_common_dir: &Path,
    state_dir: &Path,
    store: &SpaceStore,
    req: BeginRequest,
    explicit_slug: Option<String>,
    parent_tx_id: Option<String>,
) -> Result<BeginResult> {
    let agent_id = validate_id("agent_id", &req.agent_id)?;
    let intent = req.intent.trim().to_string();
    if intent.is_empty() {
        return Err(SpaceError::invalid("intent must not be empty"));
    }
    let role = req
        .role
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let parent_tx_id = match parent_tx_id.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(validate_id("parent_tx_id", raw)?),
        _ => None,
    };

    let base_ref = req.base_ref.as_deref().unwrap_or("HEAD");
    let base_sha = resolve_ref_sha_fast(repo_root, git_common_dir, base_ref).ok_or_else(|| {
        SpaceError::invalid(format!(
            "unable to resolve base ref '{base_ref}' (repository may have no commits yet)"
        ))
    })?;

    let target_ref = match req.target_ref.as_deref() {
        Some(raw) if !raw.trim().is_empty() => normalize_target_ref(raw)?,
        _ => DEFAULT_INTEGRATION_REF.to_string(),
    };

    let cfg = load_config(repo_root)?;
    let fs_name = detect_filesystem(state_dir);
    let (recommended, _) = compute_strategies(&fs_name);
    let requested_strategy = req
        .strategy
        .or_else(|| cfg.as_ref().and_then(|c| c.workspace.strategy))
        .unwrap_or(recommended);

    let acquired = acquire_slot(
        repo_root,
        state_dir,
        store,
        &base_sha,
        requested_strategy,
        &fs_name,
        &req.scope,
        req.deps,
    )?;
    let slot_path = PathBuf::from(&acquired.slot.path);

    if let Some(ref c) = cfg {
        if let Err(err) = copy_env_files(repo_root, &slot_path, &c.workspace.copy_env) {
            let _ = release_slot(repo_root, store, &acquired.slot.slot_id, false, true);
            return Err(err);
        }
    }

    let slug_seed = explicit_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&intent);
    let slug = store.generate_unique_slug(slug_seed)?;
    let slot_index = store.allocate_slot_index()?;

    let tx_id = format!("tx-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let now = now_unix_secs();
    let tx = TransactionRecord {
        schema_version: SCHEMA_VERSION.to_string(),
        tx_id: tx_id.clone(),
        slot_id: Some(acquired.slot.slot_id.clone()),
        workspace_path: Some(acquired.slot.path.clone()),
        slug: Some(slug),
        slot_index: Some(slot_index),
        parent_tx_id,
        agent_id,
        role,
        intent,
        base_sha,
        target_ref,
        strategy: acquired.slot.strategy,
        state: TxState::Active,
        touched_files: Vec::new(),
        public_deltas: Vec::new(),
        evidence: Vec::new(),
        landed_sha: None,
        heartbeat_at: now,
        created_at: now,
        updated_at: now,
    };

    if let Err(err) = store.insert_transaction(&tx) {
        let _ = release_slot(repo_root, store, &acquired.slot.slot_id, false, true);
        return Err(err);
    }

    let env = build_slot_env(repo_root, state_dir, &tx_id, Some(slot_index), cfg.as_ref());

    if let Some(post_create) = cfg.as_ref().and_then(|c| c.hooks.post_create.as_ref()) {
        let trimmed = post_create.trim();
        if !trimmed.is_empty() {
            let (code, _) = run_shell_command(&slot_path, trimmed, &env)?;
            if code != 0 {
                let _ = release_slot(repo_root, store, &acquired.slot.slot_id, false, true);
                let _ = store.set_tx_state(&tx_id, TxState::Aborted, None, true);
                return Err(SpaceError::invalid(format!(
                    "post_create hook failed with exit code {code}: '{trimmed}'"
                )));
            }
        }
    }

    Ok(BeginResult {
        workspace_path: acquired.slot.path,
        tx,
        reused_warm_slot: acquired.reused_warm_slot,
        hydrated_deps: acquired.hydrated_deps,
        env,
    })
}

/// Scans the transaction slot using `--no-optional-locks` and records touched files + public deltas.
pub fn sync_transaction(
    store: &SpaceStore,
    tx_id: &str,
    extra_deltas: &[String],
) -> Result<SyncResult> {
    let tx_id = validate_id("tx_id", tx_id)?;
    let tx = store.get_transaction(&tx_id)?;
    if !tx.state.is_live() {
        return Err(SpaceError::invalid(format!(
            "transaction '{tx_id}' is not active (state={})",
            tx.state.as_str()
        )));
    }
    let slot_path = tx
        .workspace_path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| SpaceError::not_found(format!("transaction '{tx_id}' has no workspace slot")))?;

    let touched = collect_slot_touched_files(&slot_path, &tx.base_sha)?;
    let mut deltas = tx.public_deltas.clone();
    for d in extra_deltas {
        let clean = d.trim();
        if !clean.is_empty() && !deltas.iter().any(|existing| existing == clean) {
            deltas.push(clean.to_string());
        }
    }

    let heartbeat_at = store.update_sync(&tx_id, &touched, &deltas)?;
    Ok(SyncResult {
        tx_id,
        touched_files: touched,
        public_deltas: deltas,
        heartbeat_at,
    })
}

pub fn attach_verification(
    store: &SpaceStore,
    tx_id: &str,
    check: &str,
    exit_code: i32,
    command: Option<String>,
    digest: Option<String>,
) -> Result<TransactionRecord> {
    let tx_id = validate_id("tx_id", tx_id)?;
    let check_clean = check.trim();
    if check_clean.is_empty() {
        return Err(SpaceError::invalid("verification check name must not be empty"));
    }
    let tx = store.get_transaction(&tx_id)?;
    if !tx.state.is_live() {
        return Err(SpaceError::invalid(format!(
            "transaction '{tx_id}' is not active (state={})",
            tx.state.as_str()
        )));
    }
    let tree_hash = tx
        .workspace_path
        .as_deref()
        .and_then(|p| git_trimmed(Path::new(p), &["rev-parse", "HEAD^{tree}"]));
    let ev = VerificationEvidence {
        check: check_clean.to_string(),
        command,
        exit_code,
        digest,
        tree_hash,
        verified_at: now_unix_secs(),
    };
    store.append_evidence(&tx_id, ev)
}

pub fn abort_transaction(
    repo_root: &Path,
    store: &SpaceStore,
    tx_id: &str,
    discard_dirty: bool,
) -> Result<AbortOutcome> {
    let tx_id = validate_id("tx_id", tx_id)?;
    let tx = store.get_transaction(&tx_id)?;
    if tx.state == TxState::Landed {
        return Err(SpaceError::invalid(format!(
            "cannot abort already landed transaction '{tx_id}'"
        )));
    }
    if let Some(ref wt) = tx.workspace_path {
        let p = Path::new(wt);
        if !discard_dirty && p.is_dir() {
            if let Ok(touched) = collect_slot_touched_files(p, &tx.base_sha) {
                if !touched.is_empty() {
                    return Err(SpaceError::new(
                        ErrorCode::DirtyTarget,
                        format!(
                            "transaction '{tx_id}' has {} uncommitted change(s); re-run with --discard-dirty to discard",
                            touched.len()
                        ),
                    ));
                }
            }
        }
    }

    let (slot_recycled, slot_removed) = if let Some(ref slot_id) = tx.slot_id {
        release_slot(repo_root, store, slot_id, false, true)?
    } else {
        (false, false)
    };
    store.set_tx_state(&tx_id, TxState::Aborted, None, true)?;
    Ok(AbortOutcome {
        tx_id,
        state: TxState::Aborted,
        slot_recycled,
        slot_removed,
    })
}

/// Atomically lands a transaction either onto a Git ref (`ref-commit`, default, never touches main checkout)
/// or onto the active working tree (`apply-working-tree`, 3-way preflight preserving slot on conflict).
pub fn land_transaction(
    repo_root: &Path,
    state_dir: &Path,
    store: &SpaceStore,
    req: LandRequest,
) -> Result<LandOutcome> {
    let tx_id = validate_id("tx_id", &req.tx_id)?;
    let target_override = match req.target_ref.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(normalize_target_ref(raw)?),
        _ => None,
    };

    store.with_exclusive_land_lock(|| {
        let tx = store.get_transaction(&tx_id)?;
        let can_land_stale_dirty = tx.state == TxState::Stale && tx.slot_id.is_some();
        if !tx.state.is_live() && !can_land_stale_dirty {
            return Err(SpaceError::invalid(format!(
                "transaction '{tx_id}' cannot be landed (state={})",
                tx.state.as_str()
            )));
        }
        let cfg = load_config(repo_root)?;
        let require_evidence =
            req.require_evidence || cfg.as_ref().map(|c| c.verify.require_on_land).unwrap_or(false);
        if require_evidence {
            let has_passing = !tx.evidence.is_empty() && tx.evidence.iter().all(|e| e.exit_code == 0);
            if !has_passing {
                return Err(SpaceError::new(
                    ErrorCode::MissingEvidence,
                    format!(
                        "transaction '{tx_id}' requires passing verification evidence before landing"
                    ),
                ));
            }
        }
        let slot_path = tx
            .workspace_path
            .as_deref()
            .map(PathBuf::from)
            .ok_or_else(|| {
                SpaceError::not_found(format!("transaction '{tx_id}' has no active workspace slot"))
            })?;
        let target_ref = target_override
            .clone()
            .unwrap_or_else(|| tx.target_ref.clone());

        // Capture full transaction tree without mutating slot index or breaking sparse-checkout SKIP_WORKTREE bits.
        let (base_tree, tx_tree, files_changed) =
            capture_transaction_tree(repo_root, state_dir, &slot_path, &tx_id, &tx.base_sha)?;

        if files_changed.is_empty() {
            if req.dry_run {
                return Ok(LandOutcome {
                    tx_id,
                    landed: false,
                    dry_run: true,
                    mode: req.mode,
                    target_ref,
                    landed_sha: None,
                    manifest_ref: None,
                    files_changed,
                    conflicts: Vec::new(),
                    symbol_conflicts: Vec::new(),
                    slot_recycled: false,
                    slot_removed: false,
                    summary: "No changes to land (dry-run).".to_string(),
                });
            }
            let (slot_recycled, slot_removed) = if let Some(ref slot_id) = tx.slot_id {
                release_slot(repo_root, store, slot_id, req.keep_slot, true)?
            } else {
                (false, false)
            };
            store.set_tx_state(&tx_id, TxState::Landed, Some(&tx.base_sha), !req.keep_slot)?;
            return Ok(LandOutcome {
                tx_id,
                landed: true,
                dry_run: false,
                mode: req.mode,
                target_ref,
                landed_sha: Some(tx.base_sha),
                manifest_ref: None,
                files_changed,
                conflicts: Vec::new(),
                symbol_conflicts: Vec::new(),
                slot_recycled,
                slot_removed,
                summary: "Transaction had no file changes; closed cleanly.".to_string(),
            });
        }

        // Enforce .kitespace.toml protected_paths before landing.
        check_protected_paths(cfg.as_ref(), &files_changed)?;

        if !req.dry_run {
            if let Some(pre_land) = cfg.as_ref().and_then(|c| c.hooks.pre_land.as_ref()) {
                let trimmed = pre_land.trim();
                if !trimmed.is_empty() {
                    let env = build_slot_env(repo_root, state_dir, &tx_id, tx.slot_index, cfg.as_ref());
                    let (code, _) = run_shell_command(&slot_path, trimmed, &env)?;
                    if code != 0 {
                        return Err(SpaceError::invalid(format!(
                            "pre_land hook failed with exit code {code}: '{trimmed}'"
                        )));
                    }
                }
            }
        }

        match req.mode {
            LandMode::RefCommit => land_via_ref_commit(
                repo_root,
                store,
                &tx,
                &slot_path,
                &target_ref,
                &tx_tree,
                files_changed,
                &req,
            ),
            LandMode::ApplyWorkingTree => land_via_apply_working_tree(
                repo_root,
                state_dir,
                store,
                &tx,
                &slot_path,
                &target_ref,
                &base_tree,
                &tx_tree,
                files_changed,
                &req,
            ),
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn land_via_ref_commit(
    repo_root: &Path,
    store: &SpaceStore,
    tx: &TransactionRecord,
    slot_path: &Path,
    target_ref: &str,
    tx_tree: &str,
    files_changed: Vec<String>,
    req: &LandRequest,
) -> Result<LandOutcome> {
    // Create synthetic snapshot commit on top of base_sha for 3-way in-memory merge.
    let tx_commit = create_commit_tree(
        repo_root,
        tx_tree,
        &tx.base_sha,
        &format!("kite-space snapshot {}", tx.tx_id),
    )?;

    let common_dir = resolve_slot_git_dir_fast(repo_root).unwrap_or_else(|| repo_root.join(".git"));
    let existing_target = resolve_ref_sha_fast(repo_root, &common_dir, target_ref);
    let (merged_tree, parent_sha, expected_old) = match existing_target {
        None => (tx_tree.to_string(), tx.base_sha.clone(), ZERO_OID.to_string()),
        Some(ref t_sha) if t_sha == &tx.base_sha => {
            (tx_tree.to_string(), t_sha.clone(), t_sha.clone())
        }
        Some(t_sha) => {
            // In-memory 3-way merge using Git 2.38+ `git merge-tree --write-tree`.
            let merge_base_arg = format!("--merge-base={}", tx.base_sha);
            let out = run_git(
                repo_root,
                &[
                    "merge-tree",
                    "--write-tree",
                    "--name-only",
                    &merge_base_arg,
                    &t_sha,
                    &tx_commit,
                ],
            )?;
            let stdout = String::from_utf8_lossy(&out.stdout);
            if !out.status.success() {
                let conflicts = parse_merge_tree_conflicts(&stdout);
                return Err(SpaceError::new(
                    ErrorCode::Conflict,
                    format!(
                        "merge conflict landing '{}' onto '{target_ref}' on [{}]; workspace preserved at {}",
                        tx.tx_id,
                        conflicts.join(", "),
                        slot_path.display()
                    ),
                )
                .with_details(json!({
                    "txId": tx.tx_id,
                    "targetRef": target_ref,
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
            (merged_tree, t_sha.clone(), t_sha)
        }
    };

    if req.dry_run {
        return Ok(LandOutcome {
            tx_id: tx.tx_id.clone(),
            landed: false,
            dry_run: true,
            mode: LandMode::RefCommit,
            target_ref: target_ref.to_string(),
            landed_sha: None,
            manifest_ref: None,
            files_changed,
            conflicts: Vec::new(),
            symbol_conflicts: Vec::new(),
            slot_recycled: false,
            slot_removed: false,
            summary: format!("Dry-run clean merge onto '{target_ref}'."),
        });
    }

    let subject = req
        .message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("kite-space({}): {}", tx.agent_id, tx.intent));
    let commit_msg = format!("{subject}\n\nKite-Space-Tx: {}", tx.tx_id);

    let landed_sha = create_commit_tree(repo_root, &merged_tree, &parent_sha, &commit_msg)?;

    // Atomic CAS update of target_ref.
    let cas_out = run_git(
        repo_root,
        &["update-ref", target_ref, &landed_sha, &expected_old],
    )?;
    if !cas_out.status.success() {
        let stderr = String::from_utf8_lossy(&cas_out.stderr).trim().to_string();
        return Err(SpaceError::conflict(format!(
            "CAS ref update failed for '{target_ref}' (concurrent writer changed ref): {stderr}"
        )));
    }

    let manifest_ref = write_manifest_ref(repo_root, store, tx, target_ref, &landed_sha, &files_changed)?;
    let _ = run_git(
        repo_root,
        &[
            "update-ref",
            &format!("refs/kite-space/tx/{}/head", tx.tx_id),
            &landed_sha,
        ],
    );

    let (slot_recycled, slot_removed) = if let Some(ref slot_id) = tx.slot_id {
        release_slot(repo_root, store, slot_id, req.keep_slot, true)?
    } else {
        (false, false)
    };
    store.set_tx_state(&tx.tx_id, TxState::Landed, Some(&landed_sha), !req.keep_slot)?;

    Ok(LandOutcome {
        tx_id: tx.tx_id.clone(),
        landed: true,
        dry_run: false,
        mode: LandMode::RefCommit,
        target_ref: target_ref.to_string(),
        landed_sha: Some(landed_sha.clone()),
        manifest_ref: Some(manifest_ref),
        summary: format!(
            "Landed {} file(s) from '{}' onto '{target_ref}' at {}.",
            files_changed.len(),
            tx.tx_id,
            &landed_sha[..landed_sha.len().min(12)]
        ),
        files_changed,
        conflicts: Vec::new(),
        symbol_conflicts: Vec::new(),
        slot_recycled,
        slot_removed,
    })
}

#[allow(clippy::too_many_arguments)]
fn land_via_apply_working_tree(
    repo_root: &Path,
    state_dir: &Path,
    store: &SpaceStore,
    tx: &TransactionRecord,
    slot_path: &Path,
    target_ref: &str,
    base_tree: &str,
    tx_tree: &str,
    files_changed: Vec<String>,
    req: &LandRequest,
) -> Result<LandOutcome> {
    let patch_out = run_git(repo_root, &["diff", "--binary", base_tree, tx_tree])?;
    if !patch_out.status.success() {
        let stderr = String::from_utf8_lossy(&patch_out.stderr).trim().to_string();
        return Err(SpaceError::git(format!(
            "failed to build working-tree patch for '{}': {stderr}",
            tx.tx_id
        )));
    }

    let tmp_dir = state_dir.join("tmp");
    std::fs::create_dir_all(&tmp_dir)?;
    let patch_path = normalize_native_path(&tmp_dir.join(format!(
        "land-{}-{}.patch",
        tx.tx_id,
        &Uuid::new_v4().simple().to_string()[..8]
    )));
    let _guard = TempFileGuard(patch_path.clone());
    std::fs::write(&patch_path, &patch_out.stdout)?;
    let patch_str = patch_path.to_string_lossy().to_string();

    // Strict preflight check: never partially apply onto repo_root.
    let check_plain = run_git(repo_root, &["apply", "--check", &patch_str])?;
    let use_three_way = if check_plain.status.success() {
        false
    } else {
        let check_3way = run_git(repo_root, &["apply", "--check", "--3way", &patch_str])?;
        if !check_3way.status.success() {
            let detail = String::from_utf8_lossy(&check_plain.stderr).trim().to_string();
            return Err(SpaceError::new(
                ErrorCode::Conflict,
                format!(
                    "working-tree conflict applying '{}'; workspace preserved at {}: {detail}",
                    tx.tx_id,
                    slot_path.display()
                ),
            )
            .with_details(json!({
                "txId": tx.tx_id,
                "files": files_changed,
                "workspacePath": slot_path.to_string_lossy(),
            })));
        }
        true
    };

    if req.dry_run {
        return Ok(LandOutcome {
            tx_id: tx.tx_id.clone(),
            landed: false,
            dry_run: true,
            mode: LandMode::ApplyWorkingTree,
            target_ref: target_ref.to_string(),
            landed_sha: None,
            manifest_ref: None,
            files_changed,
            conflicts: Vec::new(),
            symbol_conflicts: Vec::new(),
            slot_recycled: false,
            slot_removed: false,
            summary: "Dry-run clean working-tree apply.".to_string(),
        });
    }

    let apply_args: Vec<&str> = if use_three_way {
        vec!["apply", "--3way", &patch_str]
    } else {
        vec!["apply", &patch_str]
    };
    let apply_out = run_git(repo_root, &apply_args)?;
    if !apply_out.status.success() {
        let detail = String::from_utf8_lossy(&apply_out.stderr).trim().to_string();
        return Err(SpaceError::conflict(format!(
            "failed to apply patch for '{}'; workspace preserved at {}: {detail}",
            tx.tx_id,
            slot_path.display()
        )));
    }

    let common_dir = resolve_slot_git_dir_fast(repo_root).unwrap_or_else(|| repo_root.join(".git"));
    let head_sha = resolve_ref_sha_fast(repo_root, &common_dir, "HEAD")
        .unwrap_or_else(|| tx.base_sha.clone());
    let manifest_ref = write_manifest_ref(repo_root, store, tx, target_ref, &head_sha, &files_changed)?;

    let (slot_recycled, slot_removed) = if let Some(ref slot_id) = tx.slot_id {
        release_slot(repo_root, store, slot_id, req.keep_slot, true)?
    } else {
        (false, false)
    };
    store.set_tx_state(&tx.tx_id, TxState::Landed, Some(&head_sha), !req.keep_slot)?;

    Ok(LandOutcome {
        tx_id: tx.tx_id.clone(),
        landed: true,
        dry_run: false,
        mode: LandMode::ApplyWorkingTree,
        target_ref: target_ref.to_string(),
        landed_sha: Some(head_sha),
        manifest_ref: Some(manifest_ref),
        summary: format!(
            "Applied {} file(s) from '{}' into working tree.",
            files_changed.len(),
            tx.tx_id
        ),
        files_changed,
        conflicts: Vec::new(),
        symbol_conflicts: Vec::new(),
        slot_recycled,
        slot_removed,
    })
}

/// Captures the transaction's complete tree OID into an isolated temporary index file,
/// preserving `SKIP_WORKTREE` bits on sparse-checkout slots and excluding untracked hydrated deps.
pub(crate) fn capture_transaction_tree(
    repo_root: &Path,
    state_dir: &Path,
    slot_path: &Path,
    tx_id: &str,
    base_sha: &str,
) -> Result<(String, String, Vec<String>)> {
    let base_tree = git_trimmed(repo_root, &["rev-parse", &format!("{base_sha}^{{tree}}")])
        .ok_or_else(|| SpaceError::git(format!("unable to resolve base tree for {base_sha}")))?;

    let slot_git_dir = match resolve_slot_git_dir_fast(slot_path) {
        Some(dir) => dir,
        None => {
            let slot_git_dir_raw = git_trimmed(
                slot_path,
                &["rev-parse", "--path-format=absolute", "--git-dir"],
            )
            .or_else(|| git_trimmed(slot_path, &["rev-parse", "--git-dir"]))
            .ok_or_else(|| SpaceError::git(format!("invalid slot git dir: {}", slot_path.display())))?;
            let p = PathBuf::from(slot_git_dir_raw);
            if p.is_relative() {
                slot_path.join(p)
            } else {
                p
            }
        }
    };

    let tmp_dir = state_dir.join("tmp");
    std::fs::create_dir_all(&tmp_dir)?;
    let tmp_index = normalize_native_path(&tmp_dir.join(format!(
        "idx-{}-{}.index",
        tx_id,
        &Uuid::new_v4().simple().to_string()[..8]
    )));
    let _guard = TempFileGuard(tmp_index.clone());

    let slot_index = slot_git_dir.join("index");
    if slot_index.is_file() {
        std::fs::copy(&slot_index, &tmp_index)?;
    }

    let tmp_index_str = tmp_index.to_string_lossy().to_string();
    let idx_env = [("GIT_INDEX_FILE", tmp_index_str.as_str())];
    if !slot_index.is_file() {
        run_git_checked_with_env(slot_path, &["read-tree", "HEAD"], &idx_env)?;
    }

    // Build pathspecs excluding non-gitignored hydrated dependency directories unless already tracked in base_sha.
    // Never pass `:(exclude)` for paths already ignored by `.gitignore`, since Git 2.38+ exits 1 on ignored pathspecs.
    // Fast-path: skip `git ls-tree` and `git rm --cached` entirely when the dependency dir does not exist on disk.
    let mut exclude_args: Vec<&str> = Vec::new();
    let mut unstage_deps: Vec<&str> = Vec::new();
    for dep in ["node_modules", ".venv"] {
        if std::fs::symlink_metadata(slot_path.join(dep)).is_ok()
            && !is_path_tracked_in_commit(repo_root, base_sha, dep)
        {
            unstage_deps.push(dep);
            if path_exists_unignored(slot_path, dep) {
                exclude_args.push(if dep == "node_modules" {
                    ":(exclude)node_modules"
                } else {
                    ":(exclude).venv"
                });
            }
        }
    }
    if std::fs::symlink_metadata(slot_path.join(".kite-space-ro-deps")).is_ok() {
        unstage_deps.push(".kite-space-ro-deps");
        if path_exists_unignored(slot_path, ".kite-space-ro-deps") {
            exclude_args.push(":(exclude).kite-space-ro-deps");
        }
    }

    let mut add_args: Vec<&str> = vec!["add", "-A"];
    if !exclude_args.is_empty() {
        add_args.push("--");
        add_args.push(".");
        add_args.extend(exclude_args);
    }

    let add_out = run_git_with_env(slot_path, &add_args, &idx_env)?;
    if !add_out.status.success() {
        let stderr = String::from_utf8_lossy(&add_out.stderr).trim().to_string();
        return Err(SpaceError::git(format!(
            "failed staging transaction tree in {}: {stderr}",
            slot_path.display()
        )));
    }

    if !unstage_deps.is_empty() {
        let mut rm_args: Vec<&str> = vec!["rm", "-r", "--cached", "--ignore-unmatch", "--"];
        rm_args.extend(unstage_deps);
        let _ = run_git_with_env(slot_path, &rm_args, &idx_env);
    }

    let tx_tree = run_git_checked_with_env(slot_path, &["write-tree"], &idx_env)?
        .trim()
        .to_string();

    let diff_out = run_git_checked(repo_root, &["diff-tree", "-r", "--name-only", &base_tree, &tx_tree])?;
    let files_changed: Vec<String> = diff_out
        .lines()
        .map(|l| l.trim().replace('\\', "/"))
        .filter(|l| !l.is_empty())
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect();

    Ok((base_tree, tx_tree, files_changed))
}

fn is_path_tracked_in_commit(repo_root: &Path, commit: &str, path: &str) -> bool {
    git_trimmed(repo_root, &["ls-tree", "--name-only", commit, "--", path]).is_some()
}

fn path_exists_unignored(slot_path: &Path, rel: &str) -> bool {
    if std::fs::symlink_metadata(slot_path.join(rel)).is_err() {
        return false;
    }
    let ignored = run_git(slot_path, &["check-ignore", "-q", "--", rel])
        .map(|o| o.status.success())
        .unwrap_or(false);
    !ignored
}

pub(crate) fn create_commit_tree(repo_root: &Path, tree: &str, parent: &str, message: &str) -> Result<String> {
    let mut args: Vec<&str> = Vec::new();
    if !git_has_author_identity(repo_root) {
        args.extend([
            "-c",
            "user.name=KiteSpace",
            "-c",
            "user.email=kitespace@local",
        ]);
    }
    args.extend(["commit-tree", tree, "-p", parent, "-m", message]);
    Ok(run_git_checked(repo_root, &args)?.trim().to_string())
}

pub(crate) fn parse_merge_tree_conflicts(stdout: &str) -> Vec<String> {
    let mut conflicts = BTreeSet::new();
    for line in stdout.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        conflicts.insert(trimmed.replace('\\', "/"));
    }
    conflicts.into_iter().collect()
}

fn write_manifest_ref(
    repo_root: &Path,
    store: &SpaceStore,
    tx: &TransactionRecord,
    target_ref: &str,
    landed_sha: &str,
    files_changed: &[String],
) -> Result<String> {
    let claims = store.list_claims_for_tx(&tx.tx_id)?;
    let manifest = json!({
        "schemaVersion": SCHEMA_VERSION,
        "txId": tx.tx_id,
        "agentId": tx.agent_id,
        "role": tx.role,
        "intent": tx.intent,
        "baseSha": tx.base_sha,
        "targetRef": target_ref,
        "strategy": tx.strategy.as_str(),
        "claims": claims,
        "touchedFiles": files_changed,
        "publicDeltas": tx.public_deltas,
        "evidence": tx.evidence,
        "landedSha": landed_sha,
        "createdAt": tx.created_at,
        "landedAt": now_unix_secs(),
    });
    let bytes = serde_json::to_vec_pretty(&manifest)?;
    let blob_oid = run_git_hash_object_stdin(repo_root, &bytes)?;
    let manifest_ref = format!("refs/kite-space/tx/{}/manifest", tx.tx_id);
    run_git_checked(repo_root, &["update-ref", &manifest_ref, &blob_oid])?;
    Ok(manifest_ref)
}

/// Lists normalized modified, committed, and untracked paths inside a slot relative to `base_sha`.
pub fn collect_slot_touched_files(slot_path: &Path, base_sha: &str) -> Result<Vec<String>> {
    let mut files = BTreeSet::new();

    // 1. Committed + unstaged tracked diff vs base_sha.
    if let Ok(out) = run_git(
        slot_path,
        &["--no-optional-locks", "diff", "--name-only", base_sha],
    ) {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let norm = line.trim().replace('\\', "/");
                if !norm.is_empty() && !is_internal_dep_noise(&norm) {
                    files.insert(norm);
                }
            }
        }
    }

    // 2. Untracked files from porcelain status.
    if let Ok(out) = run_git(
        slot_path,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain",
            "--untracked-files=all",
        ],
    ) {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Some(rest) = line.strip_prefix("?? ") {
                    let norm = rest.trim().trim_matches('"').replace('\\', "/");
                    if !norm.is_empty() && !is_internal_dep_noise(&norm) {
                        files.insert(norm);
                    }
                }
            }
        }
    }

    Ok(files.into_iter().collect())
}

fn is_internal_dep_noise(path: &str) -> bool {
    path == ".kite-space-ro-deps"
        || path == "node_modules"
        || path.starts_with("node_modules/")
        || path == ".venv"
        || path.starts_with(".venv/")
}
