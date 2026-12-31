# KiteSpace (`kite-space`)

Git-compatible open standard, zero-daemon Rust engine, and compact MCP server for **isolated agentic workspaces**, **progressive cross-agent peer awareness**, **embedded semantic conflict detection**, and **atomic transactional landing**.

- **100% Git-Compatible:** Standard `git`, IDEs, GitHub/GitLab, and CI work out of the box with zero custom server or daemon.
- **Fast Physical Isolation (Layer 1):** Automatically picks CoW Reflinks (ReFS Dev Drive / APFS / Btrfs / XFS) -> OverlayFS (Linux/WSL2) -> Warm Slot Pool + `sparse-checkout` + safe dependency hydration (NTFS / ext4) -> plain Git worktrees.
- **Transactional Landing (Layer 2):** In-memory 3-way `git merge-tree --write-tree` + CAS `git update-ref` commits directly to target refs without touching the user's primary working tree.
- **Peer Awareness (Levels 0-2):** Compact Ambient Radar (~150-300 tokens), bounded read-only Peer Inspection, and Pre-Write/Pre-Land Overlap Guard with embedded Tree-Sitter semantic deltas/conflicts backed by SQLite WAL anchored to `<git-common-dir>`.

See [SPEC.md](SPEC.md) for the normative v1.0 specification, [schemas/](schemas/) for JSON Schemas, and [docs/harnesses/](docs/harnesses/) for host-specific guides.

---

## Install

### 1-Line Standalone Binary (SHA-256 Verified)

**macOS & Linux:**
```sh
curl -fsSL https://raw.githubusercontent.com/matiasts4/kite-space/main/install.sh | sh
```

**Windows (PowerShell):**
```powershell
irm https://raw.githubusercontent.com/matiasts4/kite-space/main/install.ps1 | iex
```

### Package Managers & Plugins

**npm:**
```sh
npm install -g @kite-code/space
```

**Homebrew:**
```sh
brew install matiasts4/tap/kite-space
```

**Cargo (from source):**
```sh
cargo install --git https://github.com/matiasts4/kite-space.git kite-space-cli
```

**Claude Code Plugin Marketplace:**
```text
/plugin marketplace add matiasts4/kite-space
/plugin install kite-space@kite-space
```

---

## 60-Second Quickstart

```sh
# 1. Inspect available coding hosts and repository capabilities
kite-space matrix
kite-space setup

# 2. Provision an isolated workspace and start a transaction
kite-space up "Refactor auth parser" --slug auth-parser --json

# 3. Check sibling agents (Level 0 Radar, ~150-300 tokens)
kite-space radar --exclude auth-parser --format compact

# 4. Park idle work to a checkpoint ref and resume later
kite-space park auth-parser --json
kite-space resume auth-parser --json

# 5. Check overlaps (paths + semantic symbols) and land atomically
kite-space check-overlap auth-parser --pre-land --json
kite-space land auth-parser --require-evidence --message "feat(auth): refactor parser" --json

# 6. Spawn competing implementations from the same base commit and compare
kite-space arena "Optimize cache lookup" --run "cargo test" --run "cargo test --release" --json
kite-space compare <tx-a> <tx-b>
```

---

## Host-Optimal Delivery Matrix

| Host | Delivery Mechanism | Guide |
| :--- | :--- | :--- |
| **Claude Code** | Root Plugin Marketplace (`WorktreeCreate`, `WorktreeRemove`, `SubagentStart`, `PostToolUse`) + skill | [claude-code.md](docs/harnesses/claude-code.md) |
| **Cursor** | `worktrees.json` + CLI rules over shared SQLite WAL store | [cursor.md](docs/harnesses/cursor.md) |
| **Codex CLI** | Warm Slot Pool + `CARGO_TARGET_DIR` sharing + atomic `land` | [codex.md](docs/harnesses/codex.md) |
| **ChatGPT Desktop / Web** | Compact 6-tool stdio MCP (Desktop) + authenticated localhost HTTP connector (Web) | [chatgpt.md](docs/harnesses/chatgpt.md) |
| **OpenCode / Antigravity** | CLI `--json` envelope + compact stdio MCP server | [SPEC.md](SPEC.md) |
| **CI / Headless** | Stateless execution + deterministic exit codes (`0\|1\|2\|3\|4`) | [ci.md](docs/harnesses/ci.md) |

