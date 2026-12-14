# agensrc

**Source for agents — on git.**

Open-source agent-native source layer. Git stays the byte store, remotes, and forges. Agensrc adds understanding, coordination, and an enforceable land protocol so agents stop rediscovering, colliding, and committing blindly.

```text
Agents  →  agensrc (map · ask · lease · merge-check · land · verify)  →  .git / forge / CI
```

[Vision](docs/vision.md) · [Protocol](docs/protocol.md) · [Object model](docs/object-model.md) · [Upstream git](docs/upstream-git.md)

---

## Why this exists

Git versions **text**. Agents change **meaning** — APIs, schemas, call graphs — at high speed. Without a layer on top of git:

| Gap | What breaks |
|-----|-------------|
| **Understanding** | Every session rediscovers the repo with grep |
| **Coordination** | Parallel agents collide on paths *or* silently on signatures / contracts |
| **Trust** | Commits have no intent, evidence, or session provenance |
| **Enforcement** | Agents skip “preferred” tools and run bare `git commit` |

**Differentiation:** open + git-pure + enforceable protocol — not a proprietary source replacement.

---

## Whole picture

```mermaid
flowchart LR
  fleet["Agent fleet: Cursor, Claude, MCP, CLI"]
  protocol["agensrc protocol"]
  subgraph engine [agensrc engine]
    graphNode["Code graph - tree-sitter"]
    coords["Intents, sessions, leases"]
    landGate["Semantic land and verify"]
  end
  gitStore["git remotes, CI, forge"]

  fleet --> protocol
  protocol --> graphNode
  protocol --> coords
  protocol --> landGate
  landGate --> gitStore
  graphNode --> gitStore
```

| Layer | What you get |
|-------|----------------|
| **Understanding** | Incremental tree-sitter graph; `ask` for search, callers, callees, imports, references, owners, what-changed |
| **Coordination** | Path/symbol leases, commute/serialize, blast-radius |
| **Semantic land** | 3-way `merge-tree` + signature / proto / SQL / OpenAPI diffs — fail when text merges clean but callers break |
| **Trust** | Intent + session + evidence trailers on real git commits; `agensrc verify` on push and CI |
| **Enforcement** | Hooks + Cursor/Claude harness configs; bare `git commit` fails when policy is on |

Languages indexed today: **Rust, Python, TypeScript/TSX, JavaScript, Go** (regex fallback only if parse fails).

---

## Mandatory agent loop

```mermaid
flowchart TD
  initNode["agensrc init and map"]
  beginNode["begin: Intent and Session"]
  claimNode["claim: leases"]
  editNode["edit - prefer ask over grep"]
  evidenceNode["evidence and policy gates"]
  mergeCheck["merge-check vs target"]
  landNode["land: structured git commit"]
  verifyNode["verify trailers"]
  blocked["blocked: wait, serialize, or repair"]

  initNode --> beginNode
  beginNode --> claimNode
  claimNode -->|overlap| blocked
  claimNode -->|ok| editNode
  editNode --> evidenceNode
  evidenceNode --> mergeCheck
  mergeCheck -->|fail| blocked
  mergeCheck -->|ok| landNode
  landNode --> verifyNode
  blocked --> claimNode
```

Do **not** use bare `git commit`. Land only through `agensrc land` (or MCP `agensrc_land`).

---

## Install

Requires a Rust toolchain and a working `git` on `PATH`.

```bash
git clone https://github.com/ismail-rt/agensrc-git.git
cd agensrc-git
cargo install --path crates/agensrc
```

---

## Quick start

```bash
cd your-git-repo

agensrc init
# policy on · commit-msg + pre-push · Cursor/Claude harness files

agensrc map
# build / refresh the code graph

agensrc begin --goal "Fix auth timeout" --agent my-agent --json
# → intent_id, session_id

agensrc claim --agent my-agent --intent <intent_id> --path src/auth.rs
# edit under lease; prefer:
agensrc ask callers --name charge
agensrc ask callees --name charge

agensrc merge-check
agensrc land --intent <intent_id> --session <session_id>
agensrc verify --range HEAD
```

---

## Ask instead of grep

```bash
agensrc ask search --query "AuthService"
agensrc ask entity --name charge
agensrc ask callers --name charge
agensrc ask callees --name charge
agensrc ask imports --path src/auth.rs
agensrc ask importers --path src/auth.rs
agensrc ask what-changed
agensrc ask owners --path src/auth.rs
```

---

## Enforcement stack

```mermaid
flowchart TB
  agent["Agent or human"]

  subgraph harness [1 - Agent harness]
    cursor["cursor hooks.json"]
    claude["claude settings.json"]
    mcp["MCP - no force when policy on"]
  end

  subgraph localGit [2 - Local git]
    commitMsg["commit-msg requires land trailers"]
    prePush["pre-push runs agensrc verify"]
  end

  subgraph remote [3 - Remote backstop]
    ci["CI agensrc verify on PR"]
  end

  agent --> cursor
  agent --> claude
  agent --> mcp
  cursor --> commitMsg
  claude --> commitMsg
  mcp --> commitMsg
  commitMsg --> prePush
  prePush --> ci
```

`agensrc init` / `agensrc hooks install` writes:

- `.agensrc/hooks/commit-msg` + `pre-push` (`core.hooksPath=.agensrc/hooks`)
- `.cursor/hooks.json`
- `.claude/settings.json`

Copy [hooks/AGENTS.md](hooks/AGENTS.md) into project agent rules. MCP server: [mcp/](mcp/) (`AGENSRC_BIN`).

### Default policy

```toml
# .agensrc/policy.toml
require_agensrc_land = true
block_bare_git_commit = true
allow_force = false
allow_skip_evidence = false
```

CI template for consuming repos: [ci/agensrc-verify-template.yml](ci/agensrc-verify-template.yml).

---

## What a land looks like

Every land is a **normal git commit** with checkable trailers:

```text
Intent: <intent_id>
Status: achieved
Session: <session_id>
Evidence: <cmd:exit:id>; …
Blast-Radius: …
Leases: …
Agents: <agent_id>
```

`agensrc verify --range <base>..<head>` is what pre-push and CI run.

---

## Dogfood

```bash
cargo build -p agensrc
cargo test --workspace
./benches/dogfood_two_agents.sh
```

Covers lease collision, bare-commit block, merge-check, dual land, and verify. Details: [benches/README.md](benches/README.md).

---

## Docs

| Doc | Contents |
|-----|----------|
| [docs/vision.md](docs/vision.md) | Mission, problem stack, principles |
| [docs/protocol.md](docs/protocol.md) | Full agent lifecycle + CLI/MCP contract |
| [docs/object-model.md](docs/object-model.md) | Intent, Session, Entity, Lease, Evidence |
| [docs/upstream-git.md](docs/upstream-git.md) | How agensrc relates to git itself |
| [AGENTS.md](AGENTS.md) | Short rules for agents working in this repo |

---

## License

[MIT](LICENSE)
