# Using KiteSpace with Claude Code

KiteSpace integrates natively with Claude Code via the root plugin marketplace (`WorktreeCreate`, `WorktreeRemove`, `SubagentStart`, `PostToolUse`) or direct CLI calls.

## Install via Plugin Marketplace

```text
/plugin marketplace add matiasts4/kite-space
/plugin install kite-space@kite-space
```

This wires:
- `WorktreeCreate` -> `kite-space hook claude-worktree-create` (strict stdout contract: prints only the provisioned slot path)
- `WorktreeRemove` -> `kite-space hook claude-worktree-remove`
- `SubagentStart` -> `kite-space hook subagent-start`
- `PostToolUse` -> `kite-space hook post-tool-use`
- Skill: `skills/kite-space/SKILL.md`

## Manual Session Flow

1. **Provision an isolated workspace:**
   ```sh
   kite-space up --agent claude-worker-1 --intent "Implement billing webhook" --slug billing-webhook --json
   ```
2. **Check sibling radar (~150-300 tokens) & claim paths:**
   ```sh
   kite-space radar --exclude "$TX_ID" --format compact --max-tokens 250
   kite-space claim "$TX_ID" --path src/billing/webhook.ts --mode write --json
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
