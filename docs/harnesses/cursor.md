# Using KiteSpace with Cursor

Cursor background agents and parallel Composer terminals can coordinate over the same `<git-common-dir>/kite-space/state.db` SQLite WAL database without touching your primary editor checkout.

## Automatic Setup

Run inside your repository:
```sh
kite-space matrix
kite-space setup --host cursor
```

For Cursor `worktrees.json`, KiteSpace provisions isolated slots and exports deterministic port offsets (`base + slot_index * stride`) from `.kitespace.toml` so parallel dev servers never collide.

## Recommended Rule Snippet

1. Run `kite-space up --agent cursor-bg-1 --intent "<task>" --json` and target `data.workspacePath`.
2. Before editing shared modules, run `kite-space radar --exclude $KITE_SPACE_TX_ID --format compact`.
3. Declare ownership with `kite-space claim $KITE_SPACE_TX_ID --path <file> --mode write`.
4. Check semantic and path collisions with `kite-space check-overlap $KITE_SPACE_TX_ID --paths <file>`.
5. Park blocked tasks with `kite-space park $KITE_SPACE_TX_ID` and resume later with `kite-space resume $KITE_SPACE_TX_ID`.
6. Land verified work to a reviewable Git branch:
   ```sh
   kite-space land "$KITE_SPACE_TX_ID" --target refs/heads/cursor/review --json
   ```
   Standard Git tools (`git diff main..cursor/review`, PRs, IDE diff viewers) see normal Git commits immediately.
