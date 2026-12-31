use std::collections::{BTreeMap, HashSet};

use crate::extract::extract_exports;
use crate::refs::find_symbol_references;
use crate::types::{DeltaKind, ExportedSymbol, PublicDelta, SymbolConflict};

/// Diff exported symbols between an optional base source and head source for `path`.
pub fn diff_exports(
    path: &str,
    base_source: Option<&str>,
    head_source: Option<&str>,
) -> Vec<PublicDelta> {
    let base_map = index_by_name(base_source.map(|s| extract_exports(path, s)).unwrap_or_default());
    let head_map = index_by_name(head_source.map(|s| extract_exports(path, s)).unwrap_or_default());

    let mut deltas = Vec::new();

    for (name, base_sym) in &base_map {
        match head_map.get(name) {
            None => deltas.push(PublicDelta {
                file: path.to_string(),
                symbol: name.clone(),
                kind: base_sym.kind,
                change: DeltaKind::Removed,
                before: Some(base_sym.signature.clone()),
                after: None,
            }),
            Some(head_sym) => {
                if base_sym.signature != head_sym.signature || base_sym.kind != head_sym.kind {
                    deltas.push(PublicDelta {
                        file: path.to_string(),
                        symbol: name.clone(),
                        kind: head_sym.kind,
                        change: DeltaKind::SignatureChanged,
                        before: Some(base_sym.signature.clone()),
                        after: Some(head_sym.signature.clone()),
                    });
                }
            }
        }
    }

    for (name, head_sym) in &head_map {
        if !base_map.contains_key(name) {
            deltas.push(PublicDelta {
                file: path.to_string(),
                symbol: name.clone(),
                kind: head_sym.kind,
                change: DeltaKind::Added,
                before: None,
                after: Some(head_sym.signature.clone()),
            });
        }
    }

    deltas
}

fn index_by_name(symbols: Vec<ExportedSymbol>) -> BTreeMap<String, ExportedSymbol> {
    let mut map = BTreeMap::new();
    for sym in symbols {
        map.entry(sym.name.clone()).or_insert(sym);
    }
    map
}

/// Analyze semantic export deltas across a batch of `(path, base_source, head_source)` tuples.
pub fn analyze_files_deltas(
    files: &[(String, Option<String>, Option<String>)],
) -> Vec<PublicDelta> {
    let mut all = Vec::new();
    for (path, base, head) in files {
        all.extend(diff_exports(path, base.as_deref(), head.as_deref()));
    }
    all
}

fn normalize_path_key(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    normalized
        .strip_prefix("./")
        .unwrap_or(&normalized)
        .to_string()
}

