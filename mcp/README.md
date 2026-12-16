# agensrc-mcp

MCP server wrapping the `agensrc` CLI. Soft `agensrc_init` does not install hooks; pass `enforce: true` for land policy.

Requires the `agensrc` binary on `PATH`, or set `AGENSRC_BIN`.

```bash
cd mcp && npm install
export AGENSRC_BIN=/path/to/agensrc
node src/index.js
# after npm login + publish: npm install -g agensrc-mcp && agensrc-mcp
```

## Cursor MCP config

Paste into Cursor MCP settings (adjust paths):

```json
{
  "mcpServers": {
    "agensrc": {
      "command": "node",
      "args": ["/absolute/path/to/agensrc-git/mcp/src/index.js"],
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
