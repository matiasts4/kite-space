# Using KiteSpace with ChatGPT Desktop & Web

KiteSpace exposes a compact 6-tool MCP server (`kite-space-mcp`) that works with both **ChatGPT Desktop** (stdio transport) and **ChatGPT Web** (authenticated localhost Streamable HTTP connector).

## Compact 6-Tool Core Surface (`--tools core`)

- `space_begin` — Provision an isolated workspace transaction.
- `space_status` — Bounded Level 0 `radar`, Level 2 `overlap`, `probe`, or `pool` status.
- `space_claim` — Declare/remove soft claims (`claim` / `unclaim`) or run `sync`.
- `space_inspect` — Read-only Level 1 peer `summary`, `diff`, or confined `file` slice.
- `space_verify` — Attach structured verification evidence to a transaction.
- `space_land` — Atomically `land` (in-memory 3-way merge + CAS ref update) or `abort` a transaction.

Plus 3 MCP resources: `kitespace://radar`, `kitespace://probe`, and `kitespace://tx/{tx_id}/summary`.

## ChatGPT Desktop (stdio)

Run `kite-space setup --host chatgpt` or configure the MCP server command directly:
```json
{
  "mcpServers": {
    "kite-space": {
      "command": "kite-space",
      "args": ["mcp", "--tools", "core"]
    }
  }
}
```

## ChatGPT Web (Localhost Streamable HTTP Connector)

Start the authenticated loopback-only HTTP server with an explicit repository allowlist:
```sh
kite-space serve --http --bind 127.0.0.1:7842 --allow-repo /path/to/your/repo
```

Security invariants:
- Refuses non-loopback bind addresses (`127.0.0.1` / `[::1]` only).
- Requires an `Authorization: Bearer <token>` header validated in constant time (auto-generates an ephemeral token printed to `stderr` if `--token` is omitted).
- Validates the `Host` header against loopback origins to block DNS rebinding.
- Fails closed unless `--allow-repo` is provided, and canonicalizes every requested path against the allowlist.
