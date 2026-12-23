use crate::error::{Result, SpaceError};
use std::path::{Component, Path, PathBuf};

/// Validates an identifier used in ref names or filesystem paths (`tx_id`, `slot_id`, `agent_id`).
pub fn validate_id(label: &str, raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 96
        || trimmed.starts_with('-')
        || trimmed.contains("..")
        || trimmed.ends_with(".lock")
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(SpaceError::invalid(format!(
            "invalid {label}: '{trimmed}' (must be 1..96 ASCII [a-zA-Z0-9._-], no '..' or leading '-')"
        )));
    }
    Ok(trimmed.to_string())
}

/// Validates and normalizes a Git ref name (accepts `refs/...` or short branch names -> `refs/heads/<name>`).
pub fn normalize_target_ref(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 200
        || trimmed.starts_with('-')
        || trimmed.contains("..")
        || trimmed.contains("//")
        || trimmed.contains('\\')
        || trimmed.ends_with('/')
        || trimmed.ends_with(".lock")
        || trimmed.contains("@{")
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
    {
        return Err(SpaceError::invalid(format!(
            "unsafe or invalid git ref name: '{trimmed}'"
        )));
    }
    if trimmed.starts_with("refs/") {
        Ok(trimmed.to_string())
    } else {
        Ok(format!("refs/heads/{trimmed}"))
    }
}

/// Validates a relative path inside a workspace/slot (no absolute paths, no `..`, no `.git` metadata).
pub fn normalize_rel_path(raw: &str) -> Result<String> {
    let replaced = raw.trim().replace('\\', "/");
    if replaced.is_empty() || replaced.starts_with('/') || replaced.contains('\0') {
        return Err(SpaceError::path_rejected(format!(
            "path must be non-empty relative path: '{raw}'"
        )));
    }
    let path = Path::new(&replaced);
    let mut parts: Vec<String> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(os) => {
                let s = os.to_string_lossy();
                if s == ".git" {
                    return Err(SpaceError::path_rejected(
                        "access to .git metadata is forbidden",
                    ));
                }
                parts.push(s.into_owned());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(SpaceError::path_rejected(format!(
                    "path traversal or absolute prefix rejected: '{raw}'"
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(SpaceError::path_rejected(format!(
            "path resolved to empty relative path: '{raw}'"
        )));
    }
    Ok(parts.join("/"))
}

/// Resolves `rel_path` strictly inside `slot_root`, blocking symlink escapes outside `slot_root`.
pub fn resolve_confined_file(slot_root: &Path, rel_path: &str) -> Result<(String, PathBuf)> {
    let normalized = normalize_rel_path(rel_path)?;
    let canonical_root = std::fs::canonicalize(slot_root).map_err(|e| {
        SpaceError::not_found(format!(
            "workspace slot unavailable at {}: {e}",
            slot_root.display()
        ))
    })?;
    let candidate = canonical_root.join(&normalized);
    if !candidate.exists() {
        return Err(SpaceError::not_found(format!(
            "file not found in peer workspace: '{normalized}'"
        )));
    }
    let canonical_file = std::fs::canonicalize(&candidate).map_err(|e| {
        SpaceError::path_rejected(format!("failed to resolve peer file '{normalized}': {e}"))
    })?;
    if !canonical_file.starts_with(&canonical_root) {
        return Err(SpaceError::path_rejected(format!(
            "symlink escape outside workspace slot rejected: '{normalized}'"
        )));
    }
    if !canonical_file.is_file() {
        return Err(SpaceError::path_rejected(format!(
            "target is not a regular file: '{normalized}'"
        )));
    }
    Ok((normalized, canonical_file))
}

/// Validates a `--scope` directory path for `git sparse-checkout set --cone`.
pub fn normalize_scope_dir(raw: &str) -> Result<String> {
    normalize_rel_path(raw)
}

/// Simple deterministic glob matcher supporting `*`, `**`, and `?` over `/` normalized paths.
pub fn glob_matches(pattern: &str, path: &str) -> bool {
    let pat = pattern.trim().replace('\\', "/");
    let target = path.trim().replace('\\', "/");
    if pat == target {
        return true;
    }
    if let Some(prefix) = pat.strip_suffix("/**") {
        return target == prefix || target.starts_with(&format!("{prefix}/"));
    }
    wildcard_match(pat.as_bytes(), target.as_bytes())
}

fn wildcard_match(pat: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while t < text.len() {
        if p < pat.len() && (pat[p] == b'?' || pat[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == b'*' {
            star_p = Some(p);
            star_t = t;
            p += 1;
        } else if let Some(sp) = star_p {
            p = sp + 1;
            star_t += 1;
            t = star_t;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == b'*' {
        p += 1;
    }
    p == pat.len()
}
