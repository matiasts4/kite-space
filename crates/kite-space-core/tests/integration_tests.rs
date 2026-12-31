use kite_space_core::error::{ErrorCode, EXIT_CONFLICT, EXIT_UNSUPPORTED_ENV};
use kite_space_core::exec::run_git;
use kite_space_core::types::{
    BeginRequest, ClaimKind, ClaimMode, DepsPolicy, InspectMode, LandMode, LandRequest,
    OverlapSeverity, Strategy, TxState,
};
use kite_space_core::KiteSpaceEngine;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use tempfile::TempDir;

fn init_repo() -> (TempDir, PathBuf) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    assert!(run_git(&root, &["init", "-b", "main"]).unwrap().status.success());
    assert!(run_git(&root, &["config", "user.email", "test@kitespace.dev"])
        .unwrap()
        .status
        .success());
    assert!(run_git(&root, &["config", "user.name", "KiteSpace Test"])
        .unwrap()
        .status
        .success());

    fs::write(root.join("README.md"), "base readme\n").unwrap();
    fs::write(root.join("shared.txt"), "line1\nline2\n").unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/auth.rs"), "pub fn verify() -> bool {\n    true\n}\n").unwrap();
    fs::create_dir_all(root.join("packages/a")).unwrap();
    fs::write(root.join("packages/a/a.txt"), "pkg a\n").unwrap();
    fs::create_dir_all(root.join("packages/b")).unwrap();
    fs::write(root.join("packages/b/b.txt"), "pkg b\n").unwrap();

    assert!(run_git(&root, &["add", "."]).unwrap().status.success());
    assert!(run_git(&root, &["commit", "-m", "chore: initial commit"])
        .unwrap()
        .status
        .success());
    (dir, root)
}

