# Agensrc Vision — Source for Agents

## Mission

Solve the main problem: **source code is not designed for agents.**

Git stores bytes and human history well. It does not give agents a durable understanding of a codebase, a safe way to work in parallel, or a land record that carries intent, evidence, and provenance. That gap is the bottleneck once AI writes most of the code.

## Strategy

Stay **under the git umbrella**:

- Open source, forge-compatible
- Every land is a real git commit
- Humans and existing CI keep working unchanged

Build the **full agent-native source layer** on top of git — not a proprietary replacement (not Scion). Differentiation: **open + git-pure + enforceable protocol**.

## The main problem

Agents change meaning at high speed; git only versions text — so understanding, coordination, and trust break.

### Problem stack

1. **Understanding** — agents rediscover the repo every session; no durable map of entities, owners, contracts.
2. **Coordination** — parallel agents collide on text or silently on APIs/schemas/migrations.
3. **Trust and land** — commits lack intent, evidence, session provenance; reviewers cannot ask *why*.
4. **Truthful history** — shallow/partial clones give confident wrong blame/log answers.

## Principles

1. **Git remains authoritative for file bytes and forge history.**
2. **Agensrc is authoritative for meaning, coordination, and agent land policy.**
3. **Deterministic core** — map, lease, blast-radius, and merge-check work without an LLM.
4. **Agent hooks make agensrc the default path** — bypass is hard when policy is on.
5. **Export everything into git** via trailers and notes so the forge stays the shared truth surface.

## Success

On a normal git repo, agents navigate by graph/query, cannot silently collide on leased contracts, land with intent+evidence+session, and get correct-or-refused history answers — while humans keep using the same remote.

## Self-dogfood

`./benches/dogfood_two_agents.sh` covers lease collision, bare-commit block, signature hard-break (`textual_clean` + external callers), dual land, verify, and soft init. `./examples/run-semantic-break.sh` prints the merge-check JSON. Agents should prefer `ask` over blind search.
