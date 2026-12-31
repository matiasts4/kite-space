#[cfg(feature = "semantic")]
use kite_space_core::exec::run_git;
use kite_space_core::types::TransactionRecord;
use kite_space_core::KiteSpaceEngine;
#[cfg(feature = "semantic")]
use kite_space_semantic::{
    detect_cross_file_conflicts, diff_exports, parse_compact_delta_symbol, LanguageKind,
    PublicDelta, SymbolKind,
};
#[cfg(feature = "semantic")]
use std::path::Path;

/// Extracts compact `publicDeltas` strings for every touched source file in `tx`.
#[cfg(feature = "semantic")]
pub(crate) fn compute_public_deltas(
    engine: &KiteSpaceEngine,
    tx: &TransactionRecord,
    touched_files: &[String],
) -> Vec<String> {
    let Some(slot_str) = tx.workspace_path.as_deref() else {
        return Vec::new();
    };
    let slot_dir = Path::new(slot_str);
    let mut out = Vec::new();

    for rel in touched_files {
        if LanguageKind::from_path(rel).is_none() {
            continue;
        }
        let base_src = read_git_blob(engine.repo_root(), &tx.base_sha, rel);
        let head_src = read_slot_file(slot_dir, rel);
        if base_src.is_none() && head_src.is_none() {
            continue;
        }
        for delta in diff_exports(rel, base_src.as_deref(), head_src.as_deref()) {
            out.push(delta.to_compact_string());
        }
    }

    out
}

#[cfg(not(feature = "semantic"))]
pub(crate) fn compute_public_deltas(
    _engine: &KiteSpaceEngine,
    _tx: &TransactionRecord,
    _touched_files: &[String],
) -> Vec<String> {
    Vec::new()
}

/// Computes compact cross-file semantic conflict strings comparing sibling peer deltas
/// against the touched/candidate source files in `tx`.
#[cfg(feature = "semantic")]
pub(crate) fn compute_symbol_conflicts(
    engine: &KiteSpaceEngine,
    tx: &TransactionRecord,
    candidate_files: &[String],
) -> Vec<String> {
    let Some(slot_str) = tx.workspace_path.as_deref() else {
        return Vec::new();
    };
    let slot_dir = Path::new(slot_str);

    let mut self_files: Vec<(String, String)> = Vec::new();
    let mut seen_paths = std::collections::BTreeSet::new();
    for rel in tx.touched_files.iter().chain(candidate_files.iter()) {
        if LanguageKind::from_path(rel).is_none() || !seen_paths.insert(rel.as_str()) {
            continue;
        }
        if let Some(src) = read_slot_file(slot_dir, rel) {
            self_files.push((rel.clone(), src));
        }
    }
    if self_files.is_empty() {
        return Vec::new();
    }

    let peers = match engine.list_actionable_transactions() {
        Ok(list) => list,
        Err(_) => return Vec::new(),
    };

    let mut peer_deltas: Vec<(String, Vec<PublicDelta>)> = Vec::new();
    for peer in peers {
        if peer.tx_id == tx.tx_id {
            continue;
        }
        let mut deltas = Vec::new();
        if let Some(peer_slot) = peer.workspace_path.as_deref() {
            let peer_dir = Path::new(peer_slot);
            for rel in &peer.touched_files {
                if LanguageKind::from_path(rel).is_none() {
                    continue;
                }
                let base_src = read_git_blob(engine.repo_root(), &peer.base_sha, rel);
                let head_src = read_slot_file(peer_dir, rel);
                deltas.extend(diff_exports(rel, base_src.as_deref(), head_src.as_deref()));
            }
        }
        if deltas.is_empty() && !peer.public_deltas.is_empty() {
            for compact in &peer.public_deltas {
                if let Some((change, file, symbol)) = parse_compact_delta_symbol(compact) {
                    deltas.push(PublicDelta {
                        file,
                        symbol,
                        kind: SymbolKind::Function,
                        change,
                        before: None,
                        after: None,
                    });
                }
            }
        }
        if !deltas.is_empty() {
            peer_deltas.push((peer.tx_id, deltas));
        }
    }

    if peer_deltas.is_empty() {
        return Vec::new();
    }

    detect_cross_file_conflicts(&peer_deltas, &self_files)
        .into_iter()
        .map(|c| c.to_compact_string())
        .collect()
}

#[cfg(not(feature = "semantic"))]
pub(crate) fn compute_symbol_conflicts(
    _engine: &KiteSpaceEngine,
    _tx: &TransactionRecord,
    _candidate_files: &[String],
) -> Vec<String> {
    Vec::new()
}

#[cfg(feature = "semantic")]
fn read_git_blob(repo_root: &Path, rev: &str, rel_path: &str) -> Option<String> {
    let git_path = rel_path.replace('\\', "/");
    let spec = format!("{rev}:{git_path}");
    let out = run_git(repo_root, &["show", &spec]).ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

#[cfg(feature = "semantic")]
fn read_slot_file(slot_dir: &Path, rel_path: &str) -> Option<String> {
    let full = slot_dir.join(rel_path);
    if !full.is_file() {
        return None;
    }
    std::fs::read_to_string(full).ok()
}
