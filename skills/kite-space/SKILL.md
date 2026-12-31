---
name: kite-space
description: Isolate parallel agent edits in fast Git-compatible workspaces, inspect peer activity without bloating context, detect semantic conflicts early, park/resume work cleanly, and land verified commits atomically.
---

# KiteSpace (`kite-space`)

Use `kite-space` whenever multiple agents, subagents, or parallel tasks work in the same Git repository. It provides fast physical isolation (CoW reflinks, OverlayFS, warm slot pool, or plain worktrees), read-only peer awareness, and atomic transactional landing without touching the user's primary checkout.

## Core Commands

| Command | When to Use |
| :--- | :--- |
| `kite-space up "<task>" [--slug <name>] [--from <ref\|tx:<slug>>] [--json]` | Provision an isolated workspace slot and start a transaction in one step. |
| `kite-space radar [--exclude <tx-id>] [--format compact]` | Check what sibling agents are currently touching (~150-300 tokens). Run before editing shared modules. |
| `kite-space inspect <tx-id> (--summary \| --diff \| --file <rel-path>)` | Read-only Level 1 inspection of a specific peer's changes on demand. Never mutates the peer slot. |
| `kite-space check-overlap <tx-id> [--paths <p>...] [--pre-land] [--json]` | Pre-write or pre-land check for path overlaps, contract/symbol conflicts, and base drift. |
| `kite-space park [tx-or-slug] [--json]` | Snapshot uncommitted work to a checkpoint ref (`refs/kite-space/tx/<tx-id>/checkpoint/<n>`) and release the slot for reuse. |
| `kite-space resume <tx-id> [--json]` | Rehydrate a parked transaction into a fresh slot and continue editing where you left off. |
| `kite-space land <tx-id> [--target <ref>] [--require-evidence] [--message "<msg>"] [--json]` | Perform an in-memory 3-way merge (`git merge-tree --write-tree`) and atomic CAS ref update. On exit code `3`, the slot is preserved for conflict resolution. |
| `kite-space arena "<task>" --run "<cmd1>" --run "<cmd2>" [--verify] [--json]` | Spawn competing isolated workspaces from the same base commit to compare approaches before landing the winner. |

## Rules for Agents

1. **Always check radar before hot shared files:** Run `kite-space radar --exclude <tx-id> --format compact` to avoid silent duplication or semantic contract breakage.
2. **Never force-overwrite conflicts:** If `check-overlap` or `land` reports exit code `3`, inspect the conflicting paths/symbols and resolve them inside your slot before retrying.
3. **Park instead of hoarding idle slots:** If blocked waiting on review or another task, run `kite-space park <tx-id>`. Resume later with `kite-space resume <tx-id>`.
4. **Never mutate `.git` or sibling slots directly:** Use `kite-space inspect` for read-only peer access.
