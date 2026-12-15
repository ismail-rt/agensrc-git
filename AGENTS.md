# Agensrc — agent instructions

This repository is the **agensrc** product. When working here or in a repo with agensrc initialized:

1. Prefer `agensrc ask` over blind `rg`/`grep` for symbols and callers.
2. Use `agensrc begin` → `claim` → edit → `merge-check` → `land`. Never bare `git commit` when policy is on.
3. On lease conflicts, serialize; do not `--force` unless policy allows.
4. Run `cargo test --workspace` and `./benches/dogfood_two_agents.sh` after protocol changes.

See [hooks/AGENTS.md](hooks/AGENTS.md) and [docs/protocol.md](docs/protocol.md).
