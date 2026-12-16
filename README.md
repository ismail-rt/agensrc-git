# agensrc

**Source for agents — on git.**

Open-source agent-native source layer. Git stays the byte store, remotes, and forges. Agensrc adds understanding, coordination, and an enforceable land protocol so agents stop rediscovering, colliding, and committing blindly.

```text
Agents  →  agensrc (map · ask · lease · merge-check · land · verify)  →  .git / forge / CI
```

---

## Proof: text merge clean is not safe

Two agents (or one dirty edit) change a function signature while another file still calls the old shape. Textual merge stays clean. **agensrc merge-check fails** because external callers break.

```bash
# base: src/pay.rs has charge(amount); src/caller.rs calls charge(10)
agensrc map
# edit: pub fn charge(amount: i64, currency: &str) — leave caller.rs unchanged
agensrc merge-check --json
```

```json
{
  "textual_clean": true,
  "ok": false,
  "semantic_risks": [
    "breaking change with external callers: src/pay.rs: signature changed charge: 'pub fn charge(amount: i64) -> i64' -> 'pub fn charge(amount: i64, currency: &str) -> i64'"
  ]
}
```

AST-clean merge is not safe. Land gates on this check. Reproduce anytime: `./examples/run-semantic-break.sh`

[Vision](docs/vision.md) · [Protocol](docs/protocol.md) · [Object model](docs/object-model.md) · [Upstream git](docs/upstream-git.md)

---

## Why this exists

Git versions **text**. Agents change **meaning** — APIs, schemas, call graphs — at high speed.

| Gap | What breaks |
|-----|-------------|
| **Understanding** | Every session rediscovers the repo with grep |
| **Coordination** | Parallel agents collide on paths *or* silently on signatures / contracts |
| **Trust** | Commits have no intent, evidence, or session provenance |
| **Enforcement** | Agents skip “preferred” tools and run bare `git commit` |

**Differentiation:** open + git-pure + enforceable protocol — not a proprietary source replacement.

---

## Install

### Binary (recommended)

Download a release for your OS/arch from [Releases](https://github.com/ismail-rt/agensrc-git/releases), unpack, put `agensrc` on your `PATH`. v0.1 ships **Linux (x86_64 + arm64)** and **macOS Apple Silicon**; Intel Mac uses the source install below.

```bash
# example — pick the asset matching your machine
tar -xzf agensrc-0.1.0-aarch64-apple-darwin.tar.gz   # or *-unknown-linux-gnu
chmod +x agensrc-*/agensrc && sudo mv agensrc-*/agensrc /usr/local/bin/
agensrc --version
```

### From source

Requires a Rust toolchain and `git` on `PATH`.

```bash
git clone https://github.com/ismail-rt/agensrc-git.git
cd agensrc-git
cargo install --path crates/agensrc
```

### MCP (Cursor / Claude / any MCP host)

From a clone (or after `npm install -g agensrc-mcp` when published):

```bash
cd mcp && npm install
export AGENSRC_BIN=/usr/local/bin/agensrc
node src/index.js
```

Cursor MCP config (point `args` at this repo’s `mcp/src/index.js`, or use `agensrc-mcp` on PATH):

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

---

## 60-second try (no hooks)

Does **not** change git hooks or block `git commit`.

```bash
cd your-git-repo

agensrc map
# builds / refreshes the code graph (soft-inits .agensrc if needed)

agensrc ask callers charge
agensrc ask search AuthService
agensrc ask what-changed
```

Or run the fixture demo: `./examples/run-semantic-break.sh`

---

## When you want enforcement

```bash
agensrc init --enforce
# policy on · commit-msg + pre-push · Cursor/Claude harness files

agensrc begin --goal "Fix auth timeout" --agent my-agent --json
# → intent_id, session_id

agensrc claim --agent my-agent --intent <intent_id> --path src/auth.rs
# edit under lease; prefer ask over grep

agensrc merge-check
agensrc land --intent <intent_id> --session <session_id>
agensrc verify --range HEAD
```

Do **not** use bare `git commit` when policy is on. Land only through `agensrc land` (or MCP `agensrc_land`).

```mermaid
flowchart TD
  initNode["agensrc init --enforce"]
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

Soft `agensrc init` (no `--enforce`) only creates the store with policy **off**.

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

### Ask instead of grep

```bash
agensrc ask search AuthService
agensrc ask entity charge
agensrc ask callers charge
agensrc ask callees charge
agensrc ask imports src/auth.rs
agensrc ask importers src/auth.rs
agensrc ask what-changed
agensrc ask owners src/auth.rs
```

### Default enforce policy

```toml
# .agensrc/policy.toml  (after init --enforce)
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
./examples/run-semantic-break.sh
```

Covers lease collision, bare-commit block, signature hard-break (`textual_clean` + `ok: false`), dual land, verify, and soft-init allowing bare commits. Details: [benches/README.md](benches/README.md).

---

## Docs

| Doc | Contents |
|-----|----------|
| [docs/vision.md](docs/vision.md) | Mission, problem stack, principles |
| [docs/protocol.md](docs/protocol.md) | Full agent lifecycle + CLI/MCP contract |
| [docs/object-model.md](docs/object-model.md) | Intent, Session, Entity, Lease, Evidence |
| [docs/upstream-git.md](docs/upstream-git.md) | How agensrc relates to git itself |
| [AGENTS.md](AGENTS.md) | Short rules for agents working in this repo |
| [mcp/README.md](mcp/README.md) | MCP server + Cursor config |

---

## License

[MIT](LICENSE)
