# agensrc MCP server

Wraps the `agensrc` CLI for Cursor / MCP-compatible agents.

## Setup

```bash
cargo build --release -p agensrc
cd mcp && npm install
```

Cursor MCP config example:

```json
{
  "mcpServers": {
    "agensrc": {
      "command": "node",
      "args": ["/absolute/path/to/agensrc/mcp/src/index.js"],
      "env": {
        "AGENSRC_BIN": "/absolute/path/to/agensrc/target/release/agensrc"
      }
    }
  }
}
```

Agents should prefer `agensrc_begin` → `agensrc_claim` → edit → `agensrc_land` over bare git commits.
