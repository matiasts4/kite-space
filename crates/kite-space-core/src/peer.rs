use crate::error::{Result, SpaceError};
use crate::exec::{git_trimmed, run_git};
use crate::store::{now_unix_secs, SpaceStore};
use crate::transaction::collect_slot_touched_files;
use crate::types::{
    ClaimKind, ClaimMode, ClaimRecord, ContractOverlap, InspectMode, InspectResult, OverlapReport,
    OverlapSeverity, PathOverlap, RadarPeer, RadarSnapshot, DEFAULT_INSPECT_MAX_BYTES,
    DEFAULT_RADAR_MAX_TOKENS,
};
use crate::validate::{glob_matches, normalize_rel_path, resolve_confined_file, validate_id};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use uuid::Uuid;

pub fn add_claim(
    store: &SpaceStore,
    tx_id: &str,
    kind: ClaimKind,
    target: &str,
    mode: ClaimMode,
    note: Option<String>,
    ttl_secs: Option<i64>,
) -> Result<ClaimRecord> {
    let tx_id = validate_id("tx_id", tx_id)?;
    let tx = store.get_transaction(&tx_id)?;
    if !tx.state.is_live() {
        return Err(SpaceError::invalid(format!(
            "cannot add claim to non-live transaction '{tx_id}'"
        )));
    }
    let clean_target = match kind {
        ClaimKind::Path => normalize_rel_path(target)?,
        ClaimKind::Glob => {
            let trimmed = target.trim().replace('\\', "/");
            if trimmed.is_empty() || trimmed.contains("..") || trimmed.starts_with('/') {
                return Err(SpaceError::path_rejected(format!(
                    "invalid glob claim target: '{target}'"
                )));
            }
            trimmed
        }
        ClaimKind::Symbol => {
            let trimmed = target.trim();
            if trimmed.is_empty() || trimmed.len() > 200 {
                return Err(SpaceError::invalid("symbol claim target must be 1..200 chars"));
            }
            trimmed.to_string()
        }
    };
    let now = now_unix_secs();
    let claim = ClaimRecord {
        claim_id: format!("clm-{}", &Uuid::new_v4().simple().to_string()[..10]),
        tx_id,
        kind,
        target: clean_target,
        mode,
        note: note.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()),
        created_at: now,
        expires_at: ttl_secs.map(|s| now.saturating_add(s.max(1))),
    };
    store.add_claim(&claim)?;
    Ok(claim)
}

pub fn remove_claim(store: &SpaceStore, tx_id: &str, claim_id: &str) -> Result<bool> {
    let tx_id = validate_id("tx_id", tx_id)?;
    let claim_id = validate_id("claim_id", claim_id)?;
    store.remove_claim(&tx_id, &claim_id)
}

