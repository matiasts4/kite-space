use crate::exec::{normalize_native_path, program_exists, resolve_git_version};
use crate::types::{ProbeInfo, Strategy};
use std::path::{Path, PathBuf};

/// Detects the hosting volume filesystem name (e.g., "ReFS", "NTFS", "APFS", "btrfs", "xfs", "ext4").
pub fn detect_filesystem(path: &Path) -> String {
    #[cfg(windows)]
    {
        detect_windows_fs(path).unwrap_or_else(|| "unknown".to_string())
    }
    #[cfg(target_os = "macos")]
    {
        detect_macos_fs(path).unwrap_or_else(|| "apfs".to_string())
    }
    #[cfg(target_os = "linux")]
    {
        detect_linux_fs(path).unwrap_or_else(|| "ext4".to_string())
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = path;
        "unknown".to_string()
    }
}

#[cfg(windows)]
fn detect_windows_fs(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};

    let norm = normalize_native_path(path);
    let wide_path: Vec<u16> = norm
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut vol_path = vec![0u16; 260];
    let ok = unsafe {
        GetVolumePathNameW(
            wide_path.as_ptr(),
            vol_path.as_mut_ptr(),
            vol_path.len() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    let mut fs_name = vec![0u16; 64];
    let ok2 = unsafe {
        GetVolumeInformationW(
            vol_path.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    };
    if ok2 == 0 {
        return None;
    }
    let len = fs_name.iter().position(|&c| c == 0).unwrap_or(fs_name.len());
    Some(String::from_utf16_lossy(&fs_name[..len]))
}

#[cfg(target_os = "macos")]
fn detect_macos_fs(path: &Path) -> Option<String> {
    let out = crate::exec::hidden_command("stat")
        .args(["-f", "%T"])
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if raw.is_empty() {
        None
    } else {
        Some(raw)
    }
}

#[cfg(target_os = "linux")]
fn detect_linux_fs(path: &Path) -> Option<String> {
    let out = crate::exec::hidden_command("stat")
        .args(["-f", "-c", "%T"])
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if raw.is_empty() {
        None
    } else {
        Some(raw)
    }
}

pub fn supports_cow_reflink(fs_name: &str) -> bool {
    let lower = fs_name.trim().to_ascii_lowercase();
    matches!(lower.as_str(), "refs" | "apfs" | "btrfs" | "xfs")
}

pub fn supports_overlayfs() -> bool {
    #[cfg(target_os = "linux")]
    {
        if program_exists("fuse-overlayfs") {
            return true;
        }
        std::fs::read_to_string("/proc/filesystems")
            .map(|s| s.lines().any(|l| l.trim().ends_with("overlay")))
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

pub fn compute_strategies(fs_name: &str) -> (Strategy, Vec<Strategy>) {
    let mut available = Vec::new();
    if supports_cow_reflink(fs_name) {
        available.push(Strategy::CowReflink);
    }
    if supports_overlayfs() {
        available.push(Strategy::Overlayfs);
    }
    available.push(Strategy::WarmPool);
    available.push(Strategy::PlainWorktree);
    let recommended = available[0];
    (recommended, available)
}

pub fn detect_package_managers(repo_root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    if repo_root.join("pnpm-lock.yaml").is_file()
        || (repo_root.join("package.json").is_file() && program_exists("pnpm"))
    {
        found.push("pnpm".to_string());
    }
    if repo_root.join("bun.lock").is_file() || repo_root.join("bun.lockb").is_file() {
        found.push("bun".to_string());
    }
    if repo_root.join("package-lock.json").is_file() || repo_root.join("package.json").is_file() {
        found.push("npm".to_string());
    }
    if repo_root.join("uv.lock").is_file() || repo_root.join("pyproject.toml").is_file() {
        if program_exists("uv") || repo_root.join("uv.lock").is_file() {
            found.push("uv".to_string());
        }
    }
    if repo_root.join("Cargo.toml").is_file()
        || repo_root.join("src-tauri").join("Cargo.toml").is_file()
    {
        found.push("cargo".to_string());
    }
    found
}

/// Resolves the normalized shared Cargo target directory for the repository, if any.
pub fn resolve_shared_cargo_target_dir(repo_root: &Path) -> Option<PathBuf> {
    let norm = normalize_native_path(repo_root);
    if norm.join("src-tauri").join("Cargo.toml").is_file() {
        Some(norm.join("src-tauri").join("target"))
    } else if norm.join("Cargo.toml").is_file() {
        Some(norm.join("target"))
    } else {
        None
    }
}

/// Computes a deterministic SHA-256 fingerprint across dependency lockfiles in `repo_root`.
pub fn compute_dep_fingerprint(repo_root: &Path) -> String {
    use sha2::{Digest, Sha256};
    const LOCKFILES: [&str; 6] = [
        "pnpm-lock.yaml",
        "package-lock.json",
        "bun.lock",
        "bun.lockb",
        "uv.lock",
        "Cargo.lock",
    ];
    let mut hasher = Sha256::new();
    for name in LOCKFILES {
        let p = repo_root.join(name);
        if let Ok(bytes) = std::fs::read(&p) {
            hasher.update(name.as_bytes());
            hasher.update(b":");
            hasher.update(&bytes);
            hasher.update(b"\n");
        }
    }
    hex::encode(hasher.finalize())
}

pub fn build_probe_info(
    repo_root: &Path,
    git_common_dir: &Path,
    state_dir: &Path,
    warm_slots: usize,
    active_transactions: usize,
) -> ProbeInfo {
    let filesystem = detect_filesystem(state_dir);
    let (recommended_strategy, available_strategies) = compute_strategies(&filesystem);
    let package_managers = detect_package_managers(repo_root);
    let shared_cargo_target_dir =
        resolve_shared_cargo_target_dir(repo_root).map(|p| p.to_string_lossy().to_string());
    let git_version = resolve_git_version(repo_root);

    ProbeInfo {
        repo_root: repo_root.to_string_lossy().to_string(),
        git_common_dir: git_common_dir.to_string_lossy().to_string(),
        state_dir: state_dir.to_string_lossy().to_string(),
        os: std::env::consts::OS.to_string(),
        filesystem,
        git_version,
        recommended_strategy,
        available_strategies,
        package_managers,
        shared_cargo_target_dir,
        warm_slots,
        active_transactions,
    }
}
