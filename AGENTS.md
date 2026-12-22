# Agensrc — agent instructions

This repository is the **agensrc** product. When working here or in a repo with agensrc initialized:

1. Prefer `agensrc ask` over blind `rg`/`grep` for symbols and callers. Soft `map`/`ask` need no enforce.
2. Land policy only after `agensrc init --enforce`. Then: `begin` → `claim` → edit → `merge-check` → `land`. Never bare `git commit` when policy is on.
3. On lease conflicts, serialize; do not `--force` unless policy allows.
4. Run `cargo test --workspace` and `./benches/dogfood_two_agents.sh` after protocol changes.
5. Codex users: `agensrc codex setup` writes only the managed `AGENTS.md` block and project `.codex/config.toml`. Never edit `~/.codex` from this repo.

See [hooks/AGENTS.md](hooks/AGENTS.md) and [docs/protocol.md](docs/protocol.md).
