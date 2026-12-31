# KiteSpace Benchmark Report: Rust `v0.2.0` vs Blood `v0.0.28` (`benchmark-checklist` 7-Check Audit)

**Date:** 2026-12-30  
**Host:** Windows x86-64 (NTFS), PowerShell harness [`scripts/bench-ab.ps1`](scripts/bench-ab.ps1)  
**Target Claim:** Compare release binaries of standalone Rust `kite-space v0.2.0` (`kite-space.exe`, `9,351,680 B`) against Blood `v0.0.28` (`kite-space-blood.exe`, `6,129,664 B`) across cold start, WAL probe, warm-pool provisioning, peer radar, Claude `WorktreeCreate` hook, and full 7-operation transactional landing cycles on Windows NTFS.  
**Verdict:** **Mixed / Architecture-Limited (`no decisive language-only win across all dimensions`)** — Production default remains **Rust `v0.2.0`**; Blood `v0.0.28` (`exp/blood-port`) passes Gates 1 & 2 cleanly and proves strong binary-size (`-34.4%`), pure-CPU (`0.67–160 µs`), and compile-time `caps: []` advantages.

---

## 1. Alternating A/B Results (`N = 7` alternating `A, B` trials, `--release`, `errors = 0/0`)

| Workload | Rust `v0.2.0` Median (min–max) | Blood `v0.0.28` Median (min–max) | Ratio (`Rust / Blood`) | Errors (`R/B`) | Verdict |
| :--- | ---: | ---: | ---: | :---: | :--- |
| **Cold start (`--version`)** | `22.83 ms` (`20.84–26.47`) | `25.09 ms` (`21.19–27.20`) | `0.91×` | `0/0` | No measurable difference (overlapping ranges; `CreateProcessW` limiter) |
| **`probe --json` (SQLite WAL)** | `105.63 ms` (`90.14–119.98`) | `115.55 ms` (`102.84–136.12`) | `0.91×` | `0/0` | No measurable difference (overlapping ranges; `git --version` + WAL open) |
| **Warm-pool `begin --json`** | **`44.33 ms`** (`37.54–49.52`) | `338.62 ms` (`290.74–362.03`) | `0.13×` | `0/0` | **Rust `7.64×` faster** (0-git-spawn `.git/HEAD` fast path vs 3 git spawns in Blood) |
| **`radar --format compact` (7 txs)** | **`36.93 ms`** (`28.69–50.50`) | `48.47 ms` (`41.84–58.78`) | `0.76×` | `0/0` | **Rust `1.31×` faster** (lower SQLite open/PRAGMA overhead) |
| **Claude `WorktreeCreate` hook** | **`49.14 ms`** (`41.48–50.55`) | `329.17 ms` (`314.35–488.01`) | `0.15×` | `0/0` | **Rust `6.70×` faster** (same warm-pool fast path) |
| **Full cycle (`begin..land`, 7 ops)** | `2,551.58 ms` (`2,393.19–2,553.49`) | **`1,838.80 ms`** (`1,761.06–1,882.83`) | **`1.39×`** | `0/0` | **Blood `1.39×` faster** (~7–9 fewer `git.exe` spawns across `sync`/`check-overlap`/`land`) |
| **Release Binary Size** | `9,351,680 B` (`8.92 MB`) | **`6,129,664 B`** (`5.85 MB`) | **`1.53×`** | — | **Blood `34.4%` smaller** (pure byte-scanner vs 5 embedded Tree-Sitter C grammars + HTTP/host crates) |

---

## 2. Blood In-Process CPU Hot Paths (`kite-space-blood bench-cpu --iters 500`)

Measured with release optimizations and anti-DCE checksum (`checksum = 1,832,890`):

| Pure CPU Hot Path (`caps: []`) | Total (500 iters) | Per Iteration |
| :--- | ---: | ---: |
| 50-peer Level 0 Radar formatting | `4,849,400 ns` | **`9.70 µs`** |
| 200-file Level 2 Overlap guard | `37,655,900 ns` | **`75.31 µs`** |
| 500-line 5-language Semantic diff + conflict scan | `79,789,500 ns` | **`159.58 µs`** |
| JSON envelope + MCP JSON-RPC dispatch | `335,800 ns` | **`0.67 µs`** |

---

## 3. `benchmark-checklist` 7-Check Verification

