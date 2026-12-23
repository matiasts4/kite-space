use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_kite-space")
}

fn run_git(dir: &Path, args: &[&str]) {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().expect("git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn run_cli(repo: &Path, args: &[&str]) -> (i32, Value) {
    let mut cmd = Command::new(bin_path());
    cmd.arg("--repo").arg(repo).arg("--json").args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().expect("kite-space cli");
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let parsed: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!(
            "CLI did not emit valid JSON for args {:?} (exit={code}): {e}\nstdout={stdout}\nstderr={}",
            args,
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (code, parsed)
}

fn init_repo() -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_path_buf();
    run_git(&root, &["init", "-b", "main"]);
    run_git(&root, &["config", "user.email", "cli@kitespace.dev"]);
    run_git(&root, &["config", "user.name", "CLI Test"]);
    fs::write(root.join("file.txt"), "v1\n").unwrap();
    run_git(&root, &["add", "."]);
    run_git(&root, &["commit", "-m", "chore: init"]);
    (dir, root)
}

#[test]
fn cli_full_json_lifecycle_and_exit_codes() {
    // 1. Exit code 4 outside Git repo.
    let non_git = TempDir::new().unwrap();
    let (code, env) = run_cli(non_git.path(), &["probe"]);
    assert_eq!(code, 4);
    assert_eq!(env["ok"], false);
    assert_eq!(env["error"]["code"], "not_a_git_repo");

    // 2. Full lifecycle in a Git repo.
    let (_tmp, root) = init_repo();
    let (code, probe) = run_cli(&root, &["probe"]);
    assert_eq!(code, 0);
    assert_eq!(probe["schemaVersion"], "1.0");
    assert_eq!(probe["ok"], true);
    assert_eq!(probe["command"], "probe");

    let (code, begin) = run_cli(
        &root,
        &[
            "begin",
            "--agent",
            "cli-agent",
            "--intent",
            "Update file via CLI",
            "--strategy",
            "warm-pool",
        ],
    );
    assert_eq!(code, 0);
    let tx_id = begin["data"]["tx"]["txId"].as_str().unwrap().to_string();
    let wt = PathBuf::from(begin["data"]["workspacePath"].as_str().unwrap());

    let (code, clm) = run_cli(
        &root,
        &["claim", &tx_id, "--path", "file.txt", "--mode", "write"],
    );
    assert_eq!(code, 0);
    assert_eq!(clm["data"]["target"], "file.txt");

    fs::write(wt.join("file.txt"), "v2 from cli\n").unwrap();

    let (code, sync) = run_cli(&root, &["sync", &tx_id, "--delta", "file.txt:v2"]);
    assert_eq!(code, 0);
    assert_eq!(sync["data"]["touchedFiles"][0], "file.txt");

    let (code, radar) = run_cli(&root, &["radar"]);
    assert_eq!(code, 0);
    assert_eq!(radar["data"]["peers"][0]["txId"], tx_id);

    let (code, inspect) = run_cli(&root, &["inspect", &tx_id, "--file", "file.txt", "--lines", "1-1"]);
    assert_eq!(code, 0);
    assert!(inspect["data"]["content"]
        .as_str()
        .unwrap()
        .contains("1: v2 from cli"));

    let (code, overlap) = run_cli(&root, &["check-overlap", &tx_id, "--pre-land"]);
    assert_eq!(code, 0);
    assert_eq!(overlap["data"]["severity"], "none");

    let (code, _verify) = run_cli(
        &root,
        &["verify", &tx_id, "--check", "smoke", "--exit-code", "0"],
    );
    assert_eq!(code, 0);

    let (code, landed) = run_cli(
        &root,
        &[
            "land",
            &tx_id,
            "--require-evidence",
            "--message",
            "feat: cli update",
        ],
    );
    assert_eq!(code, 0);
    assert_eq!(landed["data"]["landed"], true);
    assert_eq!(landed["data"]["slotRecycled"], true);

    let (code, pool) = run_cli(&root, &["pool", "status"]);
    assert_eq!(code, 0);
    assert_eq!(pool["data"]["warm"], 1);
}

#[test]
fn cli_conflict_returns_exit_3_and_traversal_returns_exit_2() {
    let (_tmp, root) = init_repo();

    let (c1, b1) = run_cli(
        &root,
        &[
            "begin",
            "--agent",
            "peer-1",
            "--intent",
            "Edit file as peer 1",
            "--strategy",
            "plain",
        ],
    );
    assert_eq!(c1, 0);
    let tx1 = b1["data"]["tx"]["txId"].as_str().unwrap().to_string();
    let wt1 = PathBuf::from(b1["data"]["workspacePath"].as_str().unwrap());

    let (c2, b2) = run_cli(
        &root,
        &[
            "begin",
            "--agent",
            "peer-2",
            "--intent",
            "Edit file as peer 2",
            "--strategy",
            "plain",
        ],
    );
    assert_eq!(c2, 0);
    let tx2 = b2["data"]["tx"]["txId"].as_str().unwrap().to_string();
    let wt2 = PathBuf::from(b2["data"]["workspacePath"].as_str().unwrap());

    // Path traversal in inspect must exit 2 with path_rejected.
    let (code_trav, trav_env) = run_cli(&root, &["inspect", &tx1, "--file", "../outside.txt"]);
    assert_eq!(code_trav, 2);
    assert_eq!(trav_env["ok"], false);
    assert_eq!(trav_env["error"]["code"], "path_rejected");

    fs::write(wt1.join("file.txt"), "peer 1 line\n").unwrap();
    fs::write(wt2.join("file.txt"), "peer 2 line\n").unwrap();

    let (c_land1, _) = run_cli(&root, &["land", &tx1, "--message", "feat: peer 1"]);
    assert_eq!(c_land1, 0);

    // Conflicting second land must exit 3 with conflict code and preserve slot 2.
    let (c_land2, env2) = run_cli(&root, &["land", &tx2, "--message", "feat: peer 2"]);
    assert_eq!(c_land2, 3);
    assert_eq!(env2["ok"], false);
    assert_eq!(env2["error"]["code"], "conflict");
    assert!(wt2.join("file.txt").is_file());
}
