# KiteSpace Protocol Specification (`kite-space` v1.0)

**Status:** Stable Open Standard (v1.0, backward-compatible with v0.1)  
**License:** Dual-licensed under MIT OR Apache-2.0  
**Target:** Git >= 2.38, Windows / macOS / Linux (stateless Rust core + CLI + MCP, no mandatory daemon)

KiteSpace defines a 100% Git-compatible open standard for isolated agentic workspaces, progressive cross-agent peer awareness, embedded semantic conflict detection, and atomic transactional landing onto standard Git branches and refs.

---

## 1. Design Invariants & Git Coexistence

1. **Zero Git Lock-In:** Any standard `git` CLI, IDE, GitHub/GitLab server, or CI runner MUST inspect, branch, merge, and push the repository without installing or knowing about `kite-space`.
2. **Stateless Multi-Process Coordination:** No resident daemon is required. Local coordination lives in a single SQLite WAL database anchored to the repository's canonical `<git-common-dir>`, safe across concurrent processes and linked worktrees.
3. **Write Isolation, Progressive Read Awareness:** Concurrent agents never share a mutable working tree and never take hard exclusive file locks (zero deadlocks). Visibility is strictly read-only and progressive (Levels 0, 1, 2); definitive conflict arbitration occurs atomically at `land`.
4. **Main Checkout Sanctity:** By default (`land --mode ref-commit`), provisioning, editing, and landing NEVER mutate the user's checked-out working tree or branch.
5. **Backward Compatibility:** All v0.1 CLI commands, exit codes, JSON envelopes, and SQLite v1 rows remain supported under v1.0 via additive migrations.

---

## 2. Storage Layout & Git Refs Contract

### 2.1 Canonical Discovery
Implementations MUST discover the shared repository identity via:
```sh
git rev-parse --path-format=absolute --git-common-dir
```
All local coordination state MUST be anchored at:
```text
<state_root> = <KITE_SPACE_ROOT> | <git-common-dir>/kite-space/
```
Default directory layout (never tracked by Git):
```text
<git-common-dir>/kite-space/
├── state.db          # SQLite WAL coordination database (schema v2)
├── state.db-wal
├── state.db-shm
├── slots/
│   └── <slot-id>/    # Physical isolated workspaces & Warm Pool slots
└── deps-cache/       # Lockfile fingerprints & read-only hydration cache metadata
```
Placing slots under `<git-common-dir>/kite-space/slots/` (outside the tracked working tree) prevents recursive file-watcher noise and ancestor config inheritance bugs (such as Cargo concatenating array `rustflags` from nested worktrees).

### 2.2 Git Refs Layout (Layer 2)
KiteSpace stores transaction and checkpoint artifacts under private Git refs so `refs/heads/*` stays uncluttered:
- `refs/kite-space/tx/<tx-id>/head` — Snapshot / checkpoint commit capturing the transaction tree (written during `park` and optionally before/at `land`).
- `refs/kite-space/tx/<tx-id>/manifest` — Git blob storing the canonical JSON `TransactionManifest` (`schemaVersion`, `txId`, `slug`, `parentTxId`, `agentId`, `role`, `intent`, `baseSha`, `targetRef`, `claims`, `touchedFiles`, `publicDeltas`, `evidence`, `landedSha`, `createdAt`, `landedAt`).
- Landed commits on `target_ref` are standard Git commits carrying optional trailers (`Kite-Space-Tx: <tx-id>`).

---

## 3. SQLite WAL Coordination Schema (v2)

Connections MUST enable:
- `PRAGMA journal_mode = WAL;`
- `PRAGMA busy_timeout = 5000;`
- `PRAGMA synchronous = NORMAL;`
- `PRAGMA foreign_keys = ON;`

Critical state transitions (slot lease/recycle, claim updates, `park`/`resume`, and the `land` commit-CAS critical section) MUST execute inside `BEGIN IMMEDIATE` transactions.

Schema v2 preserves every v1 column and adds:
- `slots.slot_index` (`INTEGER`): Deterministic index used for per-slot port allocation (`base + slot_index * stride`).
- `transactions.slug` (`TEXT`): Optional human-readable slug for branch/slot naming and lookups.
- `transactions.parent_tx_id` (`TEXT`): Optional parent transaction ID for stacked or arena-derived work.
- `transactions.state` adds `'parked'` to the valid CHECK set alongside `'active'`, `'verifying'`, `'landing'`, `'landed'`, `'aborted'`, `'stale'`.