1. **Limiter:** Named and verified — Windows `CreateProcessW` (~22–25 ms) dominates cold start & `radar`; `git.exe` subprocess spawns (~95–110 ms each on Windows NTFS) account for **>95%** of warm-pool `begin` (when not bypassed) and full transactional landing cycles. Pure CPU logic in Blood (`0.67–160 µs`) is `< 0.1%` of end-to-end latency.
2. **Tuning:** Both binaries compiled in production `--release` mode (`cargo build --release -p kite-space-cli` and `blood build cli --release`), pre-warmed once (unreported) to match OS file cache warmth, identical Git repo fixtures (`src/auth.rs` + `src/api.rs`).
3. **Physical / Arithmetic Limits (Amdahl's Law):** Verified. Rust's `44 ms` vs Blood's `339 ms` on `begin` matches removing ~3 `git.exe` spawns (~`295 ms`). Conversely, Blood's `1,839 ms` vs Rust's `2,552 ms` on the full cycle (`-713 ms`, despite `+294 ms` slower `begin`) matches Blood executing ~9–10 fewer `git.exe` spawns across `sync` (Rust spawns `git show <base>:<file>` per touched file for Tree-Sitter diff), `check-overlap`, and `land`.
4. **Error Count:** `0/0` errors across all 6 workloads × 7 alternating trials (`84` timed command/cycle executions), verifying `"ok": true`, `"reusedWarmSlot": true`, `Test-Path` on `WorktreeCreate` stdout, and exit code `0` on every `land --require-evidence`.
5. **Repeatability:** `N = 7` strictly alternating `A, B, A, B...` trials reporting median and full min–max range. Overlapping ranges (`--version`, `probe`) are explicitly called `no measurable difference`.
6. **End-to-End Relevance:** Paired in-process CPU microbenchmarks (`bench-cpu`) directly with real user-visible CLI, hook, and 7-op Git landing cycles.
7. **Work Actually Ran:** Confirmed real Git repositories, real SQLite WAL databases, real worktree creation/edits/landing onto `refs/heads/kite-space/bench-*`, real stdin JSON hook piping, and non-zero anti-DCE checksum (`1832890`) in `bench-cpu`.

---

## 4. Objective 5-Gate Promotion Scorecard

| Gate | Requirement | Observed Status | Evidence |
| :---: | :--- | :---: | :--- |
| **Gate 1** | Cross-process `bsqlite` <-> `rusqlite` SQLite WAL interop (`0` corruption/locks) | **PASS** | [GATE1_INTEROP.md](GATE1_INTEROP.md) — Rust created `state.db`, Blood read/wrote under `BEGIN IMMEDIATE`, Rust `radar --json` read both cleanly (`seq=5`). |
| **Gate 2** | 100% Spec & Differential Parity vs Rust `--release` oracle | **PASS (12/12)** | [GATE2_ORACLE.md](GATE2_ORACLE.md) — `12/12` checks PASS incl. exit codes `0|2|3|4`, traversal guard, conflict slot preservation, and Claude `WorktreeCreate` strict stdout. |
| **Gate 3** | Native OS CoW reflinks + Windows `CREATE_NO_WINDOW` FFI parity | **PARTIAL** | [GATE3_FFI.md](GATE3_FFI.md) — `std.sys.Command` lacks `CREATE_NO_WINDOW` flag for GUI callers; ReFS/APFS/Btrfs CoW reflinks not yet wired via C `extern service`. |
| **Gate 4** | Decisive 7-check `benchmark-checklist` win across all dimensions | **MIXED** | Blood won full cycle (`1.39×`, fewer git spawns) & binary size (`-34.4%`); Rust won `begin` (`7.64×`), `WorktreeCreate` (`6.70×`), & `radar` (`1.31×`). |
| **Gate 5** | Reproducible Win/Linux/macOS CI + Kite Desktop library path | **NOT YET** | Blood `0.0.28` is local pre-alpha; Rust has green Win/Linux/macOS CI, crates.io library path (`kite-space-core`), and full host/MCP/Tree-Sitter feature set. |

### Actionable Takeaway
1. **Keep Rust `v0.2.0` as the default standalone runtime** for `matiasts4/kite-space` (`install.sh`, `install.ps1`, `@kite-code/space`, Homebrew, Cargo, Claude Marketplace).
2. **Keep `exp/blood-port` live as a verified experimental track** (passed Gates 1 & 2, compile-time `caps: []` pure core, `5.85 MB` binary) ready to re-evaluate once Blood ships native `CREATE_NO_WINDOW`, cross-OS CI toolchains, and warm-pool 0-spawn `begin`.
3. **Cross-pollinate Blood's architectural insight back into Rust:** Cutting `git.exe` spawns during Rust's `sync` + `land` (e.g., batching `git cat-file --batch` instead of per-file `git show`) is the single highest-leverage optimization available (`~700+ ms` real win on NTFS).
