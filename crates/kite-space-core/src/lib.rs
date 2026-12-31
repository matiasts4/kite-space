pub mod config;
pub mod error;
pub mod exec;
pub mod fs_probe;
pub mod lifecycle;
pub mod peer;
pub mod physical;
pub mod store;
mod store_migrate;
pub mod transaction;
pub mod types;
pub mod validate;

use crate::error::{Result, SpaceError};
use crate::exec::{normalize_native_path, resolve_repo_paths};
use crate::fs_probe::build_probe_info;
use crate::store::SpaceStore;
use crate::types::{
    AbortOutcome, BeginRequest, BeginResult, ClaimKind, ClaimMode, ClaimRecord, DoctorReport,
    InspectMode, InspectResult, LandOutcome, LandRequest, OverlapReport, ParkOutcome,
    PoolPruneResult, PoolStatus, ProbeInfo, RadarSnapshot, RebaseOutcome, SlotRecord, SyncResult,
    TransactionRecord, VerificationEvidence,
};
use std::path::{Path, PathBuf};

/// Stateless, SQLite-WAL coordinated KiteSpace engine anchored to `<git-common-dir>/kite-space/`.
#[derive(Debug, Clone)]
pub struct KiteSpaceEngine {
    repo_root: PathBuf,
    git_common_dir: PathBuf,
    state_dir: PathBuf,
    store: SpaceStore,
}

impl KiteSpaceEngine {
    /// Opens or initializes the KiteSpace store for any directory inside a Git repository.
    pub fn open(repo_or_subdir: &Path) -> Result<Self> {
        let (git_common_dir, repo_root) = resolve_repo_paths(repo_or_subdir)?;
        let state_dir = match std::env::var_os("KITE_SPACE_ROOT") {
            Some(custom) if !custom.is_empty() => normalize_native_path(Path::new(&custom)),
            _ => normalize_native_path(&git_common_dir.join("kite-space")),
        };
        let store = SpaceStore::open(&state_dir)?;
        Ok(Self {
            repo_root,
            git_common_dir,
            state_dir,
            store,
        })
    }

