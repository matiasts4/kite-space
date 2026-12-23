# Using KiteSpace in CI & Headless Automation

KiteSpace is stateless and requires no background daemon, making it drop-in safe for GitHub Actions, GitLab CI, and ephemeral runners.

## Deterministic Exit Codes for Pipelines

- `0`: Command succeeded
- `1`: Internal / Git / IO error
- `2`: Invalid CLI usage or missing required verification evidence
- `3`: Merge or overlap conflict (slot preserved for artifact upload / diagnostics)
- `4`: Not a Git repository or unsupported environment

## Example Fan-Out Merge Pipeline

```sh
# Each matrix shard runs in an isolated transaction and lands onto a shared integration ref
kite-space begin --agent "ci-$SHARD_ID" --intent "Automated codemod shard $SHARD_ID" \
  --target refs/heads/ci/codemod-batch --json

# After running checks inside the slot:
kite-space verify "$TX_ID" --check ci-lint --exit-code 0 --json
kite-space land "$TX_ID" --require-evidence --message "chore: codemod shard $SHARD_ID" --json

# Inspect immutable audit manifest from standard Git refs:
git show "refs/kite-space/tx/$TX_ID/manifest"
```
