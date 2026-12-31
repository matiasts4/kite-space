use crate::export::export_plugin;
use crate::hooks::{
    handle_claude_worktree_create, handle_claude_worktree_remove, handle_post_tool_use,
    handle_subagent_start,
};
use crate::matrix::{detect_host_matrix, format_matrix_table, DeliveryTier, HostKind, SetupMode};
use crate::setup::{run_rollback, run_setup, SetupActionKind, SetupRequest};
use kite_space_core::error::ErrorCode;
use kite_space_core::exec::hidden_command;
use kite_space_core::types::{BeginRequest, ClaimKind, ClaimMode, DepsPolicy};
use kite_space_core::KiteSpaceEngine;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;

fn init_temp_git_repo() -> TempDir {
    let dir = TempDir::new().expect("create temp git repo dir");
    let run = |args: &[&str]| {
        let out = hidden_command("git")
            .current_dir(dir.path())
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init", "-b", "main"]);
    run(&["config", "user.name", "Test User"]);
    run(&["config", "user.email", "test@example.com"]);
    std::fs::write(dir.path().join("README.md"), "# temp repo\n").expect("write README");
    std::fs::write(dir.path().join("shared.rs"), "pub fn hello() {}\n").expect("write shared.rs");
    run(&["add", "."]);
    run(&["commit", "-m", "chore: initial commit"]);
    dir
}

#[test]
fn matrix_detects_installed_hosts_and_formats_table() {
    let home = TempDir::new().expect("home temp dir");
    let repo = TempDir::new().expect("repo temp dir");

    std::fs::create_dir_all(home.path().join(".claude")).unwrap();
    std::fs::create_dir_all(home.path().join(".codex")).unwrap();
    std::fs::create_dir_all(repo.path().join(".cursor")).unwrap();
    std::fs::create_dir_all(repo.path().join(".opencode")).unwrap();

    let report = detect_host_matrix(home.path(), Some(repo.path()));
    assert_eq!(report.entries.len(), HostKind::ALL.len());
    assert_eq!(report.detected_count, 4);
    assert_eq!(report.wired_count, 0);

    let claude = report
        .entries
        .iter()
        .find(|e| e.host == HostKind::ClaudeCode)
        .unwrap();
    assert!(claude.detected);
    assert_eq!(claude.tier, DeliveryTier::NativeWorktreeHook);
    assert_eq!(claude.estimated_turn0_tokens, 0);

    let cursor = report
        .entries
        .iter()
        .find(|e| e.host == HostKind::Cursor)
        .unwrap();
    assert!(cursor.detected);
    assert_eq!(cursor.tier, DeliveryTier::ConfigAndHooks);

    let table = format_matrix_table(&report);
    assert!(table.contains("Claude Code"));
    assert!(table.contains("Detected: 4/7"));
}

#[test]
fn claude_worktree_create_returns_raw_path_and_remove_recycles_clean_slot() {
    let repo = init_temp_git_repo();
    let create_payload = json!({
        "session_id": "sess-1234",
        "cwd": repo.path().to_string_lossy(),
        "name": "feat/auth check"
    })
    .to_string();

    let raw_path = handle_claude_worktree_create(&create_payload).expect("worktree create");
    assert!(!raw_path.contains('\n'), "must be single line: {raw_path:?}");
    assert!(!raw_path.contains('\r'), "must not contain CR: {raw_path:?}");
    assert!(!raw_path.starts_with('{'), "must not be JSON: {raw_path:?}");
    assert!(!raw_path.contains("\x1b["), "must not contain ANSI: {raw_path:?}");
    let ws = Path::new(&raw_path);
    assert!(ws.is_absolute(), "path must be absolute: {raw_path}");
    assert!(ws.is_dir(), "workspace path must exist on disk: {raw_path}");

    let remove_payload = json!({
        "cwd": repo.path().to_string_lossy(),
        "worktree_path": raw_path.replace('\\', "/")
    })
    .to_string();
    let outcome = handle_claude_worktree_remove(&remove_payload).expect("worktree remove clean");
    assert!(outcome.recycled || outcome.removed);
}

#[test]
fn claude_worktree_remove_preserves_dirty_slot_and_returns_conflict() {
    let repo = init_temp_git_repo();
    let create_payload = json!({
        "cwd": repo.path().to_string_lossy(),
        "name": "dirty-slot"
    })
    .to_string();

    let raw_path = handle_claude_worktree_create(&create_payload).expect("worktree create");
    let dirty_file = Path::new(&raw_path).join("uncommitted.txt");
    std::fs::write(&dirty_file, "important edit").expect("write dirty file");

    let remove_payload = json!({
        "cwd": repo.path().to_string_lossy(),
        "worktree_path": raw_path
    })
    .to_string();
    let err = handle_claude_worktree_remove(&remove_payload).expect_err("must reject dirty remove");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(dirty_file.is_file(), "dirty file must be preserved");
    assert_eq!(
        std::fs::read_to_string(&dirty_file).unwrap(),
        "important edit"
    );
}

#[test]
fn subagent_start_emits_empty_when_alone_and_compact_radar_with_peer() {
    let repo = init_temp_git_repo();
    let start_payload = json!({
        "cwd": repo.path().to_string_lossy()
    })
    .to_string();

    let empty = handle_subagent_start(&start_payload).expect("subagent start alone");
    assert_eq!(empty, json!({}));

    let engine = KiteSpaceEngine::open(repo.path()).expect("open engine");
    let peer = engine
        .begin(BeginRequest {
            agent_id: "peer-alpha".to_string(),
            intent: "Refactor auth handler".to_string(),
            role: Some("backend".to_string()),
            base_ref: None,
            target_ref: None,
            scope: Vec::new(),
            strategy: None,
            deps: DepsPolicy::None,
        })
        .expect("begin peer");
    engine
        .claim(
            &peer.tx.tx_id,
            ClaimKind::Path,
            "shared.rs",
            ClaimMode::Write,
            Some("updating hello".to_string()),
            None,
        )
        .expect("claim shared.rs");

    let with_peer = handle_subagent_start(&start_payload).expect("subagent start with peer");
    let ctx = with_peer
        .pointer("/hookSpecificOutput/additionalContext")
        .and_then(Value::as_str)
        .expect("additionalContext must be present");
    assert!(ctx.contains("peer-alpha"));
    assert!(
        ctx.len() / 4 <= 250,
        "radar context exceeded ~250 tokens: len={}",
        ctx.len()
    );
    assert_eq!(
        with_peer
            .pointer("/hookSpecificOutput/hookEventName")
            .and_then(Value::as_str),
        Some("SubagentStart")
    );
}

#[test]
fn post_tool_use_warns_only_on_overlap() {
    let repo = init_temp_git_repo();
    let engine = KiteSpaceEngine::open(repo.path()).expect("open engine");

    let slot_a = engine
        .begin(BeginRequest {
            agent_id: "agent-a".to_string(),
            intent: "Edit shared module".to_string(),
            role: None,
            base_ref: None,
            target_ref: None,
            scope: Vec::new(),
            strategy: None,
            deps: DepsPolicy::None,
        })
        .expect("begin slot a");

    // Outside any slot -> empty.
    let outside = handle_post_tool_use(
        &json!({
            "cwd": repo.path().to_string_lossy(),
            "tool_name": "Edit",
            "tool_input": { "file_path": repo.path().join("README.md").to_string_lossy() }
        })
        .to_string(),
    )
    .expect("post tool use outside");
    assert_eq!(outside, json!({}));

    // Inside slot A with no sibling overlap -> empty.
    let edited_shared = Path::new(&slot_a.workspace_path).join("shared.rs");
    std::fs::write(&edited_shared, "pub fn hello() { let _ = 1; }\n").unwrap();
    let clean = handle_post_tool_use(
        &json!({
            "cwd": slot_a.workspace_path,
            "tool_name": "Edit",
            "tool_input": { "file_path": edited_shared.to_string_lossy() }
        })
        .to_string(),
    )
    .expect("post tool use clean");
    assert_eq!(clean, json!({}));

    // Add sibling slot B claiming shared.rs -> overlap warning!
    let slot_b = engine
        .begin(BeginRequest {
            agent_id: "agent-b".to_string(),
            intent: "Also touching shared".to_string(),
            role: None,
            base_ref: None,
            target_ref: None,
            scope: Vec::new(),
            strategy: None,
            deps: DepsPolicy::None,
        })
        .expect("begin slot b");
    engine
        .claim(
            &slot_b.tx.tx_id,
            ClaimKind::Path,
            "shared.rs",
            ClaimMode::Write,
            None,
            None,
        )
        .expect("claim shared.rs");

    let warned = handle_post_tool_use(
        &json!({
            "cwd": slot_a.workspace_path,
            "tool_name": "Edit",
            "tool_input": { "file_path": edited_shared.to_string_lossy() }
        })
        .to_string(),
    )
    .expect("post tool use overlap");
    let ctx = warned
        .pointer("/hookSpecificOutput/additionalContext")
        .and_then(Value::as_str)
        .expect("warning context expected");
    assert!(ctx.contains("shared.rs"));
    assert!(ctx.contains("agent-b"));
}

#[test]
fn setup_dry_run_preserves_existing_is_idempotent_and_rolls_back_byte_for_byte() {
    let home = TempDir::new().expect("home dir");
    let repo = TempDir::new().expect("repo dir");

    let claude_dir = home.path().join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    let claude_settings = claude_dir.join("settings.json");
    let original_claude = "{\n  \"theme\": \"dark\",\n  \"customFlag\": true\n}\n";
    std::fs::write(&claude_settings, original_claude).unwrap();

    let codex_dir = home.path().join(".codex");
    std::fs::create_dir_all(&codex_dir).unwrap();
    let codex_config = codex_dir.join("config.toml");
    let original_codex = "model = \"o3\"\n\n[mcp_servers.existing]\ncommand = \"other-mcp\"\n";
    std::fs::write(&codex_config, original_codex).unwrap();

    let req = SetupRequest {
        home_dir: home.path().to_path_buf(),
        repo_root: Some(repo.path().to_path_buf()),
        hosts: vec![
            HostKind::ClaudeCode,
            HostKind::Codex,
            HostKind::Cursor,
            HostKind::OpenCode,
            HostKind::ChatGpt,
            HostKind::Antigravity,
        ],
        mode: SetupMode::Full,
        binary: "kite-space".to_string(),
        dry_run: true,
    };

    // 1. Dry-run makes zero writes.
    let dry = run_setup(req.clone()).expect("dry run setup");
    assert!(dry.dry_run);
    assert!(dry.backup_id.is_none());
    assert_eq!(
        std::fs::read_to_string(&claude_settings).unwrap(),
        original_claude
    );
    assert_eq!(
        std::fs::read_to_string(&codex_config).unwrap(),
        original_codex
    );
    assert!(!repo.path().join(".opencode/plugins/kite-space.ts").exists());
    assert!(!home.path().join(".kite-space/backups").exists());

    // 2. Real setup preserves unrelated keys and creates backup.
    let mut live_req = req;
    live_req.dry_run = false;
    let first = run_setup(live_req.clone()).expect("first setup");
    assert!(first.backup_id.is_some());

    let claude_after: Value =
        serde_json::from_str(&std::fs::read_to_string(&claude_settings).unwrap()).unwrap();
    assert_eq!(claude_after.get("theme").and_then(Value::as_str), Some("dark"));
    assert_eq!(
        claude_after.get("customFlag").and_then(Value::as_bool),
        Some(true)
    );
    assert!(claude_after.pointer("/hooks/WorktreeCreate").is_some());
    assert!(claude_after.pointer("/mcpServers/kite-space").is_some());

    let codex_after: toml::Value =
        toml::from_str(&std::fs::read_to_string(&codex_config).unwrap()).unwrap();
    assert_eq!(codex_after.get("model").and_then(toml::Value::as_str), Some("o3"));
    assert!(codex_after
        .get("mcp_servers")
        .and_then(toml::Value::as_table)
        .is_some_and(|t| t.contains_key("existing") && t.contains_key("kite-space")));

    let opencode_plugin = repo.path().join(".opencode/plugins/kite-space.ts");
    let chatgpt_cfg = home.path().join(".kite-space/chatgpt-mcp-config.json");
    let agy_cfg = home.path().join(".gemini/antigravity-cli/mcp_config.json");
    assert!(opencode_plugin.is_file());
    assert!(chatgpt_cfg.is_file());
    assert!(agy_cfg.is_file());

    // 3. Second setup is strictly idempotent.
    let second = run_setup(live_req).expect("second setup");
    assert!(second.backup_id.is_none(), "no backup when nothing changed");
    assert!(second
        .changes
        .iter()
        .all(|c| c.action == SetupActionKind::Unchanged));

    let claude_second: Value =
        serde_json::from_str(&std::fs::read_to_string(&claude_settings).unwrap()).unwrap();
    assert_eq!(
        claude_second
            .pointer("/hooks/WorktreeCreate")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );

    // 4. Rollback restores byte-for-byte original files and removes newly created files.
    let rolled = run_rollback(home.path(), None).expect("rollback");
    assert_eq!(Some(rolled.backup_id), first.backup_id);
    assert_eq!(
        std::fs::read(&claude_settings).unwrap(),
        original_claude.as_bytes()
    );
    assert_eq!(
        std::fs::read(&codex_config).unwrap(),
        original_codex.as_bytes()
    );
    assert!(!opencode_plugin.exists());
    assert!(!chatgpt_cfg.exists());
    assert!(!agy_cfg.exists());
}

#[test]
fn export_plugin_generates_valid_bundles_for_all_hosts() {
    let base = TempDir::new().expect("export base dir");
    for host in HostKind::ALL {
        let out = base.path().join(host.as_str());
        let report = export_plugin(*host, &out, "kite-space").expect("export plugin");
        assert_eq!(report.host, *host);
        assert!(!report.files.is_empty());
        for rel in &report.files {
            let full = out.join(rel);
            assert!(full.is_file(), "expected exported file: {}", full.display());
            if rel.ends_with(".json") {
                let raw = std::fs::read_to_string(&full).unwrap();
                let parsed: Result<Value, _> = serde_json::from_str(&raw);
                assert!(parsed.is_ok(), "invalid JSON in {}: {raw}", full.display());
            } else if rel.ends_with(".toml") {
                let raw = std::fs::read_to_string(&full).unwrap();
                let parsed: Result<toml::Value, _> = toml::from_str(&raw);
                assert!(parsed.is_ok(), "invalid TOML in {}: {raw}", full.display());
            }
        }
    }

    let claude_out = base.path().join(HostKind::ClaudeCode.as_str());
    assert!(claude_out.join(".claude-plugin/plugin.json").is_file());
    assert!(claude_out.join(".claude-plugin/marketplace.json").is_file());
    assert!(claude_out.join("hooks/hooks.json").is_file());
    assert!(claude_out.join("skills/kite-space/SKILL.md").is_file());

    let opencode_out = base.path().join(HostKind::OpenCode.as_str());
    assert!(opencode_out.join("plugins/kite-space.ts").is_file());
    assert!(opencode_out.join("README.md").is_file());
}