```sql
CREATE TABLE IF NOT EXISTS schema_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS slots (
    slot_id TEXT PRIMARY KEY,
    slot_index INTEGER NOT NULL DEFAULT 0,
    path TEXT NOT NULL UNIQUE,
    strategy TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('warm', 'leased', 'dirty', 'broken')),
    base_sha TEXT,
    dep_fingerprint TEXT,
    sparse_hash TEXT,
    last_used_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS transactions (
    tx_id TEXT PRIMARY KEY,
    slug TEXT,
    parent_tx_id TEXT,
    slot_id TEXT REFERENCES slots(slot_id),
    agent_id TEXT NOT NULL,
    role TEXT,
    intent TEXT NOT NULL,
    base_sha TEXT NOT NULL,
    target_ref TEXT NOT NULL,
    strategy TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('active', 'verifying', 'parked', 'landing', 'landed', 'aborted', 'stale')),
    touched_files_json TEXT NOT NULL DEFAULT '[]',
    public_deltas_json TEXT NOT NULL DEFAULT '[]',
    evidence_json TEXT NOT NULL DEFAULT '[]',
    landed_sha TEXT,
    heartbeat_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS claims (
    claim_id TEXT PRIMARY KEY,
    tx_id TEXT NOT NULL REFERENCES transactions(tx_id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('path', 'glob', 'symbol')),
    target TEXT NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('write', 'read_dep', 'contract')),
    note TEXT,
    created_at INTEGER NOT NULL,
    expires_at INTEGER
);

CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    tx_id TEXT,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tx_state ON transactions(state);
CREATE INDEX IF NOT EXISTS idx_tx_slug ON transactions(slug);
CREATE INDEX IF NOT EXISTS idx_claims_tx ON claims(tx_id);
CREATE INDEX IF NOT EXISTS idx_claims_target ON claims(target);
```

---

## 4. `.kitespace.toml` Confinement Rules

Repositories may place an optional `.kitespace.toml` at the repository root (see [`.kitespace.example.toml`](.kitespace.example.toml)):
- `[workspace]`: `target_ref`, `strategy`, `deps`, `copy_files`, `scope`.
- `[ports]`: `base` and `stride` for deterministic `base + (slot_index * stride)` port allocation.
- `[verify]`: `require_evidence` and named check commands.
- `[hooks]`: opt-in `post_create`, `pre_land`, `post_land` commands.

Security invariants:
1. All relative paths in `copy_files` and `scope` MUST resolve strictly inside the repository root; absolute paths, `..` traversal, and symlinks escaping the root MUST be rejected.
2. Hooks execute with `cwd` set strictly to the leased slot root and MUST NOT modify the primary checkout or `.git/config`.

---

## 5. Layer 1 — Physical Workspace Engine & Strategy Matrix

`probe` detects OS, volume filesystem, Git version, and package managers, then selects the highest-priority strategy available (overridable via `--strategy`):

| Priority | Strategy | OS / Filesystem | Physical Mechanism | Safe Dependency Hydration |
| :--- | :--- | :--- | :--- | :--- |
| 1 | `cow-reflink` | Windows **ReFS Dev Drive** (`FSCTL_DUPLICATE_EXTENTS_TO_FILE`), macOS **APFS** (`clonefile`), Linux **Btrfs/XFS** (`FICLONE`) | CoW-cloned working files + linked Git worktree metadata | CoW-cloned `node_modules`/`.venv` (local mutations never leak to main repo); normalized shared `CARGO_TARGET_DIR` |
| 2 | `overlayfs` | Linux / WSL2 (unprivileged userns overlayfs or `fuse-overlayfs`) | `lowerdir` (base) + per-slot `upperdir`/`workdir` | Zero-copy inherited dependencies; writes captured in `upperdir`; shared `CARGO_TARGET_DIR` |
| 3 | `warm-pool` | Windows **NTFS**, Linux **ext4** | Recyclable pre-warmed `git worktree --detach` slots + optional `git sparse-checkout --cone` (`--scope`) | Package-manager safe hydration: `pnpm` (`--offline --prefer-offline`), `bun`, `uv` (content-addressed hardlinks); `ro-junction` only when lockfile unchanged under explicit `readonly` policy; shared `CARGO_TARGET_DIR` |
| 4 | `plain-worktree` | Any OS with Git >= 2.38 | Standard `git worktree add --detach` | Shared `CARGO_TARGET_DIR` env hint only |

