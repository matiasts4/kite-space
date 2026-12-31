use crate::error::{ErrorCode, Result, SpaceError};
use crate::exec::{git_trimmed, hidden_command};
use crate::fs_probe::resolve_shared_cargo_target_dir;
use crate::store::{now_unix_secs, SpaceStore};
use crate::types::{DepsPolicy, Strategy, VerificationEvidence};
use crate::validate::{glob_matches, normalize_rel_path, resolve_confined_file, validate_id};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

pub const CONFIG_FILE_NAME: &str = ".kitespace.toml";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct KiteSpaceConfig {
    pub workspace: WorkspaceConfig,
    pub ports: PortsConfig,
    pub verify: VerifyConfig,
    pub hooks: HooksConfig,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceConfig {
    pub strategy: Option<Strategy>,
    pub deps: Option<DepsPolicy>,
    pub copy_env: Vec<String>,
    pub protected_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PortsConfig {
    pub base: u16,
    pub stride: u16,
    pub env: Vec<String>,
}

impl Default for PortsConfig {
    fn default() -> Self {
        Self {
            base: 3000,
            stride: 10,
            env: vec!["PORT".to_string()],
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VerifyConfig {
    pub checks: Vec<VerifyCheckConfig>,
    pub require_on_land: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyCheckConfig {
    pub name: String,
    pub cmd: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HooksConfig {
    pub post_create: Option<String>,
    pub pre_land: Option<String>,
}

/// Loads and parses optional `<repo_root>/.kitespace.toml`.
pub fn load_config(repo_root: &Path) -> Result<Option<KiteSpaceConfig>> {
    let path = repo_root.join(CONFIG_FILE_NAME);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&path).map_err(|e| {
        SpaceError::invalid(format!("failed to read {CONFIG_FILE_NAME}: {e}"))
    })?;
    let cfg: KiteSpaceConfig = toml::from_str(&raw).map_err(|e| {
        SpaceError::invalid(format!("failed to parse {CONFIG_FILE_NAME}: {e}"))
    })?;
    Ok(Some(cfg))
}

/// Inspects `<repo_root>/.kitespace.toml` for `doctor` diagnostics without failing.
pub fn load_config_diagnostics(repo_root: &Path) -> (bool, bool, Vec<String>) {
    let path = repo_root.join(CONFIG_FILE_NAME);
    if !path.is_file() {
        return (false, true, Vec::new());
    }
    let mut warnings = Vec::new();
    let cfg = match load_config(repo_root) {
        Ok(Some(c)) => c,
        Ok(None) => return (false, true, Vec::new()),
        Err(e) => {
            warnings.push(e.message);
            return (true, false, warnings);
        }
    };

    for raw in &cfg.workspace.copy_env {
        if let Err(err) = normalize_rel_path(raw) {
            warnings.push(format!("invalid copy_env path '{raw}': {}", err.message));
        } else if !repo_root.join(raw).exists() {
            warnings.push(format!("copy_env source not found: '{raw}'"));
        }
    }
    if cfg.ports.stride == 0 && !cfg.ports.env.is_empty() {
        warnings.push("ports.stride is 0; concurrent slots will receive identical ports".to_string());
    }
    for check in &cfg.verify.checks {
        if check.name.trim().is_empty() || check.cmd.trim().is_empty() {
            warnings.push("verify.checks contains an entry with empty name or cmd".to_string());
        }
    }
    (true, true, warnings)
}

/// Safely copies configured `copy_env` files from `repo_root` into `slot_path`.
/// Rejects `..`, absolute paths, `.git`, and symlink escapes outside `repo_root`.
/// Copies only when destination does not already exist in the slot.
pub fn copy_env_files(repo_root: &Path, slot_path: &Path, copy_env: &[String]) -> Result<Vec<String>> {
    let mut copied = Vec::new();
    for raw in copy_env {
        let rel = normalize_rel_path(raw)?;
        let src_candidate = repo_root.join(&rel);
        // Reject symlink escapes even if target doesn't exist yet (only check confinement if it exists).
        if std::fs::symlink_metadata(&src_candidate).is_err() {
            continue;
        }
        let (norm_rel, canonical_src) = resolve_confined_file(repo_root, &rel)?;
        let dst = slot_path.join(&norm_rel);
        if dst.exists() {
            continue;
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&canonical_src, &dst)?;
        copied.push(norm_rel);
    }
    Ok(copied)
}

/// Builds the deterministic environment map injected into a workspace slot.
pub fn build_slot_env(
    repo_root: &Path,
    state_dir: &Path,
    tx_id: &str,
    slot_index: Option<i64>,
    cfg: Option<&KiteSpaceConfig>,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("KITE_SPACE_TX_ID".to_string(), tx_id.to_string());
    env.insert(
        "KITE_SPACE_STATE_DIR".to_string(),
        state_dir.to_string_lossy().to_string(),
    );
    if let Some(target_dir) = resolve_shared_cargo_target_dir(repo_root) {
        env.insert(
            "CARGO_TARGET_DIR".to_string(),
            target_dir.to_string_lossy().to_string(),
        );
    }
    if let Some(idx) = slot_index {
        let clamped_idx = idx.max(1);
        env.insert("KITE_SPACE_SLOT_INDEX".to_string(), clamped_idx.to_string());
        if let Some(c) = cfg {
            let offset = (clamped_idx as u64)
                .saturating_sub(1)
                .saturating_mul(c.ports.stride as u64);
            let port = (c.ports.base as u64).saturating_add(offset).min(u16::MAX as u64);
            let port_str = port.to_string();
            for var in &c.ports.env {
                let name = var.trim();
                if !name.is_empty() {
                    env.insert(name.to_string(), port_str.clone());
                }
            }
        }
    }
    env
}

/// Rejects landing when any modified file matches `workspace.protected_paths`.
pub fn check_protected_paths(
    cfg: Option<&KiteSpaceConfig>,
    files_changed: &[String],
) -> Result<()> {
    let Some(c) = cfg else {
        return Ok(());
    };
    if c.workspace.protected_paths.is_empty() {
        return Ok(());
    }
    let mut blocked = Vec::new();
    for file in files_changed {
        for pat in &c.workspace.protected_paths {
            if glob_matches(pat, file) {
                blocked.push(format!("{file} (matched '{pat}')"));
                break;
            }
        }
    }
    if !blocked.is_empty() {
        return Err(SpaceError::new(
            ErrorCode::OverlapConflict,
            format!(
                "land blocked by protected_paths in {CONFIG_FILE_NAME}: {}",
                blocked.join(", ")
            ),
        ));
    }
    Ok(())
}

/// Runs a shell command inside `cwd` using `hidden_command` (zero visible console windows on Windows).
/// Returns `(exit_code, sha256_digest_of_output)`.
pub fn run_shell_command(
    cwd: &Path,
    cmd_str: &str,
    env: &BTreeMap<String, String>,
) -> Result<(i32, String)> {
    let mut cmd = if cfg!(windows) {
        let mut c = hidden_command("cmd");
        c.args(["/C", cmd_str]);
        c
    } else {
        let mut c = hidden_command("sh");
        c.args(["-c", cmd_str]);
        c
    };
    cmd.current_dir(cwd);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().map_err(|e| {
        SpaceError::new(
            ErrorCode::IoError,
            format!("failed to execute command '{cmd_str}': {e}"),
        )
    })?;
    let exit_code = out.status.code().unwrap_or(1);
    let mut hasher = Sha256::new();
    hasher.update(&out.stdout);
    hasher.update(&out.stderr);
    let digest = hex::encode(hasher.finalize());
    Ok((exit_code, digest))
}

/// Runs configured `.kitespace.toml` verification check(s) inside the transaction slot
/// and attaches real `VerificationEvidence` records to the transaction.
pub fn run_configured_verify(
    repo_root: &Path,
    state_dir: &Path,
    store: &SpaceStore,
    tx_id: &str,
    check_name: Option<&str>,
) -> Result<Vec<VerificationEvidence>> {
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
        .map(Path::new)
        .ok_or_else(|| SpaceError::not_found(format!("transaction '{tx_id}' has no workspace slot")))?;

    let cfg = load_config(repo_root)?.ok_or_else(|| {
        SpaceError::not_found(format!("no {CONFIG_FILE_NAME} found in {}", repo_root.display()))
    })?;
    if cfg.verify.checks.is_empty() {
        return Err(SpaceError::invalid(format!(
            "{CONFIG_FILE_NAME} defines no [verify].checks entries"
        )));
    }

    let selected: Vec<&VerifyCheckConfig> = match check_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(target) => {
            let matches: Vec<&VerifyCheckConfig> = cfg
                .verify
                .checks
                .iter()
                .filter(|c| c.name == target)
                .collect();
            if matches.is_empty() {
                return Err(SpaceError::not_found(format!(
                    "verify check '{target}' not found in {CONFIG_FILE_NAME}"
                )));
            }
            matches
        }
        None => cfg.verify.checks.iter().collect(),
    };

    let env = build_slot_env(repo_root, state_dir, &tx_id, tx.slot_index, Some(&cfg));
    let tree_hash = git_trimmed(slot_path, &["rev-parse", "HEAD^{tree}"]);
    let mut results = Vec::with_capacity(selected.len());

    for check in selected {
        let (exit_code, digest) = run_shell_command(slot_path, &check.cmd, &env)?;
        let ev = VerificationEvidence {
            check: check.name.clone(),
            command: Some(check.cmd.clone()),
            exit_code,
            digest: Some(digest),
            tree_hash: tree_hash.clone(),
            verified_at: now_unix_secs(),
        };
        store.append_evidence(&tx_id, ev.clone())?;
        results.push(ev);
    }

    Ok(results)
}
