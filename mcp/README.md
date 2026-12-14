# Agensrc MCP server

Wraps the `agensrc` CLI. The begin → claim → merge-check → land loop is **mandatory** when policy requires land (`force` is rejected).

```bash
export AGENSRC_BIN=/path/to/agensrc
node src/index.js
```

Pass `repo` on tools when the agent cwd differs from the git root.