fn git_show(root: &Path, spec: &str) -> String {
    let out = run_git(root, &["show", spec]).unwrap();
    assert!(
        out.status.success(),
        "git show {spec} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .replace("\r\n", "\n")
}

#[test]
fn t1_probe_initializes_wal_and_detects_capabilities() {
    let (_tmp, root) = init_repo();
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();

    let engine = KiteSpaceEngine::open(&root).expect("open engine");
    assert_eq!(
        engine.store().journal_mode().unwrap().to_ascii_lowercase(),
        "wal"
    );

    let info = engine.probe().expect("probe");
    assert!(info.available_strategies.contains(&Strategy::WarmPool));
    assert!(info.available_strategies.contains(&Strategy::PlainWorktree));
    assert!(info.available_strategies.contains(&info.recommended_strategy));
    assert!(info.package_managers.contains(&"cargo".to_string()));
    assert!(info.shared_cargo_target_dir.is_some());
    assert_eq!(info.warm_slots, 0);
    assert_eq!(info.active_transactions, 0);
}

#[test]
fn t1_open_rejects_non_git_directory_with_exit_code_4() {
    let tmp = TempDir::new().unwrap();
    let err = KiteSpaceEngine::open(tmp.path()).expect_err("non-git dir must fail");
    assert_eq!(err.code, ErrorCode::NotAGitRepo);
    assert_eq!(err.exit_code(), EXIT_UNSUPPORTED_ENV);
}

#[test]
fn t2_parallel_ref_commit_land_merges_cleanly_while_main_checkout_is_dirty() {
    let (_tmp, root) = init_repo();
    // Simulate user having uncommitted dirty edits in main checkout.
    fs::write(root.join("README.md"), "user dirty edit\n").unwrap();

    let engine = KiteSpaceEngine::open(&root).unwrap();

    let a = engine
        .begin(BeginRequest {
            agent_id: "hunter-a".to_string(),
            intent: "Add feature A".to_string(),
            role: Some("hunter".to_string()),
            base_ref: None,
            target_ref: Some("refs/heads/kite-space/integration".to_string()),
            scope: vec![],
            strategy: Some(Strategy::PlainWorktree),
            deps: DepsPolicy::None,
        })
        .unwrap();

    let b = engine
        .begin(BeginRequest {
            agent_id: "hunter-b".to_string(),
            intent: "Add feature B".to_string(),
            role: Some("hunter".to_string()),
            base_ref: None,
            target_ref: Some("refs/heads/kite-space/integration".to_string()),
            scope: vec![],
            strategy: Some(Strategy::PlainWorktree),
            deps: DepsPolicy::None,
        })
        .unwrap();

    // Agent A edits a tracked file and creates an untracked file.
    let wt_a = PathBuf::from(&a.workspace_path);
    fs::write(wt_a.join("packages/a/a.txt"), "pkg a updated\n").unwrap();
    fs::write(wt_a.join("new_from_a.txt"), "hello from A\n").unwrap();

    // Agent B creates a disjoint file from the same base_sha.
    let wt_b = PathBuf::from(&b.workspace_path);
    fs::write(wt_b.join("new_from_b.txt"), "hello from B\n").unwrap();

    let sync_a = engine.sync(&a.tx.tx_id, &[]).unwrap();
    assert!(sync_a.touched_files.contains(&"packages/a/a.txt".to_string()));
    assert!(sync_a.touched_files.contains(&"new_from_a.txt".to_string()));

    engine
        .verify(&a.tx.tx_id, "unit", 0, Some("cargo test".into()), None)
        .unwrap();
    engine
        .verify(&b.tx.tx_id, "unit", 0, Some("cargo test".into()), None)
        .unwrap();

    let land_a = engine
        .land(LandRequest {
            tx_id: a.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::RefCommit,
            message: Some("feat: land A".to_string()),
            require_evidence: true,
            dry_run: false,
            keep_slot: false,
        })
        .unwrap();
    assert!(land_a.landed);
    assert!(land_a.landed_sha.is_some());
    assert!(land_a.manifest_ref.as_deref().unwrap().starts_with("refs/kite-space/tx/"));

    let land_b = engine
        .land(LandRequest {
            tx_id: b.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::RefCommit,
            message: Some("feat: land B".to_string()),
            require_evidence: true,
            dry_run: false,
            keep_slot: false,
        })
        .unwrap();
    assert!(land_b.landed);
    assert_ne!(land_a.landed_sha, land_b.landed_sha);

    // Target branch contains BOTH A and B commits cleanly.
    assert_eq!(
        git_show(&root, "refs/heads/kite-space/integration:packages/a/a.txt"),
        "pkg a updated\n"
    );
    assert_eq!(
        git_show(&root, "refs/heads/kite-space/integration:new_from_a.txt"),
        "hello from A\n"
    );
    assert_eq!(
        git_show(&root, "refs/heads/kite-space/integration:new_from_b.txt"),
        "hello from B\n"
    );

    // Immutable manifest blob exists in standard Git refs.
    let manifest_raw = git_show(&root, land_a.manifest_ref.as_deref().unwrap());
    let manifest_json: serde_json::Value = serde_json::from_str(&manifest_raw).unwrap();
    assert_eq!(manifest_json["txId"], a.tx.tx_id);

    // Main checkout remained 100% untouched.
    assert_eq!(
        fs::read_to_string(root.join("README.md"))
            .unwrap()
            .replace("\r\n", "\n"),
        "user dirty edit\n"
    );
    assert!(!root.join("new_from_a.txt").exists());
    assert!(!root.join("new_from_b.txt").exists());
}

#[test]
fn t2_conflicting_ref_commit_returns_exit_3_and_preserves_slot() {
    let (_tmp, root) = init_repo();
    let engine = KiteSpaceEngine::open(&root).unwrap();

    let a = engine
        .begin(BeginRequest {
            agent_id: "a1".into(),
            intent: "Edit shared A".into(),
            role: None,
            base_ref: None,
            target_ref: Some("refs/heads/kite-space/integration".into()),
            scope: vec![],
            strategy: Some(Strategy::PlainWorktree),
            deps: DepsPolicy::None,
        })
        .unwrap();
    let b = engine
        .begin(BeginRequest {
            agent_id: "b1".into(),
            intent: "Edit shared B".into(),
            role: None,
            base_ref: None,
            target_ref: Some("refs/heads/kite-space/integration".into()),
            scope: vec![],
            strategy: Some(Strategy::PlainWorktree),
            deps: DepsPolicy::None,
        })
        .unwrap();

    fs::write(Path::new(&a.workspace_path).join("shared.txt"), "alpha\nline2\n").unwrap();
    fs::write(Path::new(&b.workspace_path).join("shared.txt"), "beta\nline2\n").unwrap();

    let land_a = engine
        .land(LandRequest {
            tx_id: a.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::RefCommit,
            message: Some("feat: alpha".into()),
            require_evidence: false,
            dry_run: false,
            keep_slot: false,
        })
        .unwrap();
    assert!(land_a.landed);

    let err = engine
        .land(LandRequest {
            tx_id: b.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::RefCommit,
            message: Some("feat: beta".into()),
            require_evidence: false,
            dry_run: false,
            keep_slot: false,
        })
        .expect_err("conflicting land must fail");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(err.exit_code(), EXIT_CONFLICT);
    let details = err.details.expect("conflict details");
    let conflicts = details["conflicts"].as_array().unwrap();
    assert!(conflicts.iter().any(|v| v == "shared.txt"));

    // B's slot & edits remain preserved and active.
    assert!(Path::new(&b.workspace_path).join("shared.txt").is_file());
    assert_eq!(
        fs::read_to_string(Path::new(&b.workspace_path).join("shared.txt"))
            .unwrap()
            .replace("\r\n", "\n"),
        "beta\nline2\n"
    );
    assert_eq!(engine.get_transaction(&b.tx.tx_id).unwrap().state, TxState::Active);
}

#[test]
fn t2_require_evidence_and_abort_guards() {
    let (_tmp, root) = init_repo();
    let engine = KiteSpaceEngine::open(&root).unwrap();

    let tx = engine
        .begin(BeginRequest {
            agent_id: "verifier".into(),
            intent: "Test evidence guard".into(),
            role: None,
            base_ref: None,
            target_ref: None,
            scope: vec![],
            strategy: Some(Strategy::WarmPool),
            deps: DepsPolicy::None,
        })
        .unwrap();

    fs::write(Path::new(&tx.workspace_path).join("README.md"), "modified\n").unwrap();

    // Missing evidence must block when require_evidence=true.
    let err = engine
        .land(LandRequest {
            tx_id: tx.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::RefCommit,
            message: None,
            require_evidence: true,
            dry_run: false,
            keep_slot: false,
        })
        .expect_err("missing evidence must fail");
    assert_eq!(err.code, ErrorCode::MissingEvidence);

    // Abort without --discard-dirty must protect uncommitted changes.
    let dirty_err = engine
        .abort(&tx.tx.tx_id, false)
        .expect_err("dirty abort without flag must fail");
    assert_eq!(dirty_err.code, ErrorCode::DirtyTarget);

    // Abort with --discard-dirty succeeds and recycles WarmPool slot.
    let aborted = engine.abort(&tx.tx.tx_id, true).unwrap();
    assert_eq!(aborted.state, TxState::Aborted);
    assert!(aborted.slot_recycled);
    assert_eq!(engine.pool_status().unwrap().warm, 1);
}

#[test]
fn t3_peer_awareness_levels_0_1_2_security_and_wal_concurrency() {
    let (_tmp, root) = init_repo();
    let engine = KiteSpaceEngine::open(&root).unwrap();

    let a = engine
        .begin(BeginRequest {
            agent_id: "agent-a".into(),
            intent: "Update verify signature in auth".into(),
            role: Some("backend".into()),
            base_ref: None,
            target_ref: Some("refs/heads/kite-space/integration".into()),
            scope: vec![],
            strategy: Some(Strategy::WarmPool),
            deps: DepsPolicy::None,
        })
        .unwrap();
    let b = engine
        .begin(BeginRequest {
            agent_id: "agent-b".into(),
            intent: "Consume auth verify from handler".into(),
            role: Some("frontend".into()),
            base_ref: None,
            target_ref: Some("refs/heads/kite-space/integration".into()),
            scope: vec![],
            strategy: Some(Strategy::WarmPool),
            deps: DepsPolicy::None,
        })
        .unwrap();

    let c1 = engine
        .claim(
            &a.tx.tx_id,
            ClaimKind::Path,
            "src/auth.rs",
            ClaimMode::Write,
            Some("signature change".into()),
            None,
        )
        .unwrap();
    engine
        .claim(
            &a.tx.tx_id,
            ClaimKind::Symbol,
            "AuthToken::verify",
            ClaimMode::Contract,
            None,
            None,
        )
        .unwrap();
    engine
        .claim(
            &b.tx.tx_id,
            ClaimKind::Symbol,
            "AuthToken::verify",
            ClaimMode::ReadDep,
            None,
            None,
        )
        .unwrap();

    fs::write(
        Path::new(&a.workspace_path).join("src/auth.rs"),
        "pub fn verify(strict: bool) -> bool {\n    strict\n}\n",
    )
    .unwrap();
    engine
        .sync(&a.tx.tx_id, &["pub fn AuthToken::verify(strict: bool) -> bool".into()])
        .unwrap();

    // Level 0: Ambient Radar stays within token budget and signals overlap.
    let radar = engine.radar(Some(&b.tx.tx_id), None, Some(220)).unwrap();
    assert_eq!(radar.peers.len(), 1);
    assert_eq!(radar.peers[0].tx_id, a.tx.tx_id);
    assert!(radar.peers[0].overlap_warning);
    assert!(radar.estimated_tokens <= 220);

    // Incremental radar after latest_seq returns 0 changed peers.
    let radar_inc = engine
        .radar(Some(&b.tx.tx_id), Some(radar.latest_seq), Some(220))
        .unwrap();
    assert!(radar_inc.peers.is_empty());

    // Level 1: Read-only peer inspection works and blocks path traversal / .git access.
    let summary = engine
        .inspect(&a.tx.tx_id, InspectMode::Summary, Some(4096))
        .unwrap();
    assert!(summary.content.contains("src/auth.rs"));

    let file_slice = engine
        .inspect(
            &a.tx.tx_id,
            InspectMode::File {
                path: "src/auth.rs".into(),
                start_line: Some(1),
                end_line: Some(2),
            },
            Some(4096),
        )
        .unwrap();
    assert!(file_slice.content.contains("1: pub fn verify(strict: bool) -> bool {"));

    let trav = engine
        .inspect(
            &a.tx.tx_id,
            InspectMode::File {
                path: "../README.md".into(),
                start_line: None,
                end_line: None,
            },
            None,
        )
        .expect_err("path traversal must be blocked");
    assert_eq!(trav.code, ErrorCode::PathRejected);

    let git_meta = engine
        .inspect(
            &a.tx.tx_id,
            InspectMode::File {
                path: ".git/HEAD".into(),
                start_line: None,
                end_line: None,
            },
            None,
        )
        .expect_err(".git access must be blocked");
    assert_eq!(git_meta.code, ErrorCode::PathRejected);

    // Level 2: Overlap guard catches path overlap + contract overlap.
    let overlap = engine
        .check_overlap(&b.tx.tx_id, &["src/auth.rs".into()], true)
        .unwrap();
    assert_eq!(overlap.severity, OverlapSeverity::ConflictLikely);
    assert!(!overlap.path_overlaps.is_empty());
    assert!(!overlap.contract_overlaps.is_empty());

    // Unclaim works cleanly.
    assert!(engine.unclaim(&a.tx.tx_id, &c1.claim_id).unwrap());

    // After A lands, B detects base_drift on src/auth.rs.
    engine
        .land(LandRequest {
            tx_id: a.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::RefCommit,
            message: Some("feat(auth): strict flag".into()),
            require_evidence: false,
            dry_run: false,
            keep_slot: false,
        })
        .unwrap();
    let drift_report = engine
        .check_overlap(&b.tx.tx_id, &["src/auth.rs".into()], true)
        .unwrap();
    assert_eq!(drift_report.severity, OverlapSeverity::ConflictLikely);
    assert!(drift_report.base_drift.contains(&"src/auth.rs".to_string()));

    // Multi-thread SQLite WAL stress: concurrent claims + radar + overlap without deadlocks.
    let mut handles = Vec::new();
    for idx in 0..6 {
        let root_clone = root.clone();
        let tx_b = b.tx.tx_id.clone();
        handles.push(thread::spawn(move || {
            let eng = KiteSpaceEngine::open(&root_clone).unwrap();
            let clm = eng
                .claim(
                    &tx_b,
                    ClaimKind::Path,
                    &format!("src/mod_{idx}.rs"),
                    ClaimMode::Write,
                    None,
                    None,
                )
                .unwrap();
            let _ = eng.radar(None, None, Some(250)).unwrap();
            let _ = eng.check_overlap(&tx_b, &[], false).unwrap();
            assert!(eng.unclaim(&tx_b, &clm.claim_id).unwrap());
        }));
    }
    for h in handles {
        h.join().expect("worker thread must not panic");
    }
}

#[test]
fn t4_warm_pool_recycling_sparse_checkout_and_safe_deps() {
    let (_tmp, root) = init_repo();
    // Create main repo node_modules to verify readonly junction isolation & auto safety.
    fs::create_dir_all(root.join("node_modules/demo-pkg")).unwrap();
    fs::write(
        root.join("node_modules/demo-pkg/index.js"),
        "module.exports = 'original';\n",
    )
    .unwrap();

    let engine = KiteSpaceEngine::open(&root).unwrap();

    // 1. Pre-warm 1 slot, lease it, land, and confirm recycling reuses exact same slot_id.
    let warmed = engine.pool_warm(1).unwrap();
    assert_eq!(warmed.len(), 1);
    let warm_id = warmed[0].slot_id.clone();

    let first = engine
        .begin(BeginRequest {
            agent_id: "pool-1".into(),
            intent: "First pooled tx".into(),
            role: None,
            base_ref: None,
            target_ref: Some("refs/heads/kite-space/integration".into()),
            scope: vec![],
            strategy: Some(Strategy::WarmPool),
            deps: DepsPolicy::Auto,
        })
        .unwrap();
    assert!(first.reused_warm_slot);
    assert_eq!(first.tx.slot_id.as_deref(), Some(warm_id.as_str()));
    // Under Auto on NTFS/ext4 without pnpm/bun cache, main node_modules must NOT be blindly junctioned.
    assert!(!Path::new(&first.workspace_path).join("node_modules").exists());

    fs::write(Path::new(&first.workspace_path).join("pooled.txt"), "run 1\n").unwrap();
    let land1 = engine
        .land(LandRequest {
            tx_id: first.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::RefCommit,
            message: Some("feat: pooled 1".into()),
            require_evidence: false,
            dry_run: false,
            keep_slot: false,
        })
        .unwrap();
    assert!(land1.slot_recycled);

    let second = engine
        .begin(BeginRequest {
            agent_id: "pool-2".into(),
            intent: "Second pooled tx".into(),
            role: None,
            base_ref: None,
            target_ref: Some("refs/heads/kite-space/integration".into()),
            scope: vec![],
            strategy: Some(Strategy::WarmPool),
            deps: DepsPolicy::Readonly,
        })
        .unwrap();
    assert!(second.reused_warm_slot);
    assert_eq!(second.tx.slot_id.as_deref(), Some(warm_id.as_str()));
    // Under explicit Readonly policy, junction exposes node_modules without staging it into Git!
    assert!(Path::new(&second.workspace_path)
        .join("node_modules/demo-pkg/index.js")
        .is_file());
    fs::write(Path::new(&second.workspace_path).join("pooled2.txt"), "run 2\n").unwrap();
    let land2 = engine
        .land(LandRequest {
            tx_id: second.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::RefCommit,
            message: Some("feat: pooled 2".into()),
            require_evidence: false,
            dry_run: false,
            keep_slot: false,
        })
        .unwrap();
    assert!(land2.landed);
    assert!(!land2
        .files_changed
        .iter()
        .any(|p| p.starts_with("node_modules")));
    // Main repo node_modules remains 100% intact even after slot teardown/recycling.
    assert_eq!(
        fs::read_to_string(root.join("node_modules/demo-pkg/index.js"))
            .unwrap()
            .replace("\r\n", "\n"),
        "module.exports = 'original';\n"
    );

    // 2. Sparse-checkout slot must only materialize requested scope AND landing MUST preserve out-of-cone files!
    let sparse = engine
        .begin(BeginRequest {
            agent_id: "sparse-1".into(),
            intent: "Edit only packages/a".into(),
            role: None,
            base_ref: None,
            target_ref: Some("refs/heads/kite-space/sparse-test".into()),
            scope: vec!["packages/a".into()],
            strategy: Some(Strategy::PlainWorktree),
            deps: DepsPolicy::None,
        })
        .unwrap();
    let sparse_wt = PathBuf::from(&sparse.workspace_path);
    assert!(sparse_wt.join("packages/a/a.txt").is_file());
    assert!(
        !sparse_wt.join("packages/b/b.txt").exists(),
        "out-of-cone file should not be materialized in sparse slot"
    );
    fs::write(sparse_wt.join("packages/a/a.txt"), "pkg a sparse edit\n").unwrap();

    let sparse_land = engine
        .land(LandRequest {
            tx_id: sparse.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::RefCommit,
            message: Some("feat(a): sparse edit".into()),
            require_evidence: false,
            dry_run: false,
            keep_slot: false,
        })
        .unwrap();
    assert!(sparse_land.landed);
    assert_eq!(sparse_land.files_changed, vec!["packages/a/a.txt"]);
    assert_eq!(
        git_show(&root, "refs/heads/kite-space/sparse-test:packages/a/a.txt"),
        "pkg a sparse edit\n"
    );
    // Critical invariant: packages/b/b.txt was NOT deleted by landing a sparse-checkout slot!
    assert_eq!(
        git_show(&root, "refs/heads/kite-space/sparse-test:packages/b/b.txt"),
        "pkg b\n"
    );
}

#[test]
fn t5_apply_working_tree_mode_and_cow_fallback() {
    let (_tmp, root) = init_repo();
    let engine = KiteSpaceEngine::open(&root).unwrap();

    // Requesting CowReflink on NTFS/ext4 gracefully falls back without error.
    let tx_clean = engine
        .begin(BeginRequest {
            agent_id: "wt-apply-1".into(),
            intent: "Apply into main working tree".into(),
            role: None,
            base_ref: None,
            target_ref: None,
            scope: vec![],
            strategy: Some(Strategy::CowReflink),
            deps: DepsPolicy::None,
        })
        .unwrap();
    fs::write(
        Path::new(&tx_clean.workspace_path).join("README.md"),
        "base readme\napplied line\n",
    )
    .unwrap();
    fs::write(
        Path::new(&tx_clean.workspace_path).join("applied_new.txt"),
        "new file via apply\n",
    )
    .unwrap();

    let outcome = engine
        .land(LandRequest {
            tx_id: tx_clean.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::ApplyWorkingTree,
            message: None,
            require_evidence: false,
            dry_run: false,
            keep_slot: false,
        })
        .unwrap();
    assert!(outcome.landed);
    assert_eq!(
        fs::read_to_string(root.join("README.md"))
            .unwrap()
            .replace("\r\n", "\n"),
        "base readme\napplied line\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("applied_new.txt"))
            .unwrap()
            .replace("\r\n", "\n"),
        "new file via apply\n"
    );

    // Working-tree conflict must fail with exit 3 and leave both main and slot intact.
    let tx_conflict = engine
        .begin(BeginRequest {
            agent_id: "wt-apply-2".into(),
            intent: "Conflicting apply".into(),
            role: None,
            base_ref: None,
            target_ref: None,
            scope: vec![],
            strategy: Some(Strategy::PlainWorktree),
            deps: DepsPolicy::None,
        })
        .unwrap();
    fs::write(root.join("shared.txt"), "main conflicting line\nline2\n").unwrap();
    fs::write(
        Path::new(&tx_conflict.workspace_path).join("shared.txt"),
        "worker conflicting line\nline2\n",
    )
    .unwrap();

    let err = engine
        .land(LandRequest {
            tx_id: tx_conflict.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::ApplyWorkingTree,
            message: None,
            require_evidence: false,
            dry_run: false,
            keep_slot: false,
        })
        .expect_err("working-tree conflict must fail");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(err.exit_code(), EXIT_CONFLICT);
    assert!(Path::new(&tx_conflict.workspace_path).join("shared.txt").is_file());
    assert_eq!(
        fs::read_to_string(root.join("shared.txt"))
            .unwrap()
            .replace("\r\n", "\n"),
        "main conflicting line\nline2\n"
    );
}

#[test]
fn t6_land_succeeds_when_gitignore_ignores_node_modules_and_venv() {
    let (_tmp, root) = init_repo();
    fs::write(root.join(".gitignore"), "node_modules/\n.venv/\n.kite-space-ro-deps\n").unwrap();
    assert!(run_git(&root, &["add", ".gitignore"]).unwrap().status.success());
    assert!(run_git(&root, &["commit", "-m", "chore: ignore deps"]).unwrap().status.success());

    fs::create_dir_all(root.join("node_modules/demo-pkg")).unwrap();
    fs::write(root.join("node_modules/demo-pkg/index.js"), "module.exports = 1;\n").unwrap();

    let engine = KiteSpaceEngine::open(&root).unwrap();
    let tx = engine
        .begin(BeginRequest {
            agent_id: "worker-gitignore".into(),
            intent: "Land in repo with gitignored node_modules".into(),
            role: Some("frontend".into()),
            base_ref: None,
            target_ref: None,
            scope: vec![],
            strategy: Some(Strategy::WarmPool),
            deps: DepsPolicy::Readonly,
        })
        .unwrap();

    let slot_dir = PathBuf::from(&tx.workspace_path);
    fs::create_dir_all(slot_dir.join(".venv/bin")).unwrap();
    fs::write(slot_dir.join(".venv/bin/python"), "fake").unwrap();
    fs::write(slot_dir.join("README.md"), "base readme\nupdated with gitignore\n").unwrap();
    fs::write(slot_dir.join("new_feature.ts"), "export const ok = true;\n").unwrap();

    let out = engine
        .land(LandRequest {
            tx_id: tx.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::ApplyWorkingTree,
            message: Some("feat: gitignore safe land".into()),
            require_evidence: false,
            dry_run: false,
            keep_slot: false,
        })
        .expect("land must succeed even when .gitignore ignores node_modules and .venv");

    assert!(out.landed);
    assert!(out.slot_recycled, "WarmPool slot must recycle cleanly after land");
    assert!(out.files_changed.contains(&"README.md".to_string()));
    assert!(out.files_changed.contains(&"new_feature.ts".to_string()));
    assert!(!out.files_changed.iter().any(|f| f.starts_with("node_modules") || f.starts_with(".venv") || f == ".kite-space-ro-deps"));
    assert_eq!(
        fs::read_to_string(root.join("new_feature.ts"))
            .unwrap()
            .replace("\r\n", "\n"),
        "export const ok = true;\n"
    );
    assert_eq!(engine.pool_status().unwrap().warm, 1);
}

#[test]
fn t6_pool_prune_recycles_clean_stale_slots_and_preserves_dirty_unmerged_slots() {
    let (_tmp, root) = init_repo();
    let engine = KiteSpaceEngine::open(&root).unwrap();

    let clean = engine
        .begin(BeginRequest {
            agent_id: "stale-clean".into(),
            intent: "Clean stale slot".into(),
            role: None,
            base_ref: None,
            target_ref: None,
            scope: vec![],
            strategy: Some(Strategy::WarmPool),
            deps: DepsPolicy::None,
        })
        .unwrap();
    let dirty = engine
        .begin(BeginRequest {
            agent_id: "stale-dirty".into(),
            intent: "Dirty stale slot".into(),
            role: None,
            base_ref: None,
            target_ref: None,
            scope: vec![],
            strategy: Some(Strategy::WarmPool),
            deps: DepsPolicy::None,
        })
        .unwrap();

    let dirty_path = PathBuf::from(&dirty.workspace_path);
    fs::write(dirty_path.join("unmerged.txt"), "precious work\n").unwrap();

    // Backdate both heartbeats so both exceed stale threshold.
    {
        let conn = engine.store().connect().unwrap();
        conn.execute("UPDATE transactions SET heartbeat_at = 1", []).unwrap();
    }

    let pruned = engine.pool_prune(60).expect("safe prune");
    assert_eq!(pruned.slots_recycled, 1, "only clean stale slot should recycle");

    let status = engine.pool_status().unwrap();
    assert_eq!(status.warm, 1, "clean stale slot must become warm");
    assert_eq!(status.dirty, 1, "dirty stale slot must be marked dirty and preserved");

    // Dirty unmerged work must remain intact on disk and linked to its transaction.
    assert_eq!(
        fs::read_to_string(dirty_path.join("unmerged.txt"))
            .unwrap()
            .replace("\r\n", "\n"),
        "precious work\n"
    );
    let dirty_rec = engine.get_transaction(&dirty.tx.tx_id).unwrap();
    assert!(dirty_rec.slot_id.is_some(), "dirty tx must retain slot_id for recovery");
    assert!(dirty_rec.touched_files.contains(&"unmerged.txt".to_string()));

    let clean_rec = engine.get_transaction(&clean.tx.tx_id).unwrap();
    assert!(clean_rec.slot_id.is_none(), "recycled stale tx must release slot_id");
}

#[test]
fn v2_sqlite_migration_preserves_v1_rows_and_claims() {
    let (_tmp, root) = init_repo();
    let state_dir = root.join(".git").join("kite-space");
    fs::create_dir_all(&state_dir).unwrap();
    let db_path = state_dir.join("state.db");

    // Seed a genuine v1 schema (no slug, slot_index, parent_tx_id, no 'parked' in CHECK).
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE schema_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            INSERT INTO schema_meta (key, value) VALUES ('schema_version', '1.0');
            CREATE TABLE slots (
                slot_id TEXT PRIMARY KEY,
                path TEXT NOT NULL UNIQUE,
                strategy TEXT NOT NULL,
                state TEXT NOT NULL CHECK (state IN ('warm', 'leased', 'dirty', 'broken')),
                base_sha TEXT,
                dep_fingerprint TEXT,
                sparse_hash TEXT,
                last_used_at INTEGER NOT NULL
            );
            CREATE TABLE transactions (
                tx_id TEXT PRIMARY KEY,
                slot_id TEXT REFERENCES slots(slot_id),
                agent_id TEXT NOT NULL,
                role TEXT,
                intent TEXT NOT NULL,
                base_sha TEXT NOT NULL,
                target_ref TEXT NOT NULL,
                strategy TEXT NOT NULL,
                state TEXT NOT NULL CHECK (state IN ('active', 'verifying', 'landing', 'landed', 'aborted', 'stale')),
                touched_files_json TEXT NOT NULL DEFAULT '[]',
                public_deltas_json TEXT NOT NULL DEFAULT '[]',
                evidence_json TEXT NOT NULL DEFAULT '[]',
                landed_sha TEXT,
                heartbeat_at INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE claims (
                claim_id TEXT PRIMARY KEY,
                tx_id TEXT NOT NULL REFERENCES transactions(tx_id) ON DELETE CASCADE,
                kind TEXT NOT NULL CHECK (kind IN ('path', 'glob', 'symbol')),
                target TEXT NOT NULL,
                mode TEXT NOT NULL CHECK (mode IN ('write', 'read_dep', 'contract')),
                note TEXT,
                created_at INTEGER NOT NULL,
                expires_at INTEGER
            );
            CREATE TABLE events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                tx_id TEXT,
                kind TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            INSERT INTO slots VALUES ('slot-v1', '/tmp/slot-v1', 'warm-pool', 'leased', 'abc123', NULL, NULL, 100);
            INSERT INTO transactions VALUES (
                'tx-legacy-01', 'slot-v1', 'agent-v1', 'backend', 'Legacy migration test',
                'abc123', 'refs/heads/main', 'warm-pool', 'active', '["src/auth.rs"]', '[]', '[]',
                NULL, 100, 100, 100
            );
            INSERT INTO claims VALUES (
                'clm-legacy-01', 'tx-legacy-01', 'path', 'src/auth.rs', 'write', 'v1 claim', 100, NULL
            );
            "#,
        )
        .unwrap();
    }

    let engine = KiteSpaceEngine::open(&root).expect("v1->v2 migration must succeed");
    let conn = engine.store().connect().unwrap();
    let ver: String = conn
        .query_row(
            "SELECT value FROM schema_meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ver, kite_space_core::types::DB_SCHEMA_VERSION);

    let legacy = engine.get_transaction("tx-legacy-01").expect("legacy tx preserved");
    assert_eq!(legacy.agent_id, "agent-v1");
    assert_eq!(legacy.slug, None);
    assert_eq!(legacy.slot_index, None);
    assert_eq!(legacy.parent_tx_id, None);
    assert_eq!(legacy.touched_files, vec!["src/auth.rs"]);

    let claims = engine.store().list_claims_for_tx("tx-legacy-01").unwrap();
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].claim_id, "clm-legacy-01");

    // Verify new CHECK constraint allows 'parked'.
    engine
        .store()
        .set_tx_state("tx-legacy-01", TxState::Parked, None, true)
        .expect("parked state must be allowed after migration");
    assert_eq!(engine.get_transaction("tx-legacy-01").unwrap().state, TxState::Parked);

    // Re-opening must be idempotent.
    let engine2 = KiteSpaceEngine::open(&root).expect("re-open after migration");
    assert_eq!(engine2.get_transaction("tx-legacy-01").unwrap().state, TxState::Parked);
}