/// Level 0 — Ambient Radar (~150-300 tokens, deterministic, KV-cache friendly).
pub fn build_radar(
    store: &SpaceStore,
    exclude_tx: Option<&str>,
    since_seq: Option<i64>,
    max_tokens: Option<usize>,
) -> Result<RadarSnapshot> {
    let budget_tokens = max_tokens.unwrap_or(DEFAULT_RADAR_MAX_TOKENS).max(40);
    let latest_seq = store.latest_event_seq()?;
    let live_txs = store.list_live_transactions()?;
    let live_claims = store.list_live_claims()?;

    let changed_set: Option<BTreeSet<String>> = match since_seq {
        Some(seq) => Some(store.tx_ids_changed_since(seq)?.into_iter().collect()),
        None => None,
    };

    let mut claims_by_tx: BTreeMap<String, Vec<&ClaimRecord>> = BTreeMap::new();
    for c in &live_claims {
        claims_by_tx.entry(c.tx_id.clone()).or_default().push(c);
    }

    // Collect self paths/claims when exclude_tx is provided so overlap_warning flags direct peer collisions.
    let mut self_paths: BTreeSet<String> = BTreeSet::new();
    let mut self_claims: Vec<&ClaimRecord> = Vec::new();
    if let Some(ex) = exclude_tx {
        if let Some(self_tx) = live_txs.iter().find(|t| t.tx_id == ex) {
            for p in &self_tx.touched_files {
                self_paths.insert(p.clone());
            }
        }
        if let Some(list) = claims_by_tx.get(ex) {
            self_claims = list.clone();
            for c in list {
                if c.kind == ClaimKind::Path {
                    self_paths.insert(c.target.clone());
                }
            }
        }
    }

    let mut peers = Vec::new();
    let header = format!("[kite-space radar seq={latest_seq}]");
    let mut lines = vec![header];
    let mut used_tokens = estimate_tokens(&lines[0]);
    let mut truncated = false;

    for tx in &live_txs {
        if exclude_tx == Some(tx.tx_id.as_str()) {
            continue;
        }
        if let Some(ref changed) = changed_set {
            if !changed.contains(&tx.tx_id) {
                continue;
            }
        }
        let tx_claims = claims_by_tx.get(&tx.tx_id).cloned().unwrap_or_default();
        let claim_labels: Vec<String> = tx_claims
            .iter()
            .take(4)
            .map(|c| format!("{}:{}", c.mode.as_str(), c.target))
            .collect();
        let top_paths: Vec<String> = tx.touched_files.iter().take(4).cloned().collect();
        let short_intent = truncate_chars(&tx.intent, 72);

        let overlap_warning = has_peer_overlap(&self_paths, &self_claims, &tx.touched_files, &tx_claims);

        let role_tag = tx
            .role
            .as_deref()
            .map(|r| format!("/{r}"))
            .unwrap_or_default();
        let mut line = format!(
            "- {} ({}{}) \"{}\"",
            tx.tx_id, tx.agent_id, role_tag, short_intent
        );
        if !claim_labels.is_empty() {
            line.push_str(&format!(" claims=[{}]", claim_labels.join(",")));
        }
        if !tx.touched_files.is_empty() {
            line.push_str(&format!(
                " touched={}({})",
                tx.touched_files.len(),
                top_paths.join(",")
            ));
        }
        if !tx.public_deltas.is_empty() {
            let preview: Vec<&str> = tx.public_deltas.iter().take(2).map(String::as_str).collect();
            line.push_str(&format!(" deltas=[{}]", preview.join(";")));
        }
        if overlap_warning {
            line.push_str(" [OVERLAP]");
        }

        let line_tokens = estimate_tokens(&line);
        if used_tokens + line_tokens + 6 > budget_tokens {
            truncated = true;
            break;
        }
        used_tokens += line_tokens;
        lines.push(line);

        peers.push(RadarPeer {
            tx_id: tx.tx_id.clone(),
            agent_id: tx.agent_id.clone(),
            role: tx.role.clone(),
            intent: short_intent,
            state: tx.state,
            claims: claim_labels,
            touched_count: tx.touched_files.len(),
            top_paths,
            public_deltas: tx.public_deltas.iter().take(4).cloned().collect(),
            overlap_warning,
        });
    }

    if peers.is_empty() && !truncated {
        let empty = "(no active sibling transactions)";
        used_tokens += estimate_tokens(empty);
        lines.push(empty.to_string());
    } else if truncated {
        let note = "... (truncated to token budget; use `inspect <tx-id>`)";
        used_tokens += estimate_tokens(note);
        lines.push(note.to_string());
    }

    Ok(RadarSnapshot {
        latest_seq,
        estimated_tokens: used_tokens,
        truncated,
        compact_text: lines.join("\n"),
        peers,
    })
}

