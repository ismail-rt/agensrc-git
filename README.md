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

Languages indexed today: **Rust, Python, TypeScript/TSX, JavaScript, Go, Swift, Kotlin/KTS** (regex fallback only if parse fails). Swift and Kotlin are syntax-level; see [docs/language-support.md](docs/language-support.md). `agensrc languages` prints the live matrix.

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

## Native mobile and Codex

Everything below is **opt-in and additive**: a repository that changes nothing keeps its previous behaviour, hooks, policy and JSON output (a test compares old output keys against the pre-change binary). Soft `map`/`ask` never need `init --enforce`.

| Need | Command | Guide |
|------|---------|-------|
| Swift / Kotlin awareness | `agensrc map`, `ask`, `merge-check` (classified `api_changes`), `languages` | [language-support.md](docs/language-support.md) |
| Codex setup (project files only, never `~/.codex`) | `agensrc codex setup\|status\|doctor\|remove`, `init --codex` | [codex-integration.md](docs/codex-integration.md) |
| Parallel agents in linked worktrees | `claim`, `worktree list\|conflicts`, `leases list`, `agents heartbeat` | [worktree-coordination.md](docs/worktree-coordination.md) |
| Real Xcode / Gradle results bound to the tree | `evidence xcode build\|test\|analyze`, `evidence gradle build\|test\|lint\|connected-test` | [build-evidence.md](docs/build-evidence.md) |
| Shared JSON Schema breaking changes | `schema discover\|validate\|diff\|compatibility\|impact` | [schema-compatibility.md](docs/schema-compatibility.md) |
| iOS/Android feature parity | `parity init\|status\|check\|diff\|report`, `.agensrc/features.yaml` | [feature-parity.md](docs/feature-parity.md) |
| Policy profiles and evidence rules | `policy profiles\|explain`, `profile = "pull_request"` | [policy-profiles.md](docs/policy-profiles.md) |
| Interrupted agent sessions | `session recover [--resume\|--abandon]` | [codex-integration.md](docs/codex-integration.md) |
| CI | GitHub Actions / GitLab examples | [ci/examples](ci/examples/README.md) |

Try it: [examples/native-mobile-monorepo](examples/native-mobile-monorepo/README.md) has eight reproducible demos (`run-all.sh`).

**Codex.** `agensrc codex setup` adds a managed block to the repo's `AGENTS.md` and a project `.codex/config.toml` MCP entry; `agensrc codex remove` takes both out again. **MCP.** The same `agensrc-mcp` server works for Codex, Cursor and Claude; see [mcp/README.md](mcp/README.md).

**Migration.** Upgrading is automatic and one-way for a repo: the first run migrates the local index to schema 3 and moves unexpired leases into a store in the git common dir (`<git-common-dir>/agensrc/coord.db`) so linked worktrees share them. Use one agensrc version per repository, because an older binary does not see those shared leases. Policy files from before keep their meaning. Rollback: `git checkout` the old binary, `agensrc init` re-creates a local index.

**Troubleshooting.**

| Symptom | Cause / fix |
|---------|-------------|
| Evidence command exits **3** | Not verified: toolchain missing, no tests ran, or the tree changed during the run. Read the `status`/`reason`; never treat it as a pass |
| Evidence shows `stale` | A file changed after the run. Re-run the provider |
| `parity check` says a symbol is not in the index | Run `agensrc map`, or the symbol was renamed |
| Schema result `unknown`/`unsupported` | The schema uses remote `$ref`s or keywords agensrc does not model; see the caveats in the output |
| `lease_conflict` from another worktree | Output names holder, branch and worktree; serialize, pick disjoint paths, or wait for the heartbeat to go stale |
| `codex doctor` fails on hooks | Only with enforcement on: `agensrc hooks install` in that worktree |
| Policy warning "unknown profile" | Valid profiles: advisory, development, pull_request, release |

**Limitations (read these).** Swift/Kotlin analysis is syntax-level (no type resolution; call edges are name-based). The Xcode provider has been run on real Xcode (macOS package and iOS simulator). The Gradle provider has been run on real Gradle (JVM tests, Android unit tests and lint, and connected tests on an emulator). Codex CLI 0.174.0 loaded the project MCP server after trust and a logged-in turn called `agensrc_ask`. Worktree coordination is single-machine. Parity is a manifest check, not a test result. Schema analysis covers local `$ref`s only. The CI examples have not been run on hosted runners. v0.1.0 is still the latest published release and does not include the native-mobile commands. Full status: [docs/implementation-progress.md](docs/implementation-progress.md) and [docs/implementation-report.md](docs/implementation-report.md).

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
examples/native-mobile-monorepo/run-all.sh   # Swift/Kotlin/schema/parity/worktree/Codex demos
```

Covers lease collision, bare-commit block, signature hard-break (`textual_clean` + `ok: false`), dual land, verify, and soft-init allowing bare commits. Details: [benches/README.md](benches/README.md).

---

## Docs

| Doc | Contents |
|-----|----------|
| [docs/vision.md](docs/vision.md) | Mission, problem stack, principles |
| [docs/protocol.md](docs/protocol.md) | Full agent lifecycle + CLI/MCP contract |
| [docs/object-model.md](docs/object-model.md) | Intent, Session, Entity, Lease, Evidence |
| [docs/mobile-development-roadmap.md](docs/mobile-development-roadmap.md) | Native mobile + Codex design, phases, limits |
| [docs/language-support.md](docs/language-support.md) | Language matrix; what syntax-level means |
| [docs/codex-integration.md](docs/codex-integration.md) | Codex setup, doctor, session recovery |
| [docs/worktree-coordination.md](docs/worktree-coordination.md) | Shared leases across linked worktrees |
| [docs/build-evidence.md](docs/build-evidence.md) | Xcode and Gradle evidence |
| [docs/schema-compatibility.md](docs/schema-compatibility.md) | JSON Schema compatibility |
| [docs/feature-parity.md](docs/feature-parity.md) | `.agensrc/features.yaml` and parity |
| [docs/policy-profiles.md](docs/policy-profiles.md) | Profiles and impact rules |
| [docs/implementation-progress.md](docs/implementation-progress.md) / [implementation-report.md](docs/implementation-report.md) | Per-phase status and final report |
| [ci/examples](ci/examples/README.md) | CI workflow examples |
| [docs/upstream-git.md](docs/upstream-git.md) | How agensrc relates to git itself |
| [AGENTS.md](AGENTS.md) | Short rules for agents working in this repo |
| [mcp/README.md](mcp/README.md) | MCP server + Cursor config |

---

## License

[MIT](LICENSE)