#[test]
fn v2_slug_collision_slot_index_and_ambient_cwd_resolution() {
    let (_tmp, root) = init_repo();
    let engine = KiteSpaceEngine::open(&root).unwrap();

    let first = engine
        .begin_with_options(
            BeginRequest {
                agent_id: "slug-a".into(),
                intent: "Implement auth fix".into(),
                role: None,
                base_ref: None,
                target_ref: None,
                scope: vec![],
                strategy: Some(Strategy::PlainWorktree),
                deps: DepsPolicy::None,
            },
            Some("Auth Fix".into()),
            None,
        )
        .unwrap();
    assert_eq!(first.tx.slug.as_deref(), Some("auth-fix"));
    assert_eq!(first.tx.slot_index, Some(1));

    let second = engine
        .begin_with_options(
            BeginRequest {
                agent_id: "slug-b".into(),
                intent: "Auth Fix".into(),
                role: None,
                base_ref: None,
                target_ref: None,
                scope: vec![],
                strategy: Some(Strategy::PlainWorktree),
                deps: DepsPolicy::None,
            },
            None,
            Some(first.tx.tx_id.clone()),
        )
        .unwrap();
    assert_eq!(second.tx.slug.as_deref(), Some("auth-fix-2"));
    assert_eq!(second.tx.slot_index, Some(2));
    assert_eq!(second.tx.parent_tx_id.as_deref(), Some(first.tx.tx_id.as_str()));

    // resolve_tx_ref by tx_id, slug, and ambient cwd inside slot.
    assert_eq!(
        engine.resolve_tx_ref(Some(&first.tx.tx_id), None).unwrap().tx_id,
        first.tx.tx_id
    );
    assert_eq!(
        engine.resolve_tx_ref(Some("auth-fix-2"), None).unwrap().tx_id,
        second.tx.tx_id
    );
    let nested = PathBuf::from(&first.workspace_path).join("src");
    assert_eq!(
        engine.resolve_tx_ref(None, Some(&nested)).unwrap().tx_id,
        first.tx.tx_id
    );

    // list_transactions respects include_closed.
    engine.abort(&second.tx.tx_id, true).unwrap();
    let open_only = engine.list_transactions(false).unwrap();
    assert_eq!(open_only.len(), 1);
    assert_eq!(open_only[0].tx_id, first.tx.tx_id);
    let all = engine.list_transactions(true).unwrap();
    assert_eq!(all.len(), 2);
}

