use crate::error::{Result, SpaceError};
use crate::exec::{
    git_trimmed, hidden_command, normalize_native_path, program_exists, resolve_ref_sha_fast,
    resolve_slot_git_dir_fast, run_git, run_git_checked,
};
use crate::fs_probe::{compute_dep_fingerprint, supports_cow_reflink, supports_overlayfs};
use crate::store::{now_unix_secs, SpaceStore};
use crate::types::{DepsPolicy, PoolPruneResult, PoolStatus, SlotRecord, SlotState, Strategy};
use crate::validate::{normalize_scope_dir, validate_id};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub struct AcquiredSlot {
    pub slot: SlotRecord,
    pub reused_warm_slot: bool,
    pub hydrated_deps: Vec<String>,
}

pub fn compute_sparse_hash(scope: &[String]) -> Result<Option<String>> {
    if scope.is_empty() {
        return Ok(None);
    }
    let mut normalized: Vec<String> = Vec::with_capacity(scope.len());
    for raw in scope {
        normalized.push(normalize_scope_dir(raw)?);
    }
    normalized.sort();
    normalized.dedup();
    let mut hasher = Sha256::new();
    for dir in &normalized {
        hasher.update(dir.as_bytes());
        hasher.update(b"\n");
    }
    Ok(Some(hex::encode(hasher.finalize())))
}

