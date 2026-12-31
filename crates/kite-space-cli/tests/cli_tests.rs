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

fn run_cli_raw(repo: Option<&Path>, args: &[&str], stdin_data: Option<&str>) -> (i32, String, String) {
    use std::io::Write;
    use std::process::Stdio;
    let mut cmd = Command::new(bin_path());
    if let Some(r) = repo {
        cmd.arg("--repo").arg(r);
    }
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().expect("spawn kite-space");
    if let Some(data) = stdin_data {
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(data.as_bytes()).expect("write stdin");
        }
    } else {
        drop(child.stdin.take());
    }
    let out = child.wait_with_output().expect("wait kite-space");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn init_rust_repo() -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_path_buf();
    run_git(&root, &["init", "-b", "main"]);
    run_git(&root, &["config", "user.email", "cli@kitespace.dev"]);
    run_git(&root, &["config", "user.name", "CLI Test"]);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "pub fn greet(name: &str) -> String {\n    format!(\"hi {name}\")\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/caller.rs"),
        "use crate::greet;\npub fn run() -> String {\n    greet(\"world\")\n}\n",
    )
    .unwrap();
    run_git(&root, &["add", "."]);
    run_git(&root, &["commit", "-m", "chore: init rust repo"]);
    (dir, root)
}

#[test]
fn cli_porcelain_semantic_deltas_conflicts_park_resume_land() {
    let (_tmp, root) = init_rust_repo();

    // 1. Peer A creates space via `up` and changes `pub fn greet` signature.
    let (c, up_a) = run_cli(&root, &["up", "Change greet signature", "--slug", "sig-a"]);
    assert_eq!(c, 0);
    let wt_a = PathBuf::from(up_a["data"]["workspacePath"].as_str().unwrap());
    fs::write(
        wt_a.join("src/lib.rs"),
        "pub fn greet(name: &str, loud: bool) -> String {\n    if loud { name.to_uppercase() } else { format!(\"hi {name}\") }\n}\n",
    )
    .unwrap();

    let (c, sync_a) = run_cli(&root, &["sync", "sig-a"]);
    assert_eq!(c, 0);
    let deltas = sync_a["data"]["publicDeltas"].as_array().unwrap();
    assert!(
        deltas.iter().any(|d| d.as_str().unwrap_or("").contains("changed: src/lib.rs")),
        "expected auto-extracted signature change delta, got: {deltas:?}"
    );

    // 2. Sibling Peer B edits caller.rs which calls greet(...) -> check-overlap reports symbolConflicts.
    let (c, up_b) = run_cli(&root, &["up", "Update caller", "--slug", "caller-b"]);
    assert_eq!(c, 0);
    let wt_b = PathBuf::from(up_b["data"]["workspacePath"].as_str().unwrap());
    fs::write(
        wt_b.join("src/caller.rs"),
        "use crate::greet;\npub fn run() -> String {\n    greet(\"kite-space\")\n}\n",
    )
    .unwrap();
    let (c, _) = run_cli(&root, &["sync", "caller-b"]);
    assert_eq!(c, 0);

    let (c, overlap_b) = run_cli(&root, &["check-overlap", "caller-b"]);
    assert_eq!(c, 0);
    let sym_conflicts = overlap_b["data"]["symbolConflicts"].as_array().unwrap();
    assert!(
        !sym_conflicts.is_empty(),
        "expected cross-file symbolConflicts for `greet`, got: {overlap_b}"
    );

    // 3. Park, list, resume, and land sig-a.
    let (c, parked) = run_cli(&root, &["park", "sig-a"]);
    assert_eq!(c, 0, "park failed: {parked}");
    assert_eq!(parked["data"]["slotRecycled"], true);

    let (c, ls) = run_cli(&root, &["ls"]);
    assert_eq!(c, 0);
    assert!(ls["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["slug"] == "sig-a" && t["state"] == "parked"));

    let (c, resumed) = run_cli(&root, &["resume", "sig-a"]);
    assert_eq!(c, 0);
    assert!(PathBuf::from(resumed["data"]["workspacePath"].as_str().unwrap()).is_dir());

    let (c, landed) = run_cli(&root, &["land", "sig-a", "--message", "feat: loud greet"]);
    assert_eq!(c, 0);
    assert_eq!(landed["data"]["landed"], true);
}

#[test]
fn cli_claude_worktree_hooks_raw_path_contract() {
    let (_tmp, root) = init_repo();
    let payload = serde_json::json!({
        "session_id": "sess-123",
        "cwd": root.to_string_lossy(),
        "name": "hook-demo"
    })
    .to_string();

    let (code, stdout, stderr) = run_cli_raw(
        None,
        &["hook", "claude-worktree-create"],
        Some(&payload),
    );
    assert_eq!(code, 0, "stderr={stderr}");
    let trimmed = stdout.trim();
    assert!(!trimmed.is_empty(), "expected non-empty path");
    assert_eq!(trimmed.lines().count(), 1, "must be strictly 1 line, got: {stdout:?}");
    assert!(!trimmed.starts_with('{'), "must NOT be JSON: {trimmed}");
    assert!(!trimmed.contains('\x1b'), "must NOT contain ANSI: {trimmed}");
    assert!(Path::new(trimmed).is_dir(), "returned path must exist: {trimmed}");

    let rm_payload = serde_json::json!({
        "worktree_path": trimmed,
        "cwd": root.to_string_lossy()
    })
    .to_string();
    let (rm_code, rm_out, rm_err) = run_cli_raw(
        None,
        &["hook", "claude-worktree-remove"],
        Some(&rm_payload),
    );
    assert_eq!(rm_code, 0, "stdout={rm_out} stderr={rm_err}");
}

#[test]
fn cli_matrix_and_setup_dry_run_json() {
    let (_tmp, root) = init_repo();
    let (c, matrix) = run_cli(&root, &["matrix"]);
    assert_eq!(c, 0);
    assert_eq!(matrix["ok"], true);
    assert_eq!(matrix["data"]["entries"].as_array().unwrap().len(), 7);

    let (c, setup) = run_cli(
        &root,
        &["setup", "--host", "claude-code", "--mode", "optimal", "--dry-run"],
    );
    assert_eq!(c, 0);
    assert_eq!(setup["ok"], true);
    assert_eq!(setup["data"]["dryRun"], true);
}

#[test]
fn cli_mcp_stdio_roundtrip() {
    let (_tmp, root) = init_repo();
    let input = [
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        })
        .to_string(),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        })
        .to_string(),
    ]
    .join("\n")
        + "\n";

    let (code, stdout, stderr) = run_cli_raw(
        Some(&root),
        &["mcp", "--tools", "core"],
        Some(&input),
    );
    assert_eq!(code, 0, "stderr={stderr}");
    let lines: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 2, "expected 2 JSON-RPC responses, got: {stdout}");
    let init: Value = serde_json::from_str(lines[0]).unwrap();
    let tools: Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 6);
}