#[test]
fn v2_park_recycles_warm_slot_and_resume_preserves_tracked_and_untracked_files() {
    let (_tmp, root) = init_repo();
    let engine = KiteSpaceEngine::open(&root).unwrap();

    let tx = engine
        .begin(BeginRequest {
            agent_id: "parker".into(),
            intent: "Park and resume work".into(),
            role: None,
            base_ref: None,
            target_ref: Some("refs/heads/kite-space/park-test".into()),
            scope: vec![],
            strategy: Some(Strategy::WarmPool),
            deps: DepsPolicy::None,
        })
        .unwrap();
    let slot_dir = PathBuf::from(&tx.workspace_path);
    fs::write(slot_dir.join("README.md"), "base readme\nparked tracked edit\n").unwrap();
    fs::write(slot_dir.join("parked_new.txt"), "untracked checkpoint content\n").unwrap();

    let parked = engine.park(&tx.tx.tx_id).expect("park must succeed");
    assert_eq!(parked.tx_id, tx.tx.tx_id);
    assert!(parked.checkpoint_ref.starts_with("refs/kite-space/tx/"));
    assert_eq!(parked.files_saved, 2);
    assert!(parked.slot_recycled, "WarmPool slot must recycle on park");
    assert_eq!(engine.pool_status().unwrap().warm, 1);

    let after_park = engine.get_transaction(&tx.tx.tx_id).unwrap();
    assert_eq!(after_park.state, TxState::Parked);
    assert!(after_park.slot_id.is_none());

    let resumed = engine.resume(&tx.tx.tx_id).expect("resume must succeed");
    assert!(resumed.reused_warm_slot, "resume should reuse warm slot");
    assert_eq!(resumed.tx.state, TxState::Active);
    assert!(resumed.tx.slot_id.is_some());

    let resumed_dir = PathBuf::from(&resumed.workspace_path);
    assert_eq!(
        fs::read_to_string(resumed_dir.join("README.md"))
            .unwrap()
            .replace("\r\n", "\n"),
        "base readme\nparked tracked edit\n"
    );
    assert_eq!(
        fs::read_to_string(resumed_dir.join("parked_new.txt"))
            .unwrap()
            .replace("\r\n", "\n"),
        "untracked checkpoint content\n"
    );

    let landed = engine
        .land(LandRequest {
            tx_id: tx.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::RefCommit,
            message: Some("feat: resumed work".into()),
            require_evidence: false,
            dry_run: false,
            keep_slot: false,
        })
        .unwrap();
    assert!(landed.landed);
    assert_eq!(
        git_show(&root, "refs/heads/kite-space/park-test:parked_new.txt"),
        "untracked checkpoint content\n"
    );
}