### Warm Slot Recycling
When a `warm-pool` transaction ends (`land`, `park`, or `abort`), if the slot's lockfile fingerprint still matches the repository and `git reset --hard <head> && git clean -fd` (excluding preserved dependency caches) succeeds, the slot returns to `state = 'warm'` for instant reuse.

---

## 6. Layer 2 — Transactional Lifecycle, Checkpoints & Atomic Landing

1. **Lifecycle:** `active -> verifying -> landing -> landed` (or `parked` / `aborted` / `stale`).
2. **Park / Resume (`park`, `resume`):**
   - `park` snapshots tracked + untracked changes into a checkpoint commit at `refs/kite-space/tx/<tx-id>/head`, transitions state to `'parked'`, and releases the physical slot back to the pool.
   - `resume` leases a fresh slot at `base_sha`, restores the tree from `refs/kite-space/tx/<tx-id>/head`, and transitions state back to `'active'`.
3. **Verification Evidence (`verify`):** Attaches structured records (`check`, `command`, `exitCode`, `digest`, `treeHash`, `verifiedAt`). Policies may enforce `--require-evidence` before `land`.
4. **Landing Modes (`land`):**
   - `ref-commit` *(default)*: Synthesizes a temporary index/tree for the transaction's tracked + untracked changes, performs an **in-memory 3-way merge** via `git merge-tree --write-tree --merge-base=<base_sha> <target_sha> <tx_tree_or_commit>`, creates a standard commit with `git commit-tree`, and updates `target_ref` atomically using CAS `git update-ref <target_ref> <new_commit> <expected_old_sha>`. On conflict, returns exit code `3`, preserves the transaction and slot untouched, and reports conflicting paths.
   - `apply-working-tree`: Applies changes onto the active working tree after preflight `git apply --check --3way`, refusing to overwrite conflicting local edits and preserving the slot on conflict.

---

## 7. Embedded Semantic Deltas & Conflict Detection

`kite-space-semantic` extracts structural symbol deltas using embedded Tree-Sitter grammars during `sync` and `check-overlap`:
- `publicDeltas`: Added, modified, or removed exported/public symbols (functions, types, traits, structs, interfaces, constants) per transaction.
- `symbolConflicts`: Collisions where two sibling transactions modify or break the signature of the same public symbol, or where one transaction modifies a `contract` symbol referenced by another's `read_dep` claim.
- Zero external language servers or LLM calls are required; results serialize directly into the v1.0 JSON envelope.

---

## 8. Peer Awareness Protocol (Levels 0, 1, 2)

1. **Level 0 — Ambient Radar (`radar`, target 150-300 tokens):**
   - Deterministic list sorted by `tx_id` of sibling `active`/`verifying` transactions: `tx_id`, `slug`, `agent_id`/`role`, truncated `intent` (<= 80 chars), active `claims`, `touched_count` + top paths, `public_deltas`, and `overlap_warning`.
   - Supports `--since-seq <N>` for incremental polling and `--max-tokens <N>` hard budgeting to protect LLM KV-cache prefixes.
2. **Level 1 — Compressed Peer Inspection (`inspect`, on-demand read-only):**
   - `--summary`: diffstat + bounded hunk preview (`--max-bytes`).
   - `--diff`: bounded unified diff (`--max-bytes`).
   - `--file <rel-path> [--lines A-B]`: strictly read-only file slice from a peer's slot. Implementations MUST reject absolute paths, `..` traversal, symlink escapes outside the slot root, and `.git` metadata paths.
3. **Level 2 — Pre-Write / Pre-Land Overlap Guard (`check-overlap`):**
   - Computes `pathOverlaps`, `contractOverlaps`, `symbolConflicts`, and `baseDrift`.
   - Emits severity `none | advisory | conflict_likely`. Never blocks local writes; advisory during edits, conflict-guarded at `land`.

---

## 9. Compact 6-Tool MCP & HTTP Security Contract

`kite-space-mcp` exposes a minimal 6-tool surface over **stdio** (local desktop clients) and **authenticated localhost HTTP** (web connectors):
1. `space_up` — Provision or resume an isolated workspace transaction.
2. `space_radar` — Bounded Level 0 peer awareness snapshot.
3. `space_inspect` — Read-only Level 1 peer summary, diff, or file slice.
4. `space_check_overlap` — Level 2 path, contract, and semantic symbol conflict check.
5. `space_park` — Checkpoint and release an idle slot.
6. `space_land` — Verify and atomically land a transaction.

