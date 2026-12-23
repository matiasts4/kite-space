# KiteSpace Protocol Specification (`kite-space` v0.1)

**Status:** Draft Open Standard (v0.1)  
**License:** Dual-licensed under MIT OR Apache-2.0  
**Target:** Git >= 2.38, Windows / macOS / Linux (stateless Rust core + CLI, no mandatory daemon)

KiteSpace defines a 100% Git-compatible open standard for isolated agentic workspaces, progressive cross-agent peer awareness, and atomic transactional landing onto standard Git branches and refs.

---

## 1. Design Invariants & Git Coexistence

1. **Zero Git Lock-In:** Any standard `git` CLI, IDE, GitHub/GitLab server, or CI runner MUST inspect, branch, merge, and push the repository without installing or knowing about `kite-space`.
2. **Stateless Multi-Process Coordination:** No resident daemon is required. Local coordination lives in a single SQLite WAL database anchored to the repository's canonical `<git-common-dir>`, safe across concurrent processes and linked worktrees.
3. **Write Isolation, Progressive Read Awareness:** Concurrent agents never share a mutable working tree and never take hard exclusive file locks (zero deadlocks). Visibility is strictly read-only and progressive (Levels 0, 1, 2); definitive conflict arbitration occurs atomically at `land`.
4. **Main Checkout Sanctity:** By default (`land --mode ref-commit`), provisioning, editing, and landing NEVER mutate the user's checked-out working tree or branch.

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
├── state.db          # SQLite WAL coordination database
├── state.db-wal
├── state.db-shm
├── slots/
│   └── <slot-id>/    # Physical isolated workspaces & Warm Pool slots
└── deps-cache/       # Lockfile fingerprints & read-only hydration cache metadata
```
Placing slots under `<git-common-dir>/kite-space/slots/` (outside the tracked working tree) prevents recursive file-watcher noise and ancestor config inheritance bugs (such as Cargo concatenating array `rustflags` from nested worktrees).

### 2.2 Git Refs Layout (Layer 2)
KiteSpace stores transaction artifacts under private Git refs so `refs/heads/*` stays uncluttered:
- `refs/kite-space/tx/<tx-id>/head` — Optional snapshot commit capturing the transaction tree before/at landing.
- `refs/kite-space/tx/<tx-id>/manifest` — Git blob storing the canonical JSON `TransactionManifest` (`schemaVersion`, `txId`, `agentId`, `role`, `intent`, `baseSha`, `targetRef`, `claims`, `touchedFiles`, `publicDeltas`, `evidence`, `landedSha`, `createdAt`, `landedAt`).
- Landed commits on `target_ref` are standard Git commits carrying optional trailers (`Kite-Space-Tx: <tx-id>`).

---

## 3. SQLite WAL Coordination Schema (v1)

Connections MUST enable:
- `PRAGMA journal_mode = WAL;`
- `PRAGMA busy_timeout = 5000;`
- `PRAGMA synchronous = NORMAL;`
- `PRAGMA foreign_keys = ON;`

Critical state transitions (slot lease/recycle, claim updates, and the `land` commit-CAS critical section) MUST execute inside `BEGIN IMMEDIATE` transactions.

```sql
CREATE TABLE IF NOT EXISTS schema_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS slots (
    slot_id TEXT PRIMARY KEY,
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
CREATE INDEX IF NOT EXISTS idx_claims_tx ON claims(tx_id);
CREATE INDEX IF NOT EXISTS idx_claims_target ON claims(target);
```

---

## 4. Layer 1 — Physical Workspace Engine & Strategy Matrix

`probe` detects OS, volume filesystem, Git version, and package managers, then selects the highest-priority strategy available (overridable via `--strategy`):

| Priority | Strategy | OS / Filesystem | Physical Mechanism | Safe Dependency Hydration |
| :--- | :--- | :--- | :--- | :--- |
| 1 | `cow-reflink` | Windows **ReFS Dev Drive** (`FSCTL_DUPLICATE_EXTENTS_TO_FILE`), macOS **APFS** (`clonefile`), Linux **Btrfs/XFS** (`FICLONE`) | CoW-cloned working files + linked Git worktree metadata | CoW-cloned `node_modules`/`.venv` (local mutations never leak to main repo); normalized shared `CARGO_TARGET_DIR` |
| 2 | `overlayfs` | Linux / WSL2 (unprivileged userns overlayfs or `fuse-overlayfs`) | `lowerdir` (base) + per-slot `upperdir`/`workdir` | Zero-copy inherited dependencies; writes captured in `upperdir`; shared `CARGO_TARGET_DIR` |
| 3 | `warm-pool` | Windows **NTFS**, Linux **ext4** | Recyclable pre-warmed `git worktree --detach` slots + optional `git sparse-checkout --cone` (`--scope`) | Package-manager safe hydration: `pnpm` (`--offline --prefer-offline`), `bun`, `uv` (content-addressed hardlinks); `ro-junction` only when lockfile unchanged under explicit `readonly` policy; shared `CARGO_TARGET_DIR` |
| 4 | `plain-worktree` | Any OS with Git >= 2.38 | Standard `git worktree add --detach` | Shared `CARGO_TARGET_DIR` env hint only |

### Warm Slot Recycling
When a `warm-pool` transaction ends (`land` or `abort`), if the slot's lockfile fingerprint still matches the repository and `git reset --hard <head> && git clean -fd` (excluding preserved dependency caches) succeeds, the slot returns to `state = 'warm'` for instant reuse by the next agent.

---

## 5. Layer 2 — Transactional Lifecycle & Atomic Landing

1. **Lifecycle:** `active -> verifying -> landing -> landed` (or `aborted` / `stale`).
2. **Verification Evidence (`verify`):** Attaches structured records (`check`, `command`, `exitCode`, `digest`, `treeHash`, `verifiedAt`). Policies may enforce `--require-evidence` before `land`.
3. **Landing Modes (`land`):**
   - `ref-commit` *(default)*: Synthesizes a temporary index/tree for the transaction's tracked + untracked changes, performs an **in-memory 3-way merge** via `git merge-tree --write-tree --merge-base=<base_sha> <target_sha> <tx_tree_or_commit>`, creates a standard commit with `git commit-tree`, and updates `target_ref` atomically using CAS `git update-ref <target_ref> <new_commit> <expected_old_sha>`. On conflict, returns exit code `3`, preserves the transaction and slot untouched, and reports conflicting paths.
   - `apply-working-tree`: Applies changes onto the active working tree after preflight `git apply --check --3way`, refusing to overwrite conflicting local edits and preserving the slot on conflict.
4. **Semantic Hook (V1->V2):** `publicDeltas` and `symbolConflicts` are first-class fields in V1 JSON responses so AST/symbol analyzers can plug in during V2 with zero schema breakage.

---

## 6. Peer Awareness Protocol (Levels 0, 1, 2)

1. **Level 0 — Ambient Radar (`radar`, target 150-300 tokens):**
   - Deterministic list sorted by `tx_id` of sibling `active`/`verifying` transactions: `tx_id`, `agent_id`/`role`, truncated `intent` (<= 80 chars), active `claims`, `touched_count` + top paths, `public_deltas`, and `overlap_warning`.
   - Supports `--since-seq <N>` for incremental polling and `--max-tokens <N>` hard budgeting to protect LLM KV-cache prefixes.
2. **Level 1 — Compressed Peer Inspection (`inspect`, on-demand read-only):**
   - `--summary`: diffstat + bounded hunk preview (`--max-bytes`).
   - `--diff`: bounded unified diff (`--max-bytes`).
   - `--file <rel-path> [--lines A-B]`: strictly read-only file slice from a peer's slot. Implementations MUST reject absolute paths, `..` traversal, symlink escapes outside the slot root, and `.git` metadata paths.
3. **Level 2 — Pre-Write / Pre-Land Overlap Guard (`check-overlap`):**
   - Computes `pathOverlaps` (peer claims or touched files matching target paths/globs), `contractOverlaps` (peer `contract` claims or `publicDeltas` matching this transaction's `read_dep` claims), and `baseDrift` (files modified on `target_ref` since `base_sha` overlapping this transaction).
   - Emits severity `none | advisory | conflict_likely`. Never blocks local writes; advisory during edits, conflict-guarded at `land`.

---

## 7. CLI & JSON Contract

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

### Command Reference (V1)
- `kite-space probe [--json]`
- `kite-space begin --agent <id> --intent <text> [--role <role>] [--base <ref>] [--target <ref>] [--scope <dir>...] [--strategy auto|cow|overlay|warm-pool|plain] [--deps auto|readonly|none] [--json]`
- `kite-space claim <tx-id> (--path <p> | --glob <g> | --symbol <s>) [--mode write|read_dep|contract] [--note <text>] [--json]`
- `kite-space unclaim <tx-id> --claim-id <id> [--json]`
- `kite-space sync <tx-id> [--delta <sig>...] [--json]`
- `kite-space radar [--exclude <tx-id>] [--since-seq <N>] [--format compact|json] [--max-tokens 250]`
- `kite-space inspect <tx-id> (--summary | --diff | --file <rel-path> [--lines A-B]) [--max-bytes 16384] [--json]`
- `kite-space check-overlap <tx-id> [--paths <p>...] [--pre-land] [--json]`
- `kite-space verify <tx-id> --check <name> --exit-code <N> [--cmd <str>] [--digest <hash>] [--json]`
- `kite-space land <tx-id> [--target <ref>] [--mode ref-commit|apply-working-tree] [--message <msg>] [--require-evidence] [--dry-run] [--keep-slot] [--json]`
- `kite-space abort <tx-id> [--discard-dirty] [--json]`
- `kite-space pool <status | warm --count <N> | prune [--stale-secs <N>]> [--json]`
