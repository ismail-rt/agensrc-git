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

Added for native mobile / Codex (CLI wrappers): `agensrc_languages`, `agensrc_codex_status`, `agensrc_codex_doctor`, `agensrc_session_recover`, `agensrc_status`, `agensrc_worktree_status`, `_list`, `_conflicts`, `_register`, `_cleanup`, `agensrc_leases_list`, `agensrc_agents_list`, `agensrc_agents_status`, `agensrc_agents_heartbeat`, `agensrc_evidence_provider` / `agensrc_evidence_list` / `agensrc_evidence_status`, `agensrc_schema_discover`, `_validate`, `_diff`, `_compatibility`, `_impact`, `agensrc_parity_list`, `_status`, `_check`, `_diff`, `_report`, `_feature`, `_init`, `agensrc_policy_explain`. Read-only tools set `readOnlyHint`; tools that write, register a worktree, or run builds do not. List them with any MCP client (`tools/list`).

Codex setup itself is a CLI step (`agensrc codex setup`; there is deliberately no MCP tool that edits project config). It writes a project `.codex/config.toml` pointing at `agensrc-mcp`; `codex doctor` checks it. Tests: `cd mcp && npm test` (uses a fake `AGENSRC_BIN`, so it verifies the wrapper, not the CLI).

Pass `repo` when the agent cwd is not the git root.

The begin → claim → merge-check → land loop is **mandatory** when policy requires land (`force` is rejected).
