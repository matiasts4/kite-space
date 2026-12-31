# Gate 1 Interop Report: Blood `bsqlite` <-> Rust `rusqlite` (SQLite WAL)

**Verdict:** **PASS**  
**Date:** 2026-12-30  
**Toolchain:** Blood `0.0.28` (`bsqlite`) <-> Rust `kite-space-cli` (`rusqlite`)  
**Scope:** Wave 1 (`TB.1`) — Pure `kite_space.core` (`caps: []`) + `kite_space.store` (`bsqlite`) + live cross-runtime WAL interop probe on `<repo>/.git/kite-space/state.db`.

---

## 1. Test Sequence Executed

1. Created a fresh temporary Git repository (`git init -b main`) with an initial commit.
2. Invoked Rust `kite-space.exe` (`C:\Users\PC\Desktop\Proyectos\kite\src-tauri\target\debug\kite-space.exe`):
   - `probe --json` -> created `<tmp>/.git/kite-space/state.db` in WAL mode.
   - `begin --agent rust-agent --intent "rust gate1 tx" --strategy plain --json` -> created `tx-861e2c1bd332` and `slot-50c0165cba5e` (event `seq=1`).
   - `claim tx-861e2c1bd332 --path src/rust_mod.rs --mode write --json` -> created `clm-ae7763ae2c` (event `seq=2`).
   - `sync tx-861e2c1bd332 --json` -> updated heartbeat/sync (event `seq=3`).
3. Invoked Blood `blood --db "$env:TEMP\blood-w-ks-b1" test store/interop_probe_tests.blood` with:
   - `KITE_SPACE_INTEROP_DB=<tmp>\.git\kite-space\state.db`
   - `KITE_SPACE_RUST_TX=tx-861e2c1bd332`
   - Blood opened the **exact** Rust-created `state.db`, verified `PRAGMA journal_mode == "wal"`, read `tx-861e2c1bd332`, verified its `slot_id` and `src/rust_mod.rs` write claim, inserted sibling `tx-blood-interop` (`blood-agent/blood-worker`, `touched_files`, `public_deltas`) and `clm-blood-1` (`write:src/shared.rs`) inside `transaction_immediate` (`BEGIN IMMEDIATE`), and confirmed `latest_event_seq` incremented cleanly (`seq 3 -> 5`) and `tx_ids_changed_since(3)` included `tx-blood-interop`.
   - Result: `ok listed=0 picked=1 executed=1 passed=1 failed=0 skipped=0 refused=0`.
4. Invoked Rust `kite-space.exe --repo <tmp> --json radar --format json`:
   - Read `latestSeq: 5` (events written by both Rust and Blood).
   - Returned both `tx-861e2c1bd332` (`rust-agent`, `claims=["write:src/rust_mod.rs"]`) and `tx-blood-interop` (`blood-agent/blood-worker`, `claims=["write:src/shared.rs"]`, `touchedCount: 1`, `publicDeltas=["pub fn SpaceStore.open_file()"]`).
   - Output: `GATE1_VERDICT: PASS`.

---

## 2. SQL & `bsqlite` Compatibility Matrix

| Feature | Tested? | Result | Notes |
| :--- | :--- | :--- | :--- |
| `PRAGMA journal_mode = WAL` | Yes | PASS | Returns `"wal"` on both runtimes; Rust and Blood share live WAL state without corruption. |
| `PRAGMA busy_timeout = 5000` | Yes | PASS | Applied via both `db.set_busy_timeout(millis(5000))` and `PRAGMA`. |
| `PRAGMA synchronous = NORMAL` | Yes | PASS | Executed cleanly on open. |
| `PRAGMA foreign_keys = ON` | Yes | PASS | Enforced on `transactions.slot_id -> slots(slot_id)` and `claims.tx_id -> transactions(tx_id) ON DELETE CASCADE`. |
| `ON CONFLICT(slot_id) DO UPDATE SET ...` | Yes | PASS | Used in `SpaceStore.upsert_slot` and verified in `store_tests.blood`. |
| `COALESCE` / `CASE WHEN` / `ORDER BY` | Yes | PASS | Used in `lease_warm_slot` and `latest_event_seq`. |
| `CHECK (state IN (...))` | Yes | PASS | Exact `SPEC.md` v1 schema accepted without modification. |
| `INTEGER PRIMARY KEY AUTOINCREMENT` | Yes | PASS | Event sequence continued seamlessly across Rust (`1..3`) and Blood (`4..5`). |
| `transaction_immediate` (`BEGIN IMMEDIATE`) | Yes | PASS | Used for all mutations (`upsert_slot`, `lease_warm_slot`, `insert_transaction`, `update_sync`, `append_evidence`, `add_claim`, `remove_claim`). |
| `LEFT JOIN` / `INNER JOIN` | Yes | PASS | Used in `get_transaction`, `list_live_transactions`, `list_actionable_transactions`, `list_live_claims`. |

---

## 3. Quirks & Gaps Observed (Honest Record)

1. **`transaction_immediate` error typing in Blood:** Closures passed to `bsqlite.Database.transaction_immediate` return `fails { bsqlite.Error, E }`. If the closure body fails with a custom `SpaceError`, the outer `catch { e => ... }` sees `bsqlite.Error`, not `SpaceError`. Workaround used in `store/store.blood`: keep closure internals failing strictly with `bsqlite.Error` (via `?`), and translate to `kite_space.core.SpaceError` once in the outer `catch { e => fail db_err(e) }`.
2. **Linear `bsqlite.Database` handle on error paths:** `open_conn` must explicitly `bsqlite.Database.close(move db)` inside the `catch` arm if `apply_pragmas` fails, because Blood refuses unconsumed linear values on every exit path.
3. **`catch` multi-statement arms:** Multi-statement `catch` bodies require explicit braces (`catch { e => { ... } }`).
4. **`TxState::Parked` vs v1 SQL `CHECK` constraint:** `kite_space.core.TxState` includes `Parked` per Track B spec, while the v1 `SPEC.md` / Rust `store.rs` `transactions.state` `CHECK` constraint allows `('active', 'verifying', 'landing', 'landed', 'aborted', 'stale')`. We kept the exact v1 `CHECK` constraint in `store/store.blood` so Gate 1 interop matches Rust byte-for-byte. Adding `'parked'` to the SQL `CHECK` will require a coordinated v2 schema migration in both Rust and Blood.
5. **No `cargo run` relink race:** During the first probe attempt, `cargo run` failed to overwrite `kite-space.exe` with Windows `os error 5` (`Acceso denegado`). Running the pre-built `kite-space.exe` binary directly succeeded cleanly.
6. **Env-gated interop test:** `store/interop_probe_tests.blood` reads `KITE_SPACE_INTEROP_DB` and `KITE_SPACE_RUST_TX` via `std.sys.Env.var_non_empty` so standalone `blood test` stays green while the probe script exercises real cross-runtime state sharing.

---

## 4. Test Summary

- `core/core_tests.blood` (`kite_space.core`, `caps: []` compile-time pure): **9/9 PASS**
- `store/store_tests.blood` (`kite_space.store`, `bsqlite`): **3/3 PASS**
- `store/interop_probe_tests.blood` (Gate 1 live Rust <-> Blood WAL probe): **1/1 PASS** (`GATE1_VERDICT: PASS`)
