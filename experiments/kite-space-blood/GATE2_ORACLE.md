# Gate 2 Report: Differential Oracle (`kite-space-blood` vs Rust `kite-space`)

**Verdict:** **PASS (12/12 parity checks)**  
**Date:** 2026-12-30  
**Blood Binary:** `bin/kite-space-blood.exe` (`6,129,664` bytes / ~5.85 MB, `--release`)  
**Rust Binary:** `C:\Users\PC\Desktop\Proyectos\kite\src-tauri\target\release\kite-space.exe` (`9,350,144` bytes / ~8.92 MB, `--release`)  
**Size Comparison:** Blood release binary is **34.4% smaller** than Rust release binary.  
**Harness:** `scripts/diff-oracle.ps1`  

---

## 1. Differential Parity Matrix (12/12 PASS)

| # | Scenario | Blood Result | Rust Result | Status |
| :--- | :--- | :--- | :--- | :--- |
| 1 | `non-git-exit-4` | `exit=4` | `exit=4` | PASS |
| 2 | `probe-json-envelope` | `exit=0` (`schemaVersion: "1.0"`, `ok: true`) | `exit=0` (`schemaVersion: "1.0"`, `ok: true`) | PASS |
| 3 | `begin` | `exit=0` (`tx-562b6ce11c62`) | `exit=0` (`tx-7d998fc0a4ed`) | PASS |
| 4 | `claim` | `exit=0` | `exit=0` | PASS |
| 5 | `sync` (semantic deltas wired) | `exit=0` | `exit=0` | PASS |
| 6 | `radar --format json` | `exit=0` | `exit=0` | PASS |
| 7 | `inspect --file ../escape` | `exit=2` (`path_rejected`) | `exit=2` | PASS |
| 8 | `check-overlap` | `exit=0` | `exit=0` | PASS |
| 9 | `verify --check unit --exit-code 0` | `exit=0` | `exit=0` | PASS |
| 10 | `land --require-evidence` (clean ref-commit) | `exit=0` (ref committed + manifest ref) | `exit=0` | PASS |
| 11 | `land` conflict scenario | `l1=0, l2=3, kept=True` | `l1=0, l2=3, kept=True` | PASS |
| 12 | `hook claude-worktree-create` (stdin JSON `{ "cwd", "name" }`) | `exit=0, exists=True` (raw path only) | `exit=0, exists=True` (raw path only) | PASS |

### Bugs Caught & Fixed by Gate 2 Oracle
1. **`std.sys.Env.arg(0)` indexing:** In Blood v0.0.28, `arg(0)` is the first user argument (not the executable path). Updated `collect_args()` in `cli/main.blood` to start at `0u64`.
2. **SQLite FK ordering on closeout:** Initial `land` run hit `FOREIGN KEY constraint failed` because `release_slot` deleted from `slots` before `set_tx_state` cleared `transactions.slot_id = NULL`. Reordered in `land_json`, `abort_json`, and `park_json`.
3. **Claude Code `WorktreeCreate` stdin hook parity:** Updated `cli/main.blood` `hook claude-worktree-create` to parse `{ "cwd", "name" }` from stdin JSON and output ONLY the raw workspace directory path, and updated `scripts/diff-oracle.ps1` `Invoke-Cli` to redirect and close stdin cleanly before reading stdout.

---

## 2. In-Process CPU Benchmark (`bench-cpu --iters 200`)

Measured on `bin/kite-space-blood.exe` (`--release`, checksum `733090` dead-code prevented):

| Hot Path | Total (200 iters) | Per-Iteration |
| :--- | ---: | ---: |
| 50-peer Radar formatting | `1,986,200 ns` | `~9.9 µs` |
| 200-file Overlap guard | `13,648,500 ns` | `~68.2 µs` |
| 500-line Semantic diff+conflict scan | `32,391,700 ns` | `~162.0 µs` |
| JSON envelope + MCP JSON-RPC dispatch | `201,600 ns` | `~1.01 µs` |

---

## 3. Build & Test Timings

- Full `--release` build (`cli`): `35.85 s` (`bin/kite-space-blood.exe`)
- Incremental `--release` rebuild (`cli/main.blood` after stdin hook update): `31.12 s` (prior 1-line edit: `3.71 s`)
- Unit tests (`core/core_tests.blood`, `core/semantic_tests.blood`, `store/store_tests.blood`): **18/18 PASS**