/// Detect cross-file conflicts where a peer removed or changed the signature of an exported
/// symbol in File A and `self_files` references that symbol in File B.
///
/// Same-file self-references (`delta.file == self_file`) are excluded.
pub fn detect_cross_file_conflicts(
    peer_deltas: &[(String, Vec<PublicDelta>)],
    self_files: &[(String, String)],
) -> Vec<SymbolConflict> {
    let mut breaking_by_symbol: BTreeMap<&str, Vec<(&str, &PublicDelta, String)>> = BTreeMap::new();

    for (tx_id, deltas) in peer_deltas {
        for delta in deltas {
            if !matches!(delta.change, DeltaKind::Removed | DeltaKind::SignatureChanged) {
                continue;
            }
            let peer_norm = normalize_path_key(&delta.file);
            breaking_by_symbol
                .entry(delta.symbol.as_str())
                .or_default()
                .push((tx_id.as_str(), delta, peer_norm));
        }
    }

    if breaking_by_symbol.is_empty() || self_files.is_empty() {
        return Vec::new();
    }

    let symbol_names: Vec<&str> = breaking_by_symbol.keys().copied().collect();
    let mut seen: HashSet<(String, String, String, String, usize)> = HashSet::new();
    let mut conflicts = Vec::new();

    for (self_file, self_source) in self_files {
        let self_norm = normalize_path_key(self_file);
        let refs = find_symbol_references(self_file, self_source, &symbol_names);
        for sym_ref in refs {
            let Some(entries) = breaking_by_symbol.get(sym_ref.symbol.as_str()) else {
                continue;
            };
            for (tx_id, delta, peer_norm) in entries {
                if *peer_norm == self_norm {
                    continue;
                }
                let dedup_key = (
                    (*tx_id).to_string(),
                    delta.file.clone(),
                    self_file.clone(),
                    sym_ref.symbol.clone(),
                    sym_ref.line,
                );
                if !seen.insert(dedup_key) {
                    continue;
                }
                let reason = match delta.change {
                    DeltaKind::Removed => match &delta.before {
                        Some(before) => format!("removed exported symbol `{before}`"),
                        None => "removed exported symbol".to_string(),
                    },
                    DeltaKind::SignatureChanged => match (&delta.before, &delta.after) {
                        (Some(before), Some(after)) => {
                            format!("signature changed from `{before}` to `{after}`")
                        }
                        (_, Some(after)) => format!("signature changed to `{after}`"),
                        _ => "signature changed".to_string(),
                    },
                    DeltaKind::Added => continue,
                };
                conflicts.push(SymbolConflict {
                    peer_tx_id: (*tx_id).to_string(),
                    peer_file: delta.file.clone(),
                    self_file: self_file.clone(),
                    symbol: sym_ref.symbol.clone(),
                    reason,
                    line: sym_ref.line,
                });
            }
        }
    }

    conflicts
}

/// Parse a compact delta string produced by [`PublicDelta::to_compact_string`] back into
/// `(DeltaKind, file, symbol_name)`.
pub fn parse_compact_delta_symbol(compact: &str) -> Option<(DeltaKind, String, String)> {
    let trimmed = compact.trim();
    let (kind, rest) = if let Some(r) = trimmed.strip_prefix("added:") {
        (DeltaKind::Added, r.trim())
    } else if let Some(r) = trimmed.strip_prefix("removed:") {
        (DeltaKind::Removed, r.trim())
    } else {
        let r = trimmed.strip_prefix("changed:")?;
        (DeltaKind::SignatureChanged, r.trim())
    };

    let (file, sig) = rest.split_once(" :: ")?;
    let file = file.trim();
    let sig = sig.trim();
    if file.is_empty() || sig.is_empty() {
        return None;
    }

    let symbol_name = extract_symbol_name_from_sig(sig)?;
    Some((kind, file.to_string(), symbol_name))
}

fn extract_symbol_name_from_sig(sig: &str) -> Option<String> {
    let mut rest = sig.trim();

    // Strip leading visibility / declaration modifiers.
    loop {
        let mut stripped = false;
        for kw in [
            "pub",
            "export",
            "default",
            "async",
            "unsafe",
            "extern",
            "abstract",
            "declare",
            "fn",
            "func",
            "def",
            "function",
            "class",
            "struct",
            "trait",
            "enum",
            "interface",
            "type",
            "const",
            "var",
            "let",
        ] {
            if let Some(after) = rest.strip_prefix(kw) {
                if after.is_empty() || after.starts_with(char::is_whitespace) || after.starts_with('(')
                {
                    // Skip `pub(...)` visibility qualifier.
                    if kw == "pub" && after.starts_with('(') {
                        if let Some(end) = after.find(')') {
                            rest = after[end + 1..].trim_start();
                            stripped = true;
                            break;
                        }
                    }
                    // Skip Go method receiver `func (r *Type) Name(...)`.
                    if kw == "func" {
                        let after_ws = after.trim_start();
                        if after_ws.starts_with('(') {
                            if let Some(end) = after_ws.find(')') {
                                rest = after_ws[end + 1..].trim_start();
                                stripped = true;
                                break;
                            }
                        }
                    }
                    rest = after.trim_start();
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            break;
        }
    }

    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '$')
        .unwrap_or(rest.len());
    let name = &rest[..end];
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}