pub fn normalize_scope_dirs(scope: &[String]) -> Result<Vec<String>> {
    let mut out = Vec::with_capacity(scope.len());
    for raw in scope {
        out.push(normalize_scope_dir(raw)?);
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// Acquires an isolated physical workspace slot using the highest-priority feasible strategy.
#[allow(clippy::too_many_arguments)]
pub fn acquire_slot(
    repo_root: &Path,
    state_dir: &Path,
    store: &SpaceStore,
    base_sha: &str,
    requested_strategy: Strategy,
    fs_name: &str,
    scope: &[String],
    deps_policy: DepsPolicy,
) -> Result<AcquiredSlot> {
    let scope_dirs = normalize_scope_dirs(scope)?;
    let sparse_hash = compute_sparse_hash(&scope_dirs)?;
    let dep_fp = compute_dep_fingerprint(repo_root);

    let effective_strategy = resolve_effective_strategy(requested_strategy, fs_name);

    // Try leasing a matching warm slot when WarmPool is selected.
    if effective_strategy == Strategy::WarmPool {
        if let Some(mut slot) =
            store.lease_warm_slot(Strategy::WarmPool, Some(&dep_fp), sparse_hash.as_deref())?
        {
            let slot_path = PathBuf::from(&slot.path);
            let fast_ready = slot.base_sha.as_deref() == Some(base_sha)
                && slot.sparse_hash.as_deref() == sparse_hash.as_deref()
                && is_warm_slot_ready_fast(&slot_path, base_sha);
            let slot_ok = fast_ready
                || (is_valid_worktree(&slot_path)
                    && prepare_warm_slot_for_lease(
                        &slot_path,
                        base_sha,
                        &scope_dirs,
                        slot.sparse_hash.as_deref(),
                        sparse_hash.as_deref(),
                    )
                    .is_ok());
            if slot_ok {
                let hydrated = hydrate_dependencies(
                    repo_root,
                    &slot_path,
                    effective_strategy,
                    deps_policy,
                    &dep_fp,
                );
                slot.base_sha = Some(base_sha.to_string());
                slot.dep_fingerprint = Some(dep_fp.clone());
                slot.sparse_hash = sparse_hash.clone();
                store.update_slot_state(
                    &slot.slot_id,
                    SlotState::Leased,
                    Some(base_sha),
                    Some(&dep_fp),
                    sparse_hash.as_deref(),
                )?;
                return Ok(AcquiredSlot {
                    slot,
                    reused_warm_slot: true,
                    hydrated_deps: hydrated,
                });
            } else {
                // Broken warm slot: clean up and fall through to fresh slot creation.
                let _ = destroy_slot_dir(repo_root, &slot_path);
                let _ = store.delete_slot(&slot.slot_id);
            }
        }
    }

    let slot_id = format!("slot-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let slots_dir = state_dir.join("slots");
    std::fs::create_dir_all(&slots_dir)?;
    let slot_path = normalize_native_path(&slots_dir.join(&slot_id));

    let final_strategy = match effective_strategy {
        Strategy::Overlayfs => {
            if provision_overlayfs_slot(repo_root, &slot_path, base_sha, &scope_dirs).is_ok() {
                Strategy::Overlayfs
            } else {
                provision_git_worktree(repo_root, &slot_path, base_sha, &scope_dirs)?;
                Strategy::WarmPool
            }
        }
        Strategy::CowReflink => {
            provision_git_worktree(repo_root, &slot_path, base_sha, &scope_dirs)?;
            Strategy::CowReflink
        }
        Strategy::WarmPool | Strategy::PlainWorktree => {
            provision_git_worktree(repo_root, &slot_path, base_sha, &scope_dirs)?;
            effective_strategy
        }
    };

    let hydrated = hydrate_dependencies(
        repo_root,
        &slot_path,
        final_strategy,
        deps_policy,
        &dep_fp,
    );

    let slot = SlotRecord {
        slot_id,
        path: slot_path.to_string_lossy().to_string(),
        strategy: final_strategy,
        state: SlotState::Leased,
        base_sha: Some(base_sha.to_string()),
        dep_fingerprint: Some(dep_fp),
        sparse_hash,
        last_used_at: now_unix_secs(),
    };
    store.upsert_slot(&slot)?;

    Ok(AcquiredSlot {
        slot,
        reused_warm_slot: false,
        hydrated_deps: hydrated,
    })
}

fn resolve_effective_strategy(requested: Strategy, fs_name: &str) -> Strategy {
    match requested {
        Strategy::CowReflink if !supports_cow_reflink(fs_name) => Strategy::WarmPool,
        Strategy::Overlayfs if !supports_overlayfs() => Strategy::WarmPool,
        other => other,
    }
}

fn is_valid_worktree(path: &Path) -> bool {
    path.is_dir()
        && (resolve_slot_git_dir_fast(path).is_some()
            || git_trimmed(path, &["rev-parse", "--is-inside-work-tree"]).as_deref() == Some("true"))
}

/// Zero-subprocess verification that a previously cleaned `SlotState::Warm` slot still points to
/// a valid worktree gitdir whose detached `HEAD` matches `expected_base_sha`.
fn is_warm_slot_ready_fast(slot_path: &Path, expected_base_sha: &str) -> bool {
    let Some(git_dir) = resolve_slot_git_dir_fast(slot_path) else {
        return false;
    };
    if !git_dir.join("index").is_file() {
        return false;
    }
    std::fs::read_to_string(git_dir.join("HEAD"))
        .map(|raw| raw.trim() == expected_base_sha)
        .unwrap_or(false)
}

fn provision_git_worktree(
    repo_root: &Path,
    slot_path: &Path,
    base_sha: &str,
    scope_dirs: &[String],
) -> Result<()> {
    let slot_str = slot_path.to_string_lossy().to_string();
    if scope_dirs.is_empty() {
        run_git_checked(
            repo_root,
            &["worktree", "add", "--detach", &slot_str, base_sha],
        )?;
    } else {
        // Materialize only the requested sparse cone so untouched subtrees never hit disk.
        run_git_checked(
            repo_root,
            &[
                "worktree",
                "add",
                "--no-checkout",
                "--detach",
                &slot_str,
                base_sha,
            ],
        )?;
        let mut args: Vec<&str> = vec!["sparse-checkout", "set", "--cone"];
        for dir in scope_dirs {
            args.push(dir.as_str());
        }
        run_git_checked(slot_path, &args)?;
        run_git_checked(slot_path, &["checkout", "--detach", base_sha])?;
    }
    Ok(())
}

fn prepare_warm_slot_for_lease(
    slot_path: &Path,
    base_sha: &str,
    scope_dirs: &[String],
    prev_sparse_hash: Option<&str>,
    next_sparse_hash: Option<&str>,
) -> Result<()> {
    run_git_checked(slot_path, &["reset", "--hard", "HEAD"])?;
    run_git_checked(
        slot_path,
        &[
            "clean",
            "-fd",
            "-e",
            "node_modules",
            "-e",
            ".venv",
            "-e",
            ".kite-space-*",
        ],
    )?;
    if prev_sparse_hash != next_sparse_hash {
        if scope_dirs.is_empty() {
            let _ = run_git(slot_path, &["sparse-checkout", "disable"]);
        } else {
            let mut args: Vec<&str> = vec!["sparse-checkout", "set", "--cone"];
            for dir in scope_dirs {
                args.push(dir.as_str());
            }
            run_git_checked(slot_path, &args)?;
        }
    }
    run_git_checked(slot_path, &["checkout", "--force", "--detach", base_sha])?;
    Ok(())
}

/// Attempts Linux OverlayFS provisioning (`fuse-overlayfs`) when supported; fails cleanly for fallback.
#[cfg(target_os = "linux")]
fn provision_overlayfs_slot(
    repo_root: &Path,
    slot_path: &Path,
    base_sha: &str,
    scope_dirs: &[String],
) -> Result<()> {
    if !program_exists("fuse-overlayfs") || !scope_dirs.is_empty() {
        return Err(SpaceError::invalid("overlayfs unavailable for requested configuration"));
    }
    // Never mount lowerdir=repo_root inside repo_root itself (e.g. .git/kite-space/slots/),
    // which would create a recursive self-mount over .git and state.db.
    if slot_path.starts_with(repo_root) {
        return Err(SpaceError::invalid(
            "overlayfs requires KITE_SPACE_ROOT outside repository root to avoid recursive mount",
        ));
    }
    // Lowerdir exposes repo_root's checked-out HEAD; fall back to a worktree for other base SHAs.
    let head_sha = git_trimmed(repo_root, &["rev-parse", "HEAD"]);
    if head_sha.as_deref() != Some(base_sha) {
        return Err(SpaceError::invalid(
            "overlayfs base_sha differs from repo HEAD; falling back to worktree",
        ));
    }
    let parent = slot_path
        .parent()
        .ok_or_else(|| SpaceError::invalid("invalid overlay slot path"))?;
    let name = slot_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("slot");
    let upper = parent.join(format!("{name}.upper"));
    let work = parent.join(format!("{name}.work"));
    std::fs::create_dir_all(&upper)?;
    std::fs::create_dir_all(&work)?;
    std::fs::create_dir_all(slot_path)?;
    let opts = format!(
        "lowerdir={},upperdir={},workdir={}",
        repo_root.display(),
        upper.display(),
        work.display()
    );
    let out = hidden_command("fuse-overlayfs")
        .args(["-o", &opts])
        .arg(slot_path)
        .output()
        .map_err(|e| SpaceError::invalid(format!("fuse-overlayfs spawn failed: {e}")))?;
    if !out.status.success() {
        let _ = std::fs::remove_dir_all(&upper);
        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(slot_path);
        return Err(SpaceError::invalid("fuse-overlayfs mount failed"));
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn provision_overlayfs_slot(
    _repo_root: &Path,
    _slot_path: &Path,
    _base_sha: &str,
    _scope_dirs: &[String],
) -> Result<()> {
    Err(SpaceError::invalid("overlayfs is only supported on Linux"))
}

/// Pre-warms `count` additional detached worktree slots in the Warm Slot Pool.
pub fn warm_pool_slots(
    repo_root: &Path,
    state_dir: &Path,
    store: &SpaceStore,
    count: usize,
) -> Result<Vec<SlotRecord>> {
    if count == 0 || count > 32 {
        return Err(SpaceError::invalid("pool warm count must be between 1 and 32"));
    }
    let base_sha = git_trimmed(repo_root, &["rev-parse", "HEAD"])
        .ok_or_else(|| SpaceError::git("unable to resolve repository HEAD"))?;
    let dep_fp = compute_dep_fingerprint(repo_root);
    let slots_dir = state_dir.join("slots");
    std::fs::create_dir_all(&slots_dir)?;

    let mut created = Vec::with_capacity(count);
    for _ in 0..count {
        let slot_id = format!("slot-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let slot_path = normalize_native_path(&slots_dir.join(&slot_id));
        provision_git_worktree(repo_root, &slot_path, &base_sha, &[])?;
        let slot = SlotRecord {
            slot_id,
            path: slot_path.to_string_lossy().to_string(),
            strategy: Strategy::WarmPool,
            state: SlotState::Warm,
            base_sha: Some(base_sha.clone()),
            dep_fingerprint: Some(dep_fp.clone()),
            sparse_hash: None,
            last_used_at: now_unix_secs(),
        };
        store.upsert_slot(&slot)?;
        created.push(slot);
    }
    Ok(created)
}

/// Returns `(slot_recycled, slot_removed)`.
pub fn release_slot(
    repo_root: &Path,
    store: &SpaceStore,
    slot_id: &str,
    keep_slot: bool,
    allow_recycle: bool,
) -> Result<(bool, bool)> {
    let Some(slot) = store.get_slot(slot_id)? else {
        return Ok((false, false));
    };
    let slot_path = PathBuf::from(&slot.path);

    if keep_slot {
        store.update_slot_state(
            slot_id,
            SlotState::Dirty,
            slot.base_sha.as_deref(),
            slot.dep_fingerprint.as_deref(),
            slot.sparse_hash.as_deref(),
        )?;
        return Ok((false, false));
    }

    if allow_recycle && slot.strategy == Strategy::WarmPool && is_valid_worktree(&slot_path) {
        let common_dir = resolve_slot_git_dir_fast(repo_root)
            .unwrap_or_else(|| repo_root.join(".git"));
        let current_head = resolve_ref_sha_fast(repo_root, &common_dir, "HEAD");
        let current_dep_fp = compute_dep_fingerprint(repo_root);
        let deps_match = slot.dep_fingerprint.as_deref() == Some(current_dep_fp.as_str());
        if !deps_match {
            unlink_ro_junctions(&slot_path);
        }
        // Fast path: if slot HEAD already matches target HEAD and status is clean, skip reset/clean spawns.
        let already_at_head = deps_match
            && current_head.is_some()
            && slot.base_sha.as_deref() == current_head.as_deref()
            && is_warm_slot_ready_fast(&slot_path, current_head.as_deref().unwrap_or(""));
        if already_at_head && is_slot_clean_for_recycle(&slot_path) {
            store.update_slot_state(
                slot_id,
                SlotState::Warm,
                current_head.as_deref(),
                Some(&current_dep_fp),
                slot.sparse_hash.as_deref(),
            )?;
            return Ok((true, false));
        }
        let target_head = current_head.as_deref().unwrap_or("HEAD");
        let reset_ok = run_git(&slot_path, &["reset", "--hard", target_head])
            .map(|o| o.status.success())
            .unwrap_or(false);
        let clean_ok = if deps_match {
            run_git(
                &slot_path,
                &[
                    "clean",
                    "-fd",
                    "-e",
                    "node_modules",
                    "-e",
                    ".venv",
                    "-e",
                    ".kite-space-*",
                ],
            )
            .map(|o| o.status.success())
            .unwrap_or(false)
        } else {
            run_git(&slot_path, &["clean", "-fdx"])
                .map(|o| o.status.success())
                .unwrap_or(false)
        };
        let status_clean = is_slot_clean_for_recycle(&slot_path);
        if reset_ok && clean_ok && status_clean {
            store.update_slot_state(
                slot_id,
                SlotState::Warm,
                current_head.as_deref(),
                Some(&current_dep_fp),
                slot.sparse_hash.as_deref(),
            )?;
            return Ok((true, false));
        }
    }

    destroy_slot_dir(repo_root, &slot_path)?;
    store.delete_slot(slot_id)?;
    Ok((false, true))
}

/// Returns true when the slot has no uncommitted tracked/untracked changes other than preserved
/// dependency caches/symlinks (`node_modules`, `.venv`, `.kite-space-ro-deps`).
/// On Unix, a `.gitignore` pattern with a trailing slash (`node_modules/`) does not match a symlink,
/// so `git status --porcelain` may report `?? node_modules` even when the slot is completely clean.
fn is_slot_clean_for_recycle(slot_path: &Path) -> bool {
    let Ok(out) = run_git(slot_path, &["--no-optional-locks", "status", "--porcelain"]) else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("?? ") else {
            return false;
        };
        let rel = rest.trim().trim_matches('"').trim_end_matches('/');
        if matches!(rel, "node_modules" | ".venv" | ".kite-space-ro-deps") {
            continue;
        }
        return false;
    }
    true
}

pub fn pool_status(store: &SpaceStore) -> Result<PoolStatus> {
    let slots = store.list_slots()?;
    let mut warm = 0;
    let mut leased = 0;
    let mut dirty = 0;
    let mut broken = 0;
    for s in &slots {
        match s.state {
            SlotState::Warm => warm += 1,
            SlotState::Leased => leased += 1,
            SlotState::Dirty => dirty += 1,
            SlotState::Broken => broken += 1,
        }
    }
    Ok(PoolStatus {
        warm,
        leased,
        dirty,
        broken,
        slots,
    })
}

pub fn prune_pool(repo_root: &Path, store: &SpaceStore, stale_secs: i64) -> Result<PoolPruneResult> {
    let stale_txs = store.mark_stale_transactions(stale_secs)?;
    let mut slots_removed = 0usize;
    let mut slots_recycled = 0usize;

    for tx in &stale_txs {
        if let Some(ref slot_id) = tx.slot_id {
            let dirty_files = tx
                .workspace_path
                .as_deref()
                .map(Path::new)
                .filter(|p| p.is_dir())
                .and_then(|p| crate::transaction::collect_slot_touched_files(p, &tx.base_sha).ok())
                .unwrap_or_default();
            if !dirty_files.is_empty() {
                // Never silently wipe unmerged dirty edits: preserve directory, record touched files,
                // and mark the slot Dirty so callers can surface explicit Land / Discard actions.
                let _ = store.update_sync(&tx.tx_id, &dirty_files, &tx.public_deltas);
                let _ = release_slot(repo_root, store, slot_id, true, false);
                continue;
            }
            let (recycled, removed) = release_slot(repo_root, store, slot_id, false, true)?;
            let _ = store.set_tx_state(&tx.tx_id, crate::types::TxState::Stale, None, true);
            if recycled {
                slots_recycled += 1;
            }
            if removed {
                slots_removed += 1;
            }
        }
    }

    // Also prune broken slots or slots whose directories disappeared.
    for slot in store.list_slots()? {
        let path = PathBuf::from(&slot.path);
        if slot.state == SlotState::Broken || !path.exists() {
            let _ = destroy_slot_dir(repo_root, &path);
            let _ = store.delete_slot(&slot.slot_id);
            slots_removed += 1;
        }
    }
    let _ = run_git(repo_root, &["worktree", "prune"]);

    Ok(PoolPruneResult {
        stale_transactions_marked: stale_txs.len(),
        slots_removed,
        slots_recycled,
    })
}

/// Safely destroys a worktree or overlay slot without ever deleting junction targets in `repo_root`.
pub fn destroy_slot_dir(repo_root: &Path, slot_path: &Path) -> Result<()> {
    if !slot_path.exists() {
        return Ok(());
    }
    unlink_ro_junctions(slot_path);

    #[cfg(target_os = "linux")]
    {
        if program_exists("fusermount3") {
            let _ = hidden_command("fusermount3")
                .args(["-u"])
                .arg(slot_path)
                .output();
        } else if program_exists("fusermount") {
            let _ = hidden_command("fusermount")
                .args(["-u"])
                .arg(slot_path)
                .output();
        }
    }

    let slot_str = slot_path.to_string_lossy().to_string();
    let rm = run_git(repo_root, &["worktree", "remove", "--force", &slot_str]);
    if rm.map(|o| !o.status.success()).unwrap_or(true) && slot_path.exists() {
        let _ = std::fs::remove_dir_all(slot_path);
        let _ = run_git(repo_root, &["worktree", "prune"]);
    }
    Ok(())
}

/// Safe dependency hydration: never mutates `repo_root` dependencies.
fn hydrate_dependencies(
    repo_root: &Path,
    slot_path: &Path,
    strategy: Strategy,
    policy: DepsPolicy,
    dep_fp: &str,
) -> Vec<String> {
    if policy == DepsPolicy::None {
        return Vec::new();
    }
    let mut hydrated = Vec::new();

    // 1. On CoW filesystems (ReFS / APFS / Btrfs / XFS), CoW-clone node_modules and .venv safely.
    if strategy == Strategy::CowReflink {
        for dep_dir in ["node_modules", ".venv"] {
            let src = repo_root.join(dep_dir);
            let dst = slot_path.join(dep_dir);
            if src.is_dir() && !dst.exists() && cow_clone_dir(&src, &dst).is_ok() {
                hydrated.push(format!("{dep_dir}:cow"));
            }
        }
        return hydrated;
    }

    // 2. On OverlayFS, lowerdir already exposes dependencies copy-on-write.
    if strategy == Strategy::Overlayfs {
        hydrated.push("overlayfs:inherited".to_string());
        return hydrated;
    }

    // 3. On NTFS / ext4 (WarmPool / PlainWorktree):
    //    - Auto mode uses package-manager content-addressed offline hardlinks (pnpm / bun / uv)
    //      so local installs never mutate repo_root/node_modules.
    //    - Readonly mode explicitly allows read-only junction/symlink when lockfile matches.
    if policy == DepsPolicy::Auto {
        if slot_path.join("pnpm-lock.yaml").is_file()
            && !slot_path.join("node_modules").exists()
            && program_exists("pnpm")
        {
            if let Ok(out) = hidden_command("pnpm")
                .current_dir(slot_path)
                .args(["install", "--offline", "--frozen-lockfile", "--ignore-scripts"])
                .output()
            {
                if out.status.success() {
                    hydrated.push("node_modules:pnpm-hardlink".to_string());
                }
            }
        } else if (slot_path.join("bun.lock").is_file() || slot_path.join("bun.lockb").is_file())
            && !slot_path.join("node_modules").exists()
            && program_exists("bun")
        {
            if let Ok(out) = hidden_command("bun")
                .current_dir(slot_path)
                .args(["install", "--frozen-lockfile", "--offline"])
                .output()
            {
                if out.status.success() {
                    hydrated.push("node_modules:bun-store".to_string());
                }
            }
        }

        if slot_path.join("uv.lock").is_file()
            && !slot_path.join(".venv").exists()
            && program_exists("uv")
        {
            if let Ok(out) = hidden_command("uv")
                .current_dir(slot_path)
                .args(["sync", "--offline", "--frozen", "--no-install-project"])
                .output()
            {
                if out.status.success() {
                    hydrated.push(".venv:uv-hardlink".to_string());
                }
            }
        }
    } else if policy == DepsPolicy::Readonly {
        let src_nm = normalize_native_path(&repo_root.join("node_modules"));
        let dst_nm = normalize_native_path(&slot_path.join("node_modules"));
        if src_nm.is_dir()
            && !dst_nm.exists()
            && std::fs::symlink_metadata(&dst_nm).is_err()
            && create_ro_junction(&src_nm, &dst_nm).is_ok()
        {
            let _ = std::fs::write(slot_path.join(".kite-space-ro-deps"), dep_fp);
            hydrated.push("node_modules:ro-junction".to_string());
        }
    }

    hydrated
}

fn create_ro_junction(target: &Path, link: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        let out = hidden_command("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()?;
        if out.status.success() && link.exists() {
            Ok(())
        } else {
            Err(SpaceError::invalid("mklink /J failed"))
        }
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, link)?;
        Ok(())
    }
}

/// Safely removes ONLY a junction/symlink `node_modules` inside `slot_path` without touching target files.
pub fn unlink_ro_junctions(slot_path: &Path) {
    let nm = slot_path.join("node_modules");
    if let Ok(meta) = std::fs::symlink_metadata(&nm) {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
            let is_reparse = (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                || meta.file_type().is_symlink();
            if is_reparse {
                let _ = std::fs::remove_dir(&nm);
            }
        }
        #[cfg(not(windows))]
        {
            if meta.file_type().is_symlink() {
                let _ = std::fs::remove_file(&nm);
            }
        }
    }
    let _ = std::fs::remove_file(slot_path.join(".kite-space-ro-deps"));
}

/// Recursively CoW-clones a directory tree using native reflinks, falling back per-file if needed.
pub fn cow_clone_dir(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_child = entry.path();
        let dst_child = dst.join(entry.file_name());
        if file_type.is_dir() {
            cow_clone_dir(&src_child, &dst_child)?;
        } else if file_type.is_file() && cow_clone_file(&src_child, &dst_child).is_err() {
            std::fs::copy(&src_child, &dst_child)?;
        }
    }
    Ok(())
}

/// Attempts an OS-native Copy-on-Write reflink clone of `src` to `dst`.
/// - Windows ReFS: `FSCTL_DUPLICATE_EXTENTS_TO_FILE`
/// - macOS APFS: `clonefile`
/// - Linux Btrfs/XFS: `FICLONE` ioctl
pub fn cow_clone_file(src: &Path, dst: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        windows_refs_clone_file(src, dst)
    }
    #[cfg(target_os = "macos")]
    {
        macos_apfs_clone_file(src, dst)
    }
    #[cfg(target_os = "linux")]
    {
        linux_ficlone_file(src, dst)
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (src, dst);
        Err(SpaceError::invalid("CoW reflink unsupported on this platform"))
    }
}

#[cfg(windows)]
fn windows_refs_clone_file(src: &Path, dst: &Path) -> Result<()> {
    use std::fs::{File, OpenOptions};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    const FSCTL_DUPLICATE_EXTENTS_TO_FILE: u32 = 0x0009_8344;

    #[repr(C)]
    struct DuplicateExtentsData {
        file_handle: HANDLE,
        source_file_offset: i64,
        target_file_offset: i64,
        byte_count: i64,
    }

    let src_file = File::open(src)?;
    let src_len = src_file.metadata()?.len();
    let dst_file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(dst)?;
    if src_len == 0 {
        return Ok(());
    }
    dst_file.set_len(src_len)?;

    // ReFS requires cluster-aligned byte counts (commonly 4 KiB or 64 KiB); round up to 64 KiB.
    const CLUSTER_ALIGN: u64 = 65_536;
    let aligned = src_len.div_ceil(CLUSTER_ALIGN) * CLUSTER_ALIGN;
    let data = DuplicateExtentsData {
        file_handle: src_file.as_raw_handle() as HANDLE,
        source_file_offset: 0,
        target_file_offset: 0,
        byte_count: aligned as i64,
    };
    let mut bytes_returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            dst_file.as_raw_handle() as HANDLE,
            FSCTL_DUPLICATE_EXTENTS_TO_FILE,
            (&data as *const DuplicateExtentsData).cast(),
            std::mem::size_of::<DuplicateExtentsData>() as u32,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        let _ = std::fs::remove_file(dst);
        return Err(SpaceError::invalid(format!(
            "FSCTL_DUPLICATE_EXTENTS_TO_FILE unavailable: {}",
            std::io::Error::last_os_error()
        )));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_apfs_clone_file(src: &Path, dst: &Path) -> Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        fn clonefile(src: *const std::ffi::c_char, dst: *const std::ffi::c_char, flags: u32) -> i32;
    }
    let c_src = CString::new(src.as_os_str().as_bytes())
        .map_err(|_| SpaceError::invalid("invalid source path"))?;
    let c_dst = CString::new(dst.as_os_str().as_bytes())
        .map_err(|_| SpaceError::invalid("invalid destination path"))?;
    let rc = unsafe { clonefile(c_src.as_ptr(), c_dst.as_ptr(), 0) };
    if rc == 0 {
        Ok(())
    } else {
        Err(SpaceError::invalid(format!(
            "clonefile failed: {}",
            std::io::Error::last_os_error()
        )))
    }
}

#[cfg(target_os = "linux")]
fn linux_ficlone_file(src: &Path, dst: &Path) -> Result<()> {
    use std::fs::{File, OpenOptions};
    use std::os::unix::io::AsRawFd;
    const FICLONE: std::ffi::c_ulong = 0x4004_9409;
    extern "C" {
        fn ioctl(fd: std::ffi::c_int, request: std::ffi::c_ulong, ...) -> std::ffi::c_int;
    }
    let src_file = File::open(src)?;
    let dst_file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(dst)?;
    let rc = unsafe { ioctl(dst_file.as_raw_fd(), FICLONE, src_file.as_raw_fd()) };
    if rc == 0 {
        Ok(())
    } else {
        let _ = std::fs::remove_file(dst);
        Err(SpaceError::invalid(format!(
            "FICLONE failed: {}",
            std::io::Error::last_os_error()
        )))
    }
}

pub fn validate_slot_id(slot_id: &str) -> Result<String> {
    validate_id("slot_id", slot_id)
}
