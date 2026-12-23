# KiteSpace (`kite-space`)

Open standard, Rust core library, and stateless CLI for **isolated agentic workspaces**, **progressive cross-agent peer awareness**, and **atomic transactional landing** on top of standard Git repositories.

- **100% Git-Compatible:** Zero custom server or daemon. Works with plain `git`, GitHub/GitLab, and CI.
- **Fast Physical Isolation (Layer 1):** Automatically picks CoW Reflinks (ReFS Dev Drive / APFS / Btrfs / XFS) -> OverlayFS (Linux/WSL2) -> Warm Slot Pool + `sparse-checkout` + safe dependency hydration (NTFS / ext4) -> plain Git worktrees.
- **Transactional Landing (Layer 2):** In-memory 3-way `git merge-tree --write-tree` + CAS `git update-ref` commits directly to target refs without touching the user's working tree, plus `apply-working-tree` mode for interactive workflows.
- **Peer Awareness (Levels 0-2):** Compact Ambient Radar (~150-300 tokens), bounded read-only Peer Inspection, and Pre-Write/Pre-Land Overlap Guard backed by SQLite WAL anchored to `<git-common-dir>`.

See [SPEC.md](SPEC.md) for the normative v0.1 specification, [schemas/](schemas/) for JSON Schemas, and [docs/harnesses/](docs/harnesses/) for Claude Code, Codex, Cursor, and CI usage.

## Quickstart

```sh
# 1. Inspect repo capabilities & initialize local WAL store
kite-space probe --json

# 2. Start an isolated transaction
kite-space begin --agent hunter-1 --intent "Refactor auth parser" --json

# 3. Declare soft claims & inspect parallel peers (Level 0 Radar)
kite-space claim <tx-id> --path src/auth.rs --mode write --json
kite-space radar --exclude <tx-id> --format compact

# 4. Sync touched files, check overlaps, attach verification, and land atomically
kite-space sync <tx-id> --json
kite-space check-overlap <tx-id> --pre-land --json
kite-space verify <tx-id> --check unit-tests --exit-code 0 --cmd "cargo test" --json
kite-space land <tx-id> --message "feat(auth): refactor parser" --json
```

## Workspace Crates

- `crates/kite-space-core`: Zero-daemon Rust library (`rusqlite` + `git` + OS filesystem primitives).
- `crates/kite-space-cli`: Standalone `kite-space` CLI binary with deterministic `--json` envelope and exit codes (`0|1|2|3|4`).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