#[test]
fn v2_rebase_clean_and_conflict_exit_3() {
    let (_tmp, root) = init_repo();
    let engine = KiteSpaceEngine::open(&root).unwrap();

    let a = engine
        .begin(BeginRequest {
            agent_id: "rebaser-a".into(),
            intent: "Advance integration".into(),
            role: None,
            base_ref: None,
            target_ref: Some("refs/heads/kite-space/rebase-int".into()),
            scope: vec![],
            strategy: Some(Strategy::PlainWorktree),
            deps: DepsPolicy::None,
        })
        .unwrap();
    let b = engine
        .begin(BeginRequest {
            agent_id: "rebaser-b".into(),
            intent: "Clean rebase candidate".into(),
            role: None,
            base_ref: None,
            target_ref: Some("refs/heads/kite-space/rebase-int".into()),
            scope: vec![],
            strategy: Some(Strategy::PlainWorktree),
            deps: DepsPolicy::None,
        })
        .unwrap();
    let c = engine
        .begin(BeginRequest {
            agent_id: "rebaser-c".into(),
            intent: "Conflicting rebase candidate".into(),
            role: None,
            base_ref: None,
            target_ref: Some("refs/heads/kite-space/rebase-int".into()),
            scope: vec![],
            strategy: Some(Strategy::PlainWorktree),
            deps: DepsPolicy::None,
        })
        .unwrap();

    fs::write(Path::new(&a.workspace_path).join("packages/a/a.txt"), "pkg a from A\n").unwrap();
    fs::write(Path::new(&b.workspace_path).join("packages/b/b.txt"), "pkg b from B\n").unwrap();
    fs::write(Path::new(&c.workspace_path).join("packages/a/a.txt"), "pkg a CONFLICT from C\n").unwrap();

    let land_a = engine
        .land(LandRequest {
            tx_id: a.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::RefCommit,
            message: Some("feat: land A".into()),
            require_evidence: false,
            dry_run: false,
            keep_slot: false,
        })
        .unwrap();
    let new_base = land_a.landed_sha.unwrap();

    // Clean rebase for B.
    let reb_b = engine.rebase(&b.tx.tx_id, None).expect("clean rebase must succeed");
    assert!(reb_b.clean);
    assert_eq!(reb_b.new_base_sha, new_base);
    assert_eq!(engine.get_transaction(&b.tx.tx_id).unwrap().base_sha, new_base);
    assert_eq!(
        fs::read_to_string(Path::new(&b.workspace_path).join("packages/a/a.txt"))
            .unwrap()
            .replace("\r\n", "\n"),
        "pkg a from A\n"
    );
    assert_eq!(
        fs::read_to_string(Path::new(&b.workspace_path).join("packages/b/b.txt"))
            .unwrap()
            .replace("\r\n", "\n"),
        "pkg b from B\n"
    );

    // Conflicting rebase for C must return Conflict (exit 3) and leave C untouched.
    let old_base_c = c.tx.base_sha.clone();
    let err = engine
        .rebase(&c.tx.tx_id, None)
        .expect_err("conflicting rebase must fail");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(err.exit_code(), EXIT_CONFLICT);
    assert_eq!(engine.get_transaction(&c.tx.tx_id).unwrap().base_sha, old_base_c);
    assert_eq!(
        fs::read_to_string(Path::new(&c.workspace_path).join("packages/a/a.txt"))
            .unwrap()
            .replace("\r\n", "\n"),
        "pkg a CONFLICT from C\n"
    );
}

