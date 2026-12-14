# Agensrc development agents

Follow [hooks/AGENTS.md](hooks/AGENTS.md) for the land protocol.

When changing this repo:

1. Prefer `agensrc` commands once initialized on a consumer repo
2. Keep git as the byte/forge substrate — do not invent a parallel object store
3. Deterministic core (map/lease/merge-check) must work without an LLM
4. Run `cargo test --workspace` and `./benches/dogfood_two_agents.sh` before landing large changes
