# agensrc — Source for Agents (on git)

Open-source **agent-native source layer** that stays under the **git umbrella**.

Git remains the byte store, remotes, and forges. Agensrc adds what agents need:

- **Understanding** — durable code graph + `ask` queries  
- **Coordination** — path/symbol leases, commute/serialize, merge-check  
- **Trust / land** — intents, sessions, evidence, structured git commits  
- **Truthful history** — refuse silent lies on shallow clones  

See [docs/vision.md](docs/vision.md), [docs/object-model.md](docs/object-model.md), [docs/protocol.md](docs/protocol.md).

## Quick start

```bash
cargo install --path crates/agensrc
cd your-git-repo
agensrc init
agensrc map
agensrc begin --goal "Fix auth timeout" --agent agensrc/demo --json
# claim paths, edit, then:
agensrc land --intent <id> --session <id>
```

## Agent integration

- Copy [hooks/AGENTS.md](hooks/AGENTS.md) into your project (or merge into existing rules)
- MCP server: [mcp/](mcp/) — set `AGENSRC_BIN` to your binary
- Optional pre-commit: [hooks/pre-commit](hooks/pre-commit) when `block_bare_git_commit = true`
- Claude Code notes: [hooks/claude-code.md](hooks/claude-code.md)

## Example multi-agent flow

```bash
./benches/dogfood_two_agents.sh
```

## License

MIT
