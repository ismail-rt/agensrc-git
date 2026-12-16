# agensrc-mcp

MCP server wrapping the `agensrc` CLI. Soft `agensrc_init` does not install hooks; pass `enforce: true` for land policy.

Requires the `agensrc` binary on `PATH`, or set `AGENSRC_BIN`.

```bash
npm install -g agensrc-mcp
# or: npx agensrc-mcp
export AGENSRC_BIN=/path/to/agensrc
agensrc-mcp
```

## Cursor MCP config

Paste into Cursor MCP settings (adjust binary path):

```json
{
  "mcpServers": {
    "agensrc": {
      "command": "npx",
      "args": ["-y", "agensrc-mcp"],
      "env": {
        "AGENSRC_BIN": "/usr/local/bin/agensrc"
      }
    }
  }
}
```

## Tools

`agensrc_init` (optional `enforce`), `agensrc_map`, `agensrc_ask`, `agensrc_begin`, `agensrc_claim`, `agensrc_session_event`, `agensrc_merge_check`, `agensrc_evidence`, `agensrc_land`, `agensrc_verify`, `agensrc_blast_radius`, `agensrc_history_status`, `agensrc_serialize`, `agensrc_commute_check`, `agensrc_repair`.

Pass `repo` when the agent cwd is not the git root.

The begin → claim → merge-check → land loop is **mandatory** when policy requires land (`force` is rejected).
