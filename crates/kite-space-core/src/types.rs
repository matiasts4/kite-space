use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SCHEMA_VERSION: &str = "1.0";
pub const DB_SCHEMA_VERSION: &str = "2.0";
pub const DEFAULT_INTEGRATION_REF: &str = "refs/heads/kite-space/integration";
pub const DEFAULT_RADAR_MAX_TOKENS: usize = 250;
pub const DEFAULT_INSPECT_MAX_BYTES: usize = 16 * 1024;
pub const DEFAULT_STALE_SECS: i64 = 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Strategy {
    CowReflink,
    Overlayfs,
    WarmPool,
    PlainWorktree,
}

impl Strategy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::CowReflink => "cow-reflink",
            Self::Overlayfs => "overlayfs",
            Self::WarmPool => "warm-pool",
            Self::PlainWorktree => "plain-worktree",
        }
    }

    pub fn parse_opt(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cow" | "cow-reflink" | "reflink" => Some(Self::CowReflink),
            "overlay" | "overlayfs" => Some(Self::Overlayfs),
            "warm" | "warm-pool" | "pool" => Some(Self::WarmPool),
            "plain" | "plain-worktree" | "worktree" => Some(Self::PlainWorktree),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepsPolicy {
    Auto,
    Readonly,
    None,
}

impl DepsPolicy {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "readonly" | "ro" => Some(Self::Readonly),
            "none" | "off" => Some(Self::None),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotState {
    Warm,
    Leased,
    Dirty,
    Broken,
}

impl SlotState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Warm => "warm",
            Self::Leased => "leased",
            Self::Dirty => "dirty",
            Self::Broken => "broken",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "warm" => Self::Warm,
            "leased" => Self::Leased,
            "dirty" => Self::Dirty,
            _ => Self::Broken,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxState {
    Active,
    Verifying,
    Landing,
    Parked,
    Landed,
    Aborted,
    Stale,
}

impl TxState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Verifying => "verifying",
            Self::Landing => "landing",
            Self::Parked => "parked",
            Self::Landed => "landed",
            Self::Aborted => "aborted",
            Self::Stale => "stale",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "active" => Self::Active,
            "verifying" => Self::Verifying,
            "landing" => Self::Landing,
            "parked" => Self::Parked,
            "landed" => Self::Landed,
            "aborted" => Self::Aborted,
            _ => Self::Stale,
        }
    }

    pub fn is_live(&self) -> bool {
        matches!(self, Self::Active | Self::Verifying | Self::Landing)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    Path,
    Glob,
    Symbol,
}

impl ClaimKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Glob => "glob",
            Self::Symbol => "symbol",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "path" => Some(Self::Path),
            "glob" => Some(Self::Glob),
            "symbol" => Some(Self::Symbol),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimMode {
    Write,
    ReadDep,
    Contract,
}

impl ClaimMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::ReadDep => "read_dep",
            Self::Contract => "contract",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "write" => Some(Self::Write),
            "read_dep" | "read-dep" => Some(Self::ReadDep),
            "contract" => Some(Self::Contract),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LandMode {
    RefCommit,
    ApplyWorkingTree,
}

