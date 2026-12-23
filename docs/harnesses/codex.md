# Using KiteSpace with Codex CLI

Codex sessions can provision isolated transactions with zero worktree boilerplate and share a single Warm Slot Pool + `CARGO_TARGET_DIR`.

## Pre-warm Slots Once Per Repo
```sh
kite-space pool warm --count 3 --json
```

## Per-Task Wrapper
```sh
RES=$(kite-space begin --agent codex-1 --intent "Fix parser edge case" --scope crates/parser --json)
# Extract workspacePath, tx.txId, and env.CARGO_TARGET_DIR from JSON
# Run codex inside workspacePath with exported env vars

kite-space sync "$TX_ID" --json
kite-space check-overlap "$TX_ID" --pre-land --json
kite-space verify "$TX_ID" --check cargo-test --exit-code 0 --cmd "cargo test -p parser" --json
kite-space land "$TX_ID" --target refs/heads/codex/integration --require-evidence --json
```

If exit code is `3` (`conflict`), the slot remains intact for inspection or rebase without losing any edits.
