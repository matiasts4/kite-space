use crate::error::{ErrorCode, Result, SpaceError};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// Constructs a `Command` that never allocates a visible Windows console window.
pub fn hidden_command<S: AsRef<OsStr>>(program: S) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(windows)]
pub fn normalize_native_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    PathBuf::from(stripped.replace('/', "\\"))
}

#[cfg(not(windows))]
pub fn normalize_native_path(path: &Path) -> PathBuf {
    path.to_path_buf()
}

pub fn run_git(dir: &Path, args: &[&str]) -> Result<Output> {
    run_git_with_env(dir, args, &[])
}

pub fn run_git_with_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<Output> {
    let mut cmd = hidden_command("git");
    cmd.current_dir(dir);
    cmd.args(args);
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.output()
        .map_err(|e| SpaceError::git(format!("failed to execute git: {e}")))
}

pub fn run_git_checked(dir: &Path, args: &[&str]) -> Result<String> {
    run_git_checked_with_env(dir, args, &[])
}

pub fn run_git_checked_with_env(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<String> {
    let out = run_git_with_env(dir, args, env)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        if detail.to_ascii_lowercase().contains("not a git repository") {
            return Err(SpaceError::new(
                ErrorCode::NotAGitRepo,
                format!("path is not inside a git repository: {}", dir.display()),
            ));
        }
        return Err(SpaceError::git(format!(
            "git {} failed: {detail}",
            args.join(" ")
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

pub fn git_trimmed(dir: &Path, args: &[&str]) -> Option<String> {
    let out = run_git(dir, args).ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if val.is_empty() {
        None
    } else {
        Some(val)
    }
}

pub fn git_ref_exists(dir: &Path, full_ref: &str) -> bool {
    run_git(dir, &["show-ref", "--verify", "--quiet", full_ref])
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn git_has_author_identity(dir: &Path) -> bool {
    git_trimmed(dir, &["config", "user.name"]).is_some()
        && git_trimmed(dir, &["config", "user.email"]).is_some()
}

pub fn resolve_repo_paths(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let dot_git = dir.join(".git");
    if dot_git.is_dir() && dot_git.join("HEAD").is_file() {
        let root = normalize_native_path(&std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf()));
        let common = normalize_native_path(&root.join(".git"));
        return Ok((common, root));
    }
    let common = resolve_git_common_dir(dir)?;
    if common.file_name().and_then(|n| n.to_str()) == Some(".git") {
        if let Some(parent) = common.parent() {
            return Ok((common.clone(), normalize_native_path(parent)));
        }
    }
    let top = git_trimmed(dir, &["rev-parse", "--show-toplevel"]).ok_or_else(|| {
        SpaceError::new(
            ErrorCode::NotAGitRepo,
            format!("unable to resolve git toplevel for {}", dir.display()),
        )
    })?;
    Ok((common, normalize_native_path(Path::new(&top))))
}

/// Fast-path gitdir resolver for linked worktree slots reading `<slot>/.git` directly (0 git spawns).
pub fn resolve_slot_git_dir_fast(slot_path: &Path) -> Option<PathBuf> {
    let dot_git = slot_path.join(".git");
    if dot_git.is_dir() && dot_git.join("HEAD").is_file() {
        return Some(normalize_native_path(&dot_git));
    }
    let content = std::fs::read_to_string(&dot_git).ok()?;
    let first = content.lines().next()?.trim();
    let raw_dir = first.strip_prefix("gitdir:")?.trim();
    if raw_dir.is_empty() {
        return None;
    }
    let p = PathBuf::from(raw_dir);
    let resolved = if p.is_relative() {
        slot_path.join(p)
    } else {
        p
    };
    if resolved.is_dir() && resolved.join("HEAD").is_file() {
        Some(normalize_native_path(&resolved))
    } else {
        None
    }
}

fn is_hex_sha(s: &str) -> bool {
    let len = s.len();
    (len == 40 || len == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Fast-path SHA resolution from `.git/HEAD` or loose refs under `git_common_dir`
/// (falls back to `git rev-parse --verify`).
pub fn resolve_ref_sha_fast(repo_root: &Path, git_common_dir: &Path, git_ref: &str) -> Option<String> {
    if git_ref == "HEAD" {
        if let Some(git_dir) = resolve_slot_git_dir_fast(repo_root) {
            if let Ok(head_raw) = std::fs::read_to_string(git_dir.join("HEAD")) {
                let head = head_raw.trim();
                if is_hex_sha(head) {
                    return Some(head.to_string());
                }
                if let Some(sym) = head.strip_prefix("ref:") {
                    let sym_rel = sym.trim();
                    if !sym_rel.is_empty() && !sym_rel.contains("..") {
                        let ref_path = git_common_dir.join(sym_rel);
                        if let Ok(sha_raw) = std::fs::read_to_string(&ref_path) {
                            let sha = sha_raw.trim();
                            if is_hex_sha(sha) {
                                return Some(sha.to_string());
                            }
                        }
                    }
                }
            }
        }
    } else if git_ref.starts_with("refs/") && !git_ref.contains("..") {
        let ref_path = git_common_dir.join(git_ref);
        if let Ok(sha_raw) = std::fs::read_to_string(&ref_path) {
            let sha = sha_raw.trim();
            if is_hex_sha(sha) {
                return Some(sha.to_string());
            }
        }
    }
    git_trimmed(repo_root, &["rev-parse", "--verify", git_ref])
}

pub fn resolve_git_common_dir(dir: &Path) -> Result<PathBuf> {
    let raw = git_trimmed(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .or_else(|| git_trimmed(dir, &["rev-parse", "--git-common-dir"]))
    .ok_or_else(|| {
        SpaceError::new(
            ErrorCode::NotAGitRepo,
            format!("not a git repository: {}", dir.display()),
        )
    })?;
    let p = PathBuf::from(&raw);
    let abs = if p.is_relative() {
        let joined = dir.join(p);
        std::fs::canonicalize(&joined).unwrap_or(joined)
    } else {
        p
    };
    Ok(normalize_native_path(&abs))
}

pub fn resolve_canonical_repo_root(dir: &Path) -> Result<PathBuf> {
    let common = resolve_git_common_dir(dir)?;
    if common.file_name().and_then(|n| n.to_str()) == Some(".git") {
        if let Some(parent) = common.parent() {
            return Ok(normalize_native_path(parent));
        }
    }
    let top = git_trimmed(dir, &["rev-parse", "--show-toplevel"]).ok_or_else(|| {
        SpaceError::new(
            ErrorCode::NotAGitRepo,
            format!("unable to resolve git toplevel for {}", dir.display()),
        )
    })?;
    Ok(normalize_native_path(Path::new(&top)))
}

pub fn resolve_git_version(dir: &Path) -> String {
    git_trimmed(dir, &["--version"]).unwrap_or_else(|| "unknown".to_string())
}

pub fn run_git_hash_object_stdin(dir: &Path, data: &[u8]) -> Result<String> {
    let mut cmd = hidden_command("git");
    cmd.current_dir(dir);
    cmd.args(["hash-object", "-w", "--stdin"]);
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| SpaceError::git(format!("failed to spawn git hash-object: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        stdin.write_all(data)?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(SpaceError::git(format!("git hash-object failed: {stderr}")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn program_exists(name: &str) -> bool {
    #[cfg(windows)]
    let out = hidden_command("where").arg(name).output();
    #[cfg(not(windows))]
    let out = hidden_command("which").arg(name).output();
    out.map(|o| o.status.success()).unwrap_or(false)
}