/// Level 1 — Read-only bounded Peer Inspection (`summary` | `diff` | `file`).
pub fn inspect_peer(
    store: &SpaceStore,
    tx_id: &str,
    mode: InspectMode,
    max_bytes: Option<usize>,
) -> Result<InspectResult> {
    let tx_id = validate_id("tx_id", tx_id)?;
    let tx = store.get_transaction(&tx_id)?;
    let slot_path = tx
        .workspace_path
        .as_deref()
        .map(Path::new)
        .ok_or_else(|| {
            SpaceError::not_found(format!("peer transaction '{tx_id}' has no active workspace"))
        })?;
    let cap = max_bytes.unwrap_or(DEFAULT_INSPECT_MAX_BYTES).clamp(256, 256 * 1024);

    match mode {
        InspectMode::Summary => {
            let touched = collect_slot_touched_files(slot_path, &tx.base_sha)?;
            let stat = run_git(
                slot_path,
                &["--no-optional-locks", "diff", "--stat", &tx.base_sha],
            )
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
            let mut body = format!(
                "tx={} agent={} state={}\nintent={}\ntouched ({}): {}\n",
                tx.tx_id,
                tx.agent_id,
                tx.state.as_str(),
                tx.intent,
                touched.len(),
                touched.join(", ")
            );
            if !tx.public_deltas.is_empty() {
                body.push_str(&format!("public_deltas: {}\n", tx.public_deltas.join(" | ")));
            }
            if !stat.trim().is_empty() {
                body.push_str("\n--- diffstat ---\n");
                body.push_str(stat.trim());
                body.push('\n');
            }
            let (content, truncated) = truncate_utf8_bytes(&body, cap);
            Ok(InspectResult {
                tx_id,
                agent_id: tx.agent_id,
                kind: "summary".to_string(),
                path: None,
                total_lines: None,
                truncated,
                content,
            })
        }
        InspectMode::Diff => {
            let out = run_git(
                slot_path,
                &["--no-optional-locks", "diff", &tx.base_sha],
            )?;
            let mut raw = String::from_utf8_lossy(&out.stdout).to_string();
            // Include newly created untracked files so Diff view covers new files, not only tracked edits.
            if raw.len() < cap {
                if let Ok(st) = run_git(
                    slot_path,
                    &[
                        "--no-optional-locks",
                        "status",
                        "--porcelain",
                        "--untracked-files=all",
                    ],
                ) {
                    if st.status.success() {
                        for line in String::from_utf8_lossy(&st.stdout).lines() {
                            if raw.len() >= cap {
                                break;
                            }
                            let Some(rest) = line.strip_prefix("?? ") else {
                                continue;
                            };
                            let rel = rest.trim().trim_matches('"').replace('\\', "/");
                            if rel.is_empty()
                                || rel == ".kite-space-ro-deps"
                                || rel == "node_modules"
                                || rel.starts_with("node_modules/")
                                || rel == ".venv"
                                || rel.starts_with(".venv/")
                            {
                                continue;
                            }
                            let Ok((_norm, abs)) = resolve_confined_file(slot_path, &rel) else {
                                continue;
                            };
                            if !abs.is_file() {
                                continue;
                            }
                            if !raw.is_empty() && !raw.ends_with('\n') {
                                raw.push('\n');
                            }
                            raw.push_str(&format!(
                                "diff --git a/{rel} b/{rel}\nnew file mode 100644\n--- /dev/null\n+++ b/{rel}\n"
                            ));
                            match std::fs::read(&abs) {
                                Ok(bytes) if bytes.len() <= 64 * 1024 => {
                                    if let Ok(text) = std::str::from_utf8(&bytes) {
                                        let lines: Vec<&str> = text.lines().collect();
                                        raw.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
                                        for l in lines {
                                            raw.push('+');
                                            raw.push_str(l);
                                            raw.push('\n');
                                            if raw.len() >= cap {
                                                break;
                                            }
                                        }
                                    } else {
                                        raw.push_str("Binary files /dev/null and b/");
                                        raw.push_str(&rel);
                                        raw.push_str(" differ\n");
                                    }
                                }
                                Ok(_) => {
                                    raw.push_str("@@ -0,0 +1 @@\n+(file exceeds inline diff preview cap)\n");
                                }
                                Err(_) => {}
                            }
                        }
                    }
                }
            }
            let (content, truncated) = truncate_utf8_bytes(&raw, cap);
            Ok(InspectResult {
                tx_id,
                agent_id: tx.agent_id,
                kind: "diff".to_string(),
                path: None,
                total_lines: None,
                truncated,
                content,
            })
        }
        InspectMode::File {
            path,
            start_line,
            end_line,
        } => {
            let (norm_rel, canonical) = resolve_confined_file(slot_path, &path)?;
            let raw = std::fs::read_to_string(&canonical).map_err(|e| {
                SpaceError::invalid(format!("unable to read UTF-8 file '{norm_rel}': {e}"))
            })?;
            let all_lines: Vec<&str> = raw.lines().collect();
            let total_lines = all_lines.len();
            let start = start_line.unwrap_or(1).max(1);
            let end = end_line.unwrap_or(total_lines.max(1)).min(total_lines);
            let slice = if start <= end && start <= total_lines {
                all_lines[(start - 1)..end]
                    .iter()
                    .enumerate()
                    .map(|(idx, line)| format!("{}: {line}", start + idx))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                String::new()
            };
            let (content, truncated) = truncate_utf8_bytes(&slice, cap);
            Ok(InspectResult {
                tx_id,
                agent_id: tx.agent_id,
                kind: "file".to_string(),
                path: Some(norm_rel),
                total_lines: Some(total_lines),
                truncated,
                content,
            })
        }
    }
}