HTTP transport security requirements:
- Bind strictly to loopback (`127.0.0.1` / `::1`) by default.
- Require a bearer authentication token on every request.
- Validate `Origin` / `Host` headers to prevent DNS rebinding and cross-site request forgery.
- Enforce strict JSON body size limits and repository root confinement on every tool call.

---

## 10. Claude Code `WorktreeCreate` Strict-Stdout Hook Contract

When invoked via `kite-space hook claude-worktree-create`:
- Diagnostics, progress logs, and warnings MUST be written exclusively to `stderr`.
- `stdout` MUST contain ONLY the canonical absolute path of the newly provisioned workspace directory (single line, no JSON wrapper, no ANSI codes) on exit code `0`.
- On failure, exit non-zero and emit the reason on `stderr`.

---

## 11. CLI & JSON Contract

All commands accept `--repo <path>` (defaults to current working directory) and `--json`.

### Envelope
Success:
```json
{ "schemaVersion": "1.0", "ok": true, "command": "probe", "data": {} }
```
Error:
```json
{ "schemaVersion": "1.0", "ok": false, "error": { "code": "overlap_conflict", "message": "...", "details": {} } }
```

### Exit Codes
| Code | Meaning |
| :--- | :--- |
| `0` | Success |
| `1` | Internal / IO / Git execution error |
| `2` | Invalid arguments or schema validation failure |
| `3` | Merge or overlap conflict (transaction & slot preserved) |
| `4` | Unsupported repository or environment (e.g., not a Git repo) |

### Command Reference (v1.0)
- `kite-space probe [--json]`
- `kite-space matrix [--json]`
- `kite-space setup [--host <name>...] [--mode optimal|hooks|mcp|full] [--dry-run] [--json]`
- `kite-space rollback [--id <backup-id>] [--json]`
- `kite-space export-plugin --host <name> --out <dir> [--json]`
- `kite-space up "<intent>" [--slug <name>] [--from <ref|tx:<slug>>] [--target <ref>] [--scope <dir>...] [--strategy auto|cow|overlay|warm-pool|plain] [--deps auto|readonly|none] [--json]`
- `kite-space ls [--all] [--json]`
- `kite-space diff [tx-or-slug] [--json]`
- `kite-space shell [tx-or-slug] [--print-env]`
- `kite-space run "<intent>" [--slug <name>] -- <cmd...>`
- `kite-space park [tx-or-slug] [--json]`
- `kite-space resume <tx-or-slug> [--json]`
- `kite-space rebase [tx-or-slug] [--onto <ref>] [--json]`
- `kite-space doctor [--json]`
- `kite-space pr <number> [--remote <name>] [--json]`
- `kite-space ui [--once]`
- `kite-space arena "<intent>" --run "<cmd1>" --run "<cmd2>" [--verify] [--json]`
- `kite-space compare <tx1> <tx2>... [--json]`
- `kite-space mcp [--tools core|full] [--allow-repo <path>...]`
- `kite-space serve --http [--bind 127.0.0.1:7842] [--token <tok>] --allow-repo <path>...`
- `kite-space begin --agent <id> --intent <text> [--role <role>] [--base <ref>] [--target <ref>] [--scope <dir>...] [--strategy auto|cow|overlay|warm-pool|plain] [--deps auto|readonly|none] [--json]`
- `kite-space claim <tx-id> (--path <p> | --glob <g> | --symbol <s>) [--mode write|read_dep|contract] [--note <text>] [--json]`
- `kite-space unclaim <tx-id> --claim-id <id> [--json]`
- `kite-space sync [tx-or-slug] [--delta <sig>...] [--json]`
- `kite-space radar [--exclude <tx-id>] [--since-seq <N>] [--format compact|json] [--max-tokens 250]`
- `kite-space inspect <tx-id> (--summary | --diff | --file <rel-path> [--lines A-B]) [--max-bytes 16384] [--json]`
- `kite-space check-overlap [tx-or-slug] [--paths <p>...] [--pre-land] [--json]`
- `kite-space verify [tx-or-slug] (--check <name> --exit-code <N> [--cmd <str>] [--digest <hash>] | --run [check-name]) [--json]`
- `kite-space land [tx-or-slug] [--target <ref>] [--mode ref-commit|apply-working-tree] [--message <msg>] [--require-evidence] [--dry-run] [--keep-slot] [--stack] [--json]`
- `kite-space abort <tx-id> [--discard-dirty] [--json]`
- `kite-space pool <status | warm --count <N> | prune [--stale-secs <N>]> [--json]`
- `kite-space hook <claude-worktree-create | claude-worktree-remove | subagent-start | post-tool-use>`