#[test]
fn cli_arena_compare_ui_doctor_and_stacked_land() {
    let (_tmp, root) = init_repo();

    let (c, doc) = run_cli(&root, &["doctor"]);
    assert_eq!(c, 0);
    assert_eq!(doc["data"]["journalMode"], "wal");

    let (cmd1, cmd2) = if cfg!(windows) {
        ("echo one> file.txt", "echo two> file.txt")
    } else {
        ("echo one > file.txt", "echo two > file.txt")
    };
    let (c, arena) = run_cli(
        &root,
        &["arena", "Try two variants", "--run", cmd1, "--run", cmd2],
    );
    assert_eq!(c, 0);
    let cands = arena["data"]["candidates"].as_array().unwrap();
    assert_eq!(cands.len(), 2);
    let tx1 = cands[0]["txId"].as_str().unwrap().to_string();
    let tx2 = cands[1]["txId"].as_str().unwrap().to_string();

    let (c, cmp) = run_cli(&root, &["compare", &tx1, &tx2]);
    assert_eq!(c, 0);
    assert_eq!(cmp["data"].as_array().unwrap().len(), 2);

    let (c, ui_json) = run_cli(&root, &["ui", "--once"]);
    assert_eq!(c, 0);
    assert!(ui_json["data"]["spaces"].as_array().unwrap().len() >= 2);

    // Stacked `up --from tx:<slug>` -> `land --stack`
    let (c, p1) = run_cli(&root, &["up", "Base layer", "--slug", "stack-1"]);
    assert_eq!(c, 0);
    let wt1 = PathBuf::from(p1["data"]["workspacePath"].as_str().unwrap());
    fs::write(wt1.join("a.txt"), "alpha\n").unwrap();
    let (c, _) = run_cli(&root, &["sync", "stack-1"]);
    assert_eq!(c, 0);

    let (c, p2) = run_cli(
        &root,
        &["up", "Top layer", "--slug", "stack-2", "--from", "tx:stack-1"],
    );
    assert_eq!(c, 0);
    assert_eq!(
        p2["data"]["tx"]["parentTxId"].as_str().unwrap(),
        p1["data"]["tx"]["txId"].as_str().unwrap()
    );
    let wt2 = PathBuf::from(p2["data"]["workspacePath"].as_str().unwrap());
    fs::write(wt2.join("b.txt"), "beta\n").unwrap();
    let (c, _) = run_cli(&root, &["sync", "stack-2"]);
    assert_eq!(c, 0);

    let (c, stacked) = run_cli(&root, &["land", "stack-2", "--stack"]);
    assert_eq!(c, 0, "land --stack failed: {stacked}");
    assert_eq!(stacked["command"], "land.stack");
    assert_eq!(stacked["data"].as_array().unwrap().len(), 2);
}
