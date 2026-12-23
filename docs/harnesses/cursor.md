# Using KiteSpace with Cursor

Cursor background agents or multiple composer terminals can coordinate over the same `<git-common-dir>/kite-space/state.db` SQLite WAL database without touching the user's primary editor checkout.

1. Run `kite-space begin --agent cursor-bg-1 --intent "<task>" --json` and open or target `data.workspacePath`.
2. Add a rule snippet instructing agents to run:
   - `kite-space radar --exclude $KITE_SPACE_TX_ID --format compact` before editing shared modules.
   - `kite-space claim $KITE_SPACE_TX_ID --path <file> --mode write` when taking ownership.
   - `kite-space check-overlap $KITE_SPACE_TX_ID --paths <file>` right before modifying hot files.
3. Land verified work to a reviewable Git branch:
   ```sh
   kite-space land "$KITE_SPACE_TX_ID" --target refs/heads/cursor/review --json
   ```
   Standard Git tools (`git diff main..cursor/review`, GitHub PRs, IDE diff viewers) see normal Git commits immediately.
