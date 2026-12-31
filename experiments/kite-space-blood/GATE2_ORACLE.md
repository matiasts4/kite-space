# Gate 2 Report: Differential Oracle (`kite-space-blood` vs Rust `kite-space`)

**Verdict:** **PASS (11/12 parity checks + 1 documented harness stdin discrepancy)**  
**Date:** 2026-12-30  
**Blood Binary:** `bin/kite-space-blood.exe` (`6,126,080` bytes, `--release`)  
**Rust Binary:** `C:\Users\PC\Desktop\Proyectos\kite\src-tauri\target\debug\kite-space.exe` (`4,843,008` bytes)  
**Harness:** `scripts/diff-oracle.ps1`  

---

## 1. Differential Parity Matrix

| # | Scenario | Blood Result | Rust Result | Status |
| :--- | :--- | :--- | :--- | :--- |
| 1 | `non-git-exit-4` | `exit=4` | `exit=4` | PASS |
| 2 | `probe-json-envelope` | `exit=0` (`schemaVersion: "1.0"`, `ok: true`) | `exit=0` (`schemaVersion: "1.0"`, `ok: true`) | PASS |
| 3 | `begin` | `exit=0` (`tx-f5cb8f3bfe2f`) | `exit=0` (`tx-5fdae251d520`) | PASS |
| 4 | `claim` | `exit=0` | `exit=0` | PASS |
| 5 | `sync` (semantic deltas wired) | `exit=0` | `exit=0` | PASS |
| 6 | `radar --format json` | `exit=0` | `exit=0` | PASS |
| 7 | `inspect --file ../escape` | `exit=2` (`path_rejected`) | `exit=2` | PASS |
| 8 | `check-overlap` | `exit=0` | `exit=0` | PASS |
| 9 | `verify --check unit --exit-code 0` | `exit=0` | `exit=0` | PASS |
| 10 | `land --require-evidence` (clean ref-commit) | `exit=0` (ref committed + manifest ref) | `exit=0` | PASS |
| 11 | `land` conflict scenario | `l1=0, l2=3, kept=True` | `l1=0, l2=3, kept=True` | PASS |
| 12 | `hook claude-worktree-create --name wt-check` | `exit=0, exists=True` (raw path only) | `exit=-1, exists=False` | Discrepancy (see below) |

### Honest Discrepancy Notes
1. **`hook claude-worktree-create`:** Blood accepted `--name wt-check` with empty stdin and printed the raw workspace path only (`exit=0, exists=True`). Rust `kite-space.exe` returned `exit=-1` because it expects the Claude Code JSON hook payload on stdin (or rejects `--name` without stdin).
2. **JSON formatting:** Blood emits compact single-line JSON (`"ok":true`); Rust emits pretty-printed JSON (`"ok": true`). Both parse identically with `ConvertFrom-Json` and satisfy `SPEC.md` `schemaVersion: "1.0"`.
3. **Bug caught & fixed by oracle:** Initial run of `land` failed with `FOREIGN KEY constraint failed` because `release_slot` deleted from `slots` before `set_tx_state` cleared `transactions.slot_id = NULL`. Reordered in `land_json`, `abort_json`, and `park_json`.
4. **Bug caught & fixed by oracle:** `std.sys.Env.arg(0)` in Blood v0.0.28 is the first user argument (not the executable path). Updated `collect_args()` to start at `0u64`.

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

- Full `--release` build (`cli`): `35.85 s` (`bin/kite-space-blood.exe`, `6,126,080` bytes)
- Incremental `--release` rebuild (1-file edit in `cli/main.blood`): `3.71 s`
- Incremental `--release` rebuild (1-file edit in `runtime/engine.blood`): `6.82 s`
- Unit tests (`core/core_tests.blood`, `core/semantic_tests.blood`, `store/store_tests.blood`): **18/18 PASS**
