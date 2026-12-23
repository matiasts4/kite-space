# Using KiteSpace with Claude Code

KiteSpace works with Claude Code via standard shell hooks or direct CLI calls — no daemon or plugin required.

## Recommended Session Flow

1. **Before parallel subagents / edits:**
   ```sh
   kite-space probe --json
   TX=$(kite-space begin --agent claude-worker-1 --intent "Implement billing webhook" --json)
   ```
2. **Declare soft claims & read sibling radar (~150-300 tokens):**
   ```sh
   kite-space claim "$TX_ID" --path src/billing/webhook.ts --mode write --json
   kite-space radar --exclude "$TX_ID" --format compact --max-tokens 250
   ```
3. **Inspect a peer only on demand (Level 1 read-only):**
   ```sh
   kite-space inspect "$PEER_TX_ID" --summary
   kite-space inspect "$PEER_TX_ID" --file src/billing/types.ts --lines 1-60
   ```
4. **Pre-land overlap guard + verification + atomic landing:**
   ```sh
   kite-space sync "$TX_ID" --json
   kite-space check-overlap "$TX_ID" --pre-land --json
   kite-space verify "$TX_ID" --check tests --exit-code 0 --cmd "npm test" --json
   kite-space land "$TX_ID" --require-evidence --message "feat(billing): add webhook" --json
   ```

To apply directly onto the active interactive checkout instead of `refs/heads/kite-space/integration`, pass `--mode apply-working-tree`.
