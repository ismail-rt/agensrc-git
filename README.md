# agensrc — Source for Agents (on git)

Open-source **agent-native source layer** under the **git umbrella**.

Git remains the byte store, remotes, and forges. Agensrc adds:

- **Understanding** — tree-sitter code graph + `ask` (callers/callees/imports/references)
- **Coordination** — path/symbol leases, commute/serialize, semantic merge-check
- **Trust / land** — intents, sessions, evidence, structured git commits with verifiable trailers
- **Enforcement** — hooks + harness configs so agents land through agensrc, not bare `git commit`
- **Truthful history** — refuse silent lies on shallow clones

See [docs/vision.md](docs/vision.md), [docs/object-model.md](docs/object-model.md), [docs/protocol.md](docs/protocol.md).

## Install

```bash
cargo install --path crates/agensrc
```

## Quick start

```bash
cd your-git-repo
agensrc init          # policy on + hooks + Cursor/Claude harness files
agensrc map           # build code graph
agensrc begin --goal "Fix auth timeout" --agent my-agent --json
agensrc claim --agent my-agent --intent <id> --path src/auth.rs
# edit…
agensrc merge-check
agensrc land --intent <id> --session <id>
agensrc verify --range HEAD
```

## Mandatory agent loop

1. `begin` → intent + session  
2. `claim` → leases  
3. edit under lease (prefer `ask` over grep)  
4. `evidence` / policy gates  
5. `merge-check`  
6. `land` (not `git commit`)  
7. `verify` on push / CI  

## Agent integration

- `agensrc init` / `agensrc hooks install` writes:
  - `.agensrc/hooks/commit-msg` + `pre-push` (`core.hooksPath`)
  - `.cursor/hooks.json`
  - `.claude/settings.json`
- Copy [hooks/AGENTS.md](hooks/AGENTS.md) into project rules
- MCP server: [mcp/](mcp/) — set `AGENSRC_BIN`

## Policy (default on)

```toml
require_agensrc_land = true
block_bare_git_commit = true
allow_force = false
allow_skip_evidence = false
```

## Dogfood

```bash
cargo build -p agensrc
./benches/dogfood_two_agents.sh
```

## License

MIT
