# agensrc MCP server

Wraps the `agensrc` CLI for MCP-compatible agents.

## Setup

```bash
cargo build --release -p agensrc
cd mcp && npm install
```

Example MCP config:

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