    /// Opens with an explicit state root (useful for tests or host-managed Dev Drive mounts).
    pub fn open_with_state_dir(repo_or_subdir: &Path, state_dir: &Path) -> Result<Self> {
        let (git_common_dir, repo_root) = resolve_repo_paths(repo_or_subdir)?;
        let state_dir = normalize_native_path(state_dir);
        let store = SpaceStore::open(&state_dir)?;
        Ok(Self {
            repo_root,
            git_common_dir,
            state_dir,
            store,
        })
    }

    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    pub fn git_common_dir(&self) -> &Path {
        &self.git_common_dir
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn store(&self) -> &SpaceStore {
        &self.store
    }

    pub fn probe(&self) -> Result<ProbeInfo> {
        let (warm_slots, active_transactions) = self.store.counts()?;
        let info = build_probe_info(
            &self.repo_root,
            &self.git_common_dir,
            &self.state_dir,
            warm_slots,
            active_transactions,
        );
        let _ = self
            .store
            .set_meta("fs_capabilities_json", &serde_json::to_string(&info)?);
        Ok(info)
    }

    pub fn begin(&self, req: BeginRequest) -> Result<BeginResult> {
        transaction::begin_transaction(
            &self.repo_root,
            &self.git_common_dir,
            &self.state_dir,
            &self.store,
            req,
        )
    }

    pub fn begin_with_options(
        &self,
        req: BeginRequest,
        slug: Option<String>,
        parent_tx_id: Option<String>,
    ) -> Result<BeginResult> {
        transaction::begin_transaction_with_options(
            &self.repo_root,
            &self.git_common_dir,
            &self.state_dir,
            &self.store,
            req,
            slug,
            parent_tx_id,
        )
    }

    pub fn get_transaction(&self, tx_id: &str) -> Result<TransactionRecord> {
        self.store.get_transaction(tx_id)
    }

    /// Resolves a transaction by explicit `tx_id`, explicit `slug`, `KITE_SPACE_TX_ID` env var,
    /// or `cwd` inside a live slot's `workspace_path`.
    pub fn resolve_tx_ref(
        &self,
        tx_or_slug: Option<&str>,
        cwd: Option<&Path>,
    ) -> Result<TransactionRecord> {
        if let Some(raw) = tx_or_slug.map(str::trim).filter(|s| !s.is_empty()) {
            if let Ok(tx) = self.store.get_transaction(raw) {
                return Ok(tx);
            }
            if let Some(tx) = self.store.get_transaction_by_slug(raw)? {
                return Ok(tx);
            }
            return Err(SpaceError::not_found(format!(
                "transaction or slug not found: '{raw}'"
            )));
        }
        if let Ok(env_id) = std::env::var("KITE_SPACE_TX_ID") {
            let trimmed = env_id.trim();
            if !trimmed.is_empty() {
                if let Ok(tx) = self.store.get_transaction(trimmed) {
                    return Ok(tx);
                }
                if let Some(tx) = self.store.get_transaction_by_slug(trimmed)? {
                    return Ok(tx);
                }
            }
        }
        if let Some(dir) = cwd {
            if let Some(tx) = self.store.find_tx_by_cwd(dir)? {
                return Ok(tx);
            }
        }
        Err(SpaceError::not_found(
            "unable to resolve transaction (pass tx_id/slug, set KITE_SPACE_TX_ID, or run inside a live slot)",
        ))
    }

    pub fn list_transactions(&self, include_closed: bool) -> Result<Vec<TransactionRecord>> {
        self.store.list_transactions(include_closed)
    }

    pub fn list_actionable_transactions(&self) -> Result<Vec<TransactionRecord>> {
        self.store.list_actionable_transactions()
    }

    pub fn park(&self, tx_id: &str) -> Result<ParkOutcome> {
        lifecycle::park_transaction(&self.repo_root, &self.state_dir, &self.store, tx_id)
    }

    pub fn resume(&self, tx_id: &str) -> Result<BeginResult> {
        lifecycle::resume_transaction(
            &self.repo_root,
            &self.git_common_dir,
            &self.state_dir,
            &self.store,
            tx_id,
        )
    }

    pub fn rebase(&self, tx_id: &str, onto_ref: Option<&str>) -> Result<RebaseOutcome> {
        lifecycle::rebase_transaction(
            &self.repo_root,
            &self.git_common_dir,
            &self.state_dir,
            &self.store,
            tx_id,
            onto_ref,
        )
    }

    pub fn doctor(&self) -> Result<DoctorReport> {
        lifecycle::doctor(&self.repo_root, &self.state_dir, &self.store)
    }

    pub fn run_configured_verify(
        &self,
        tx_id: &str,
        check_name: Option<&str>,
    ) -> Result<Vec<VerificationEvidence>> {
        config::run_configured_verify(
            &self.repo_root,
            &self.state_dir,
            &self.store,
            tx_id,
            check_name,
        )
    }

    pub fn sync(&self, tx_id: &str, extra_deltas: &[String]) -> Result<SyncResult> {
        transaction::sync_transaction(&self.store, tx_id, extra_deltas)
    }

    pub fn verify(
        &self,
        tx_id: &str,
        check: &str,
        exit_code: i32,
        command: Option<String>,
        digest: Option<String>,
    ) -> Result<TransactionRecord> {
        transaction::attach_verification(&self.store, tx_id, check, exit_code, command, digest)
    }

    pub fn land(&self, req: LandRequest) -> Result<LandOutcome> {
        transaction::land_transaction(&self.repo_root, &self.state_dir, &self.store, req)
    }

    pub fn abort(&self, tx_id: &str, discard_dirty: bool) -> Result<AbortOutcome> {
        transaction::abort_transaction(&self.repo_root, &self.store, tx_id, discard_dirty)
    }

    pub fn claim(
        &self,
        tx_id: &str,
        kind: ClaimKind,
        target: &str,
        mode: ClaimMode,
        note: Option<String>,
        ttl_secs: Option<i64>,
    ) -> Result<ClaimRecord> {
        peer::add_claim(&self.store, tx_id, kind, target, mode, note, ttl_secs)
    }

    pub fn unclaim(&self, tx_id: &str, claim_id: &str) -> Result<bool> {
        peer::remove_claim(&self.store, tx_id, claim_id)
    }

    pub fn radar(
        &self,
        exclude_tx: Option<&str>,
        since_seq: Option<i64>,
        max_tokens: Option<usize>,
    ) -> Result<RadarSnapshot> {
        peer::build_radar(&self.store, exclude_tx, since_seq, max_tokens)
    }

    pub fn inspect(
        &self,
        tx_id: &str,
        mode: InspectMode,
        max_bytes: Option<usize>,
    ) -> Result<InspectResult> {
        peer::inspect_peer(&self.store, tx_id, mode, max_bytes)
    }

    pub fn check_overlap(
        &self,
        tx_id: &str,
        candidate_paths: &[String],
        pre_land: bool,
    ) -> Result<OverlapReport> {
        peer::check_overlap(&self.repo_root, &self.store, tx_id, candidate_paths, pre_land)
    }

    pub fn pool_status(&self) -> Result<PoolStatus> {
        physical::pool_status(&self.store)
    }

    pub fn pool_warm(&self, count: usize) -> Result<Vec<SlotRecord>> {
        physical::warm_pool_slots(&self.repo_root, &self.state_dir, &self.store, count)
    }

    pub fn pool_prune(&self, stale_secs: i64) -> Result<PoolPruneResult> {
        physical::prune_pool(&self.repo_root, &self.store, stale_secs)
    }
}