/// Level 2 — Pre-Write / Pre-Land Overlap Guard.
pub fn check_overlap(
    repo_root: &Path,
    store: &SpaceStore,
    tx_id: &str,
    candidate_paths: &[String],
    pre_land: bool,
) -> Result<OverlapReport> {
    let tx_id = validate_id("tx_id", tx_id)?;
    let tx = store.get_transaction(&tx_id)?;
    let my_claims = store.list_claims_for_tx(&tx_id)?;
    let all_live_txs = store.list_live_transactions()?;
    let all_live_claims = store.list_live_claims()?;

    let mut my_paths: BTreeSet<String> = BTreeSet::new();
    for raw in candidate_paths {
        my_paths.insert(normalize_rel_path(raw)?);
    }
    for p in &tx.touched_files {
        my_paths.insert(p.clone());
    }
    if let Some(ref wt) = tx.workspace_path {
        if let Ok(live_touched) = collect_slot_touched_files(Path::new(wt), &tx.base_sha) {
            for p in live_touched {
                my_paths.insert(p);
            }
        }
    }
    for c in &my_claims {
        if c.kind == ClaimKind::Path && c.mode == ClaimMode::Write {
            my_paths.insert(c.target.clone());
        }
    }

    let mut path_overlaps = Vec::new();
    let mut contract_overlaps = Vec::new();
    let mut has_strong_path_conflict = false;

    for peer in &all_live_txs {
        if peer.tx_id == tx_id {
            continue;
        }
        let peer_claims: Vec<&ClaimRecord> = all_live_claims
            .iter()
            .filter(|c| c.tx_id == peer.tx_id)
            .collect();

        // 1. Touched-file overlap against peer touched files.
        for p in &my_paths {
            if peer.touched_files.iter().any(|tp| tp == p) {
                has_strong_path_conflict = true;
                path_overlaps.push(PathOverlap {
                    path: p.clone(),
                    peer_tx_id: peer.tx_id.clone(),
                    peer_agent_id: peer.agent_id.clone(),
                    source: "touched".to_string(),
                });
            }
            // 2. Overlap against peer claims (path/glob).
            for pc in &peer_claims {
                let matched = match pc.kind {
                    ClaimKind::Path => pc.target == *p,
                    ClaimKind::Glob => glob_matches(&pc.target, p),
                    ClaimKind::Symbol => false,
                };
                if matched {
                    if pc.mode == ClaimMode::Write {
                        has_strong_path_conflict = true;
                    }
                    path_overlaps.push(PathOverlap {
                        path: p.clone(),
                        peer_tx_id: peer.tx_id.clone(),
                        peer_agent_id: peer.agent_id.clone(),
                        source: "claim".to_string(),
                    });
                }
            }
        }

        // 3. Contract overlap: my read_dep vs peer contract claim or public_deltas (and vice versa).
        for mc in &my_claims {
            if mc.mode == ClaimMode::ReadDep {
                for pc in &peer_claims {
                    if pc.mode == ClaimMode::Contract && claim_targets_overlap(&mc.target, &pc.target)
                    {
                        contract_overlaps.push(ContractOverlap {
                            target: mc.target.clone(),
                            peer_tx_id: peer.tx_id.clone(),
                            peer_agent_id: peer.agent_id.clone(),
                            reason: format!("peer holds contract claim on '{}'", pc.target),
                        });
                    }
                }
                for delta in &peer.public_deltas {
                    if delta.contains(&mc.target) {
                        contract_overlaps.push(ContractOverlap {
                            target: mc.target.clone(),
                            peer_tx_id: peer.tx_id.clone(),
                            peer_agent_id: peer.agent_id.clone(),
                            reason: format!("peer emitted public delta '{delta}'"),
                        });
                    }
                }
            } else if mc.mode == ClaimMode::Contract {
                for pc in &peer_claims {
                    if pc.mode == ClaimMode::ReadDep && claim_targets_overlap(&mc.target, &pc.target)
                    {
                        contract_overlaps.push(ContractOverlap {
                            target: mc.target.clone(),
                            peer_tx_id: peer.tx_id.clone(),
                            peer_agent_id: peer.agent_id.clone(),
                            reason: format!("peer declares read_dep on '{}'", pc.target),
                        });
                    }
                }
            }
        }
    }

    // 4. Base drift on target_ref since base_sha.
    let mut base_drift = Vec::new();
    if let Some(target_sha) = git_trimmed(repo_root, &["rev-parse", "--verify", &tx.target_ref]) {
        if target_sha != tx.base_sha {
            let range = format!("{}..{}", tx.base_sha, target_sha);
            if let Ok(out) = run_git(repo_root, &["diff", "--name-only", &range]) {
                if out.status.success() {
                    let drifted: BTreeSet<String> = String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .map(|l| l.trim().replace('\\', "/"))
                        .filter(|l| !l.is_empty())
                        .collect();
                    for p in &my_paths {
                        if drifted.contains(p) {
                            base_drift.push(p.clone());
                        }
                    }
                }
            }
        }
    }

    let severity = if !base_drift.is_empty()
        || !contract_overlaps.is_empty()
        || (has_strong_path_conflict && (pre_land || !candidate_paths.is_empty() || !tx.touched_files.is_empty()))
    {
        OverlapSeverity::ConflictLikely
    } else if !path_overlaps.is_empty() {
        OverlapSeverity::Advisory
    } else {
        OverlapSeverity::None
    };

    Ok(OverlapReport {
        tx_id,
        severity,
        path_overlaps,
        contract_overlaps,
        base_drift,
        symbol_conflicts: Vec::new(),
    })
}

fn has_peer_overlap(
    self_paths: &BTreeSet<String>,
    self_claims: &[&ClaimRecord],
    peer_touched: &[String],
    peer_claims: &[&ClaimRecord],
) -> bool {
    for p in self_paths {
        if peer_touched.iter().any(|pt| pt == p) {
            return true;
        }
        for pc in peer_claims {
            let hit = match pc.kind {
                ClaimKind::Path => pc.target == *p,
                ClaimKind::Glob => glob_matches(&pc.target, p),
                ClaimKind::Symbol => false,
            };
            if hit {
                return true;
            }
        }
    }
    for mc in self_claims {
        for pc in peer_claims {
            if claim_targets_overlap(&mc.target, &pc.target) {
                return true;
            }
        }
    }
    false
}

fn claim_targets_overlap(a: &str, b: &str) -> bool {
    a == b || glob_matches(a, b) || glob_matches(b, a)
}

pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}...")
    } else {
        taken
    }
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}