#[test]
fn v2_config_copy_env_traversal_rejection_ports_verify_and_protected_paths() {
    let (_tmp, root) = init_repo();
    fs::write(root.join(".env.local"), "SECRET_KEY=dev-only\n").unwrap();
    fs::write(
        root.join(".kitespace.toml"),
        r#"
[workspace]
copy_env = [".env.local"]
protected_paths = ["infra/**"]

[ports]
base = 4000
stride = 10
env = ["PORT", "API_PORT"]

[verify]
require_on_land = false

[[verify.checks]]
name = "smoke"
cmd = "echo smoke-ok"
"#,
    )
    .unwrap();

    let engine = KiteSpaceEngine::open(&root).unwrap();
    let tx1 = engine
        .begin(BeginRequest {
            agent_id: "cfg-1".into(),
            intent: "First configured tx".into(),
            role: None,
            base_ref: None,
            target_ref: None,
            scope: vec![],
            strategy: Some(Strategy::PlainWorktree),
            deps: DepsPolicy::None,
        })
        .unwrap();
    assert_eq!(
        fs::read_to_string(Path::new(&tx1.workspace_path).join(".env.local"))
            .unwrap()
            .replace("\r\n", "\n"),
        "SECRET_KEY=dev-only\n"
    );
    assert_eq!(tx1.env.get("KITE_SPACE_SLOT_INDEX").map(String::as_str), Some("1"));
    assert_eq!(tx1.env.get("PORT").map(String::as_str), Some("4000"));
    assert_eq!(tx1.env.get("API_PORT").map(String::as_str), Some("4000"));

    let tx2 = engine
        .begin(BeginRequest {
            agent_id: "cfg-2".into(),
            intent: "Second configured tx".into(),
            role: None,
            base_ref: None,
            target_ref: None,
            scope: vec![],
            strategy: Some(Strategy::PlainWorktree),
            deps: DepsPolicy::None,
        })
        .unwrap();
    assert_eq!(tx2.env.get("KITE_SPACE_SLOT_INDEX").map(String::as_str), Some("2"));
    assert_eq!(tx2.env.get("PORT").map(String::as_str), Some("4010"));
    assert_eq!(tx2.env.get("API_PORT").map(String::as_str), Some("4010"));

    // Run configured verify check.
    let evs = engine
        .run_configured_verify(&tx1.tx.tx_id, Some("smoke"))
        .expect("configured verify must succeed");
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].check, "smoke");
    assert_eq!(evs[0].exit_code, 0);
    assert!(evs[0].digest.is_some());

    // Protected paths block land.
    let infra_dir = Path::new(&tx1.workspace_path).join("infra");
    fs::create_dir_all(&infra_dir).unwrap();
    fs::write(infra_dir.join("prod.tf"), "resource {}\n").unwrap();
    let prot_err = engine
        .land(LandRequest {
            tx_id: tx1.tx.tx_id.clone(),
            target_ref: None,
            mode: LandMode::RefCommit,
            message: Some("chore: touch protected".into()),
            require_evidence: false,
            dry_run: false,
            keep_slot: false,
        })
        .expect_err("protected path must block land");
    assert_eq!(prot_err.code, ErrorCode::OverlapConflict);

    // Path traversal in copy_env must be rejected.
    fs::write(
        root.join(".kitespace.toml"),
        r#"
[workspace]
copy_env = ["../escape.env"]
"#,
    )
    .unwrap();
    let trav_err = engine
        .begin(BeginRequest {
            agent_id: "cfg-bad".into(),
            intent: "Attempt traversal".into(),
            role: None,
            base_ref: None,
            target_ref: None,
            scope: vec![],
            strategy: Some(Strategy::PlainWorktree),
            deps: DepsPolicy::None,
        })
        .expect_err("path traversal copy_env must be rejected");
    assert_eq!(trav_err.code, ErrorCode::PathRejected);
}

#[test]
fn v2_doctor_reports_health_and_orphan_slots() {
    let (_tmp, root) = init_repo();
    let engine = KiteSpaceEngine::open(&root).unwrap();

    let orphan_dir = engine.state_dir().join("slots").join("orphan-dir-1");
    fs::create_dir_all(&orphan_dir).unwrap();

    let report = engine.doctor().expect("doctor must succeed");
    assert!(!report.git_version.is_empty());
    assert_eq!(report.journal_mode.to_ascii_lowercase(), "wal");
    assert!(report.orphan_slot_dirs.contains(&"orphan-dir-1".to_string()));
    assert!(!report.config_present);
    assert!(report.config_valid);
}