---

## Comparison

| Capability | `kite-space` | Raw `git worktree` | Vendor Worktrees | Jujutsu / Graphite |
| :--- | :--- | :--- | :--- | :--- |
| Standard Git compatible (zero lock-in) | Yes | Yes | Usually | Partial (JJ requires bridge) |
| No daemon required | Yes (SQLite WAL) | Yes | Host-dependent | Yes |
| CoW Reflink / OverlayFS / Warm Pool auto-selection | Yes | No | No | No |
| In-memory 3-way `land` without touching main checkout | Yes | No | Rarely | Different model |
| Cross-agent peer radar & read-only inspection | Yes (Levels 0-2) | No | Host-isolated | No |
| Embedded Tree-Sitter semantic conflict detection | Yes | No | No | No |
| Park/resume via private checkpoint refs | Yes | Manual stash/branch | Host-dependent | Native |
| Multi-host hooks + compact 6-tool MCP | Yes | No | Single-vendor | No |

---

## Use Cases

1. **Parallel Subagent Swarms:** Run multiple coding agents on the same repository simultaneously with zero working-tree collisions.
2. **Competing Arena Runs:** Spawn two or more agents from the exact same `base_sha`, verify both, inspect diffs, and land only the winner.
3. **Zero-Interference Main Checkout:** Let background agents edit, test, and commit to an integration branch while your primary editor branch stays clean.
4. **Early Semantic Conflict Detection:** Catch exported API/signature drift between sibling agents before either agent hits merge time.
5. **Fast Monorepo Isolation:** Use CoW reflinks on Dev Drive/APFS/Btrfs or sparse warm slots on NTFS/ext4 instead of cloning full repositories.
6. **Park & Resume Workflows:** Snapshot blocked work to `refs/kite-space/tx/<tx-id>/head`, release the slot back to the pool, and rehydrate later.
7. **Deterministic CI Shards:** Execute matrix codemods or automated fixes in parallel and land verified shards onto one reviewable branch.
8. **Cross-Host Coordination:** Let Claude Code, Cursor, Codex, and MCP clients share one `<git-common-dir>/kite-space/state.db` awareness ledger.

---

## Configuration (`.kitespace.toml`)

Copy [`.kitespace.example.toml`](.kitespace.example.toml) to `.kitespace.toml` in your repository root to configure default target refs, isolation strategy, dependency hydration, deterministic per-slot port offsets (`base + slot_index * stride`), verification policies, and confined lifecycle hooks.

## Semantic Conflict Detection

`kite-space-semantic` embeds Tree-Sitter parsers to extract public symbol deltas (`publicDeltas`) and detect cross-agent contract/signature collisions (`symbolConflicts`) without external services or LLM calls.

## Security Model

- **Path Confinement:** Every `.kitespace.toml` path, `inspect --file` target, and hook execution is strictly confined inside the repository or slot root. Absolute paths, `..` traversal, symlink escapes, and `.git` metadata mutations are rejected.
- **Read-Only Peer Access:** Agents never write to sibling slots.
- **Authenticated Local HTTP MCP:** The localhost HTTP connector binds to loopback only and enforces authentication tokens and strict origin checks.
- **Checksum Verification:** All release installers and npm wrappers verify SHA-256 checksums before extracting binaries.

## Workspace Crates

- `crates/kite-space-core`: Zero-daemon Rust library (`rusqlite` + `git` + OS filesystem primitives).
- `crates/kite-space-semantic`: Embedded Tree-Sitter semantic delta and conflict analyzer.
- `crates/kite-space-hosts`: Host matrix detection, setup, hook adapters, and exports.
- `crates/kite-space-mcp`: Compact 6-tool MCP server (stdio + authenticated localhost HTTP).
- `crates/kite-space-cli`: Standalone `kite-space` CLI binary with deterministic `--json` envelope and exit codes (`0|1|2|3|4`).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