impl LandMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::RefCommit => "ref-commit",
            Self::ApplyWorkingTree => "apply-working-tree",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ref-commit" | "ref_commit" | "ref" => Some(Self::RefCommit),
            "apply-working-tree" | "apply_working_tree" | "working-tree" | "apply" => {
                Some(Self::ApplyWorkingTree)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProbeInfo {
    pub repo_root: String,
    pub git_common_dir: String,
    pub state_dir: String,
    pub os: String,
    pub filesystem: String,
    pub git_version: String,
    pub recommended_strategy: Strategy,
    pub available_strategies: Vec<Strategy>,
    pub package_managers: Vec<String>,
    pub shared_cargo_target_dir: Option<String>,
    pub warm_slots: usize,
    pub active_transactions: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SlotRecord {
    pub slot_id: String,
    pub path: String,
    pub strategy: Strategy,
    pub state: SlotState,
    pub base_sha: Option<String>,
    pub dep_fingerprint: Option<String>,
    pub sparse_hash: Option<String>,
    pub last_used_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VerificationEvidence {
    pub check: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub exit_code: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_hash: Option<String>,
    pub verified_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClaimRecord {
    pub claim_id: String,
    pub tx_id: String,
    pub kind: ClaimKind,
    pub target: String,
    pub mode: ClaimMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TransactionRecord {
    pub schema_version: String,
    pub tx_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_index: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_tx_id: Option<String>,
    pub slot_id: Option<String>,
    pub workspace_path: Option<String>,
    pub agent_id: String,
    pub role: Option<String>,
    pub intent: String,
    pub base_sha: String,
    pub target_ref: String,
    pub strategy: Strategy,
    pub state: TxState,
    pub touched_files: Vec<String>,
    pub public_deltas: Vec<String>,
    pub evidence: Vec<VerificationEvidence>,
    pub landed_sha: Option<String>,
    pub heartbeat_at: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BeginRequest {
    pub agent_id: String,
    pub intent: String,
    pub role: Option<String>,
    pub base_ref: Option<String>,
    pub target_ref: Option<String>,
    pub scope: Vec<String>,
    pub strategy: Option<Strategy>,
    pub deps: DepsPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BeginResult {
    pub tx: TransactionRecord,
    pub workspace_path: String,
    pub reused_warm_slot: bool,
    pub hydrated_deps: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncResult {
    pub tx_id: String,
    pub touched_files: Vec<String>,
    pub public_deltas: Vec<String>,
    pub heartbeat_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LandRequest {
    pub tx_id: String,
    pub target_ref: Option<String>,
    pub mode: LandMode,
    pub message: Option<String>,
    pub require_evidence: bool,
    pub dry_run: bool,
    pub keep_slot: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LandOutcome {
    pub tx_id: String,
    pub landed: bool,
    pub dry_run: bool,
    pub mode: LandMode,
    pub target_ref: String,
    pub landed_sha: Option<String>,
    pub manifest_ref: Option<String>,
    pub files_changed: Vec<String>,
    pub conflicts: Vec<String>,
    pub symbol_conflicts: Vec<String>,
    pub slot_recycled: bool,
    pub slot_removed: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AbortOutcome {
    pub tx_id: String,
    pub state: TxState,
    pub slot_recycled: bool,
    pub slot_removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RadarPeer {
    pub tx_id: String,
    pub agent_id: String,
    pub role: Option<String>,
    pub intent: String,
    pub state: TxState,
    pub claims: Vec<String>,
    pub touched_count: usize,
    pub top_paths: Vec<String>,
    pub public_deltas: Vec<String>,
    pub overlap_warning: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RadarSnapshot {
    pub latest_seq: i64,
    pub estimated_tokens: usize,
    pub truncated: bool,
    pub compact_text: String,
    pub peers: Vec<RadarPeer>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InspectMode {
    Summary,
    Diff,
    File {
        path: String,
        start_line: Option<usize>,
        end_line: Option<usize>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InspectResult {
    pub tx_id: String,
    pub agent_id: String,
    pub kind: String,
    pub path: Option<String>,
    pub total_lines: Option<usize>,
    pub truncated: bool,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlapSeverity {
    None,
    Advisory,
    ConflictLikely,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PathOverlap {
    pub path: String,
    pub peer_tx_id: String,
    pub peer_agent_id: String,
    pub source: String, // "claim" | "touched"
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ContractOverlap {
    pub target: String,
    pub peer_tx_id: String,
    pub peer_agent_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OverlapReport {
    pub tx_id: String,
    pub severity: OverlapSeverity,
    pub path_overlaps: Vec<PathOverlap>,
    pub contract_overlaps: Vec<ContractOverlap>,
    pub base_drift: Vec<String>,
    pub symbol_conflicts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PoolStatus {
    pub warm: usize,
    pub leased: usize,
    pub dirty: usize,
    pub broken: usize,
    pub slots: Vec<SlotRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PoolPruneResult {
    pub stale_transactions_marked: usize,
    pub slots_removed: usize,
    pub slots_recycled: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ParkOutcome {
    pub tx_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    pub checkpoint_ref: String,
    pub checkpoint_sha: String,
    pub files_saved: usize,
    pub slot_recycled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RebaseOutcome {
    pub tx_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    pub onto_ref: String,
    pub old_base_sha: String,
    pub new_base_sha: String,
    pub files_rebased: usize,
    pub clean: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DoctorReport {
    pub git_version: String,
    pub os: String,
    pub filesystem: String,
    pub journal_mode: String,
    pub warm_slots: usize,
    pub leased_slots: usize,
    pub dirty_slots: usize,
    pub broken_slots: usize,
    pub orphan_slot_dirs: Vec<String>,
    pub stale_tx_count: usize,
    pub parked_tx_count: usize,
    pub config_present: bool,
    pub config_valid: bool,
    pub config_warnings: Vec<String>,
    pub kite_ctx_detected: bool,
}
