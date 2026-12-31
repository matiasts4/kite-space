# Using KiteSpace with ChatGPT Desktop & Web

KiteSpace exposes a compact 6-tool MCP server (`kite-space-mcp`) that works with both **ChatGPT Desktop** (stdio transport) and **ChatGPT Web** (authenticated localhost HTTP connector).

## Compact 6-Tool Surface

- `space_up` — Provision or resume an isolated workspace transaction.
- `space_radar` — Bounded Level 0 peer awareness snapshot.
- `space_inspect` — Read-only Level 1 peer summary, diff, or file slice.
- `space_check_overlap` — Level 2 path, contract, and semantic symbol conflict check.
- `space_park` — Checkpoint work to `refs/kite-space/tx/<tx-id>/head` and release the slot.
- `space_land` — Verify and atomically land a transaction.

## ChatGPT Desktop (stdio)

Run `kite-space setup --host chatgpt` or configure the MCP server command directly:
```json
{
  "mcpServers": {
    "kite-space": {
      "command": "kite-space",
      "args": ["mcp", "--transport", "stdio"]
    }
  }
}
```

## ChatGPT Web (Localhost HTTP Connector)

Start the authenticated loopback-only HTTP transport:
```sh
kite-space mcp --transport http --host 127.0.0.1 --port 7420
```

Security invariants:
- Binds strictly to loopback (`127.0.0.1` / `::1`).
- Requires a bearer authentication token on every request.
- Validates `Host` / `Origin` headers to prevent DNS rebinding and CSRF.
- Enforces repository root confinement on every tool call.
