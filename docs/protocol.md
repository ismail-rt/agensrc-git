# Agensrc Agent Protocol

Open protocol for coding agents. CLI (`agensrc …`) and MCP tools share the same names.

## Identity

Every mutating call should include:

- `agent_id` — stable id for the agent/session harness (e.g. `agensrc/cli`, `claude-code/main`)
- `intent_id` — after `begin`

## Lifecycle

**Try (no enforcement):**

```
map → ask
```

`map` / `ask` soft-init `.agensrc` if missing (policy **off**, no hooks). Bare `git commit` still works.

**Enforce (mandatory agent land path):**

```
init --enforce → map → begin → claim → edit… → evidence → merge-check → land → verify
```

### 1. `init` / `hooks install`

- `agensrc init` — create `.agensrc/` + soft policy (`require_agensrc_land = false`, `block_bare_git_commit = false`). Does **not** install hooks.
- `agensrc init --enforce` — enforce-on policy + install hooks:
  - `.agensrc/hooks/commit-msg` + `pre-push` via `core.hooksPath`
  - `.cursor/hooks.json` and `.claude/settings.json`
- `agensrc hooks install` — install hooks; if `policy.toml` is missing, write enforce-on defaults (does not overwrite an existing policy file).

### 2. `map` / `ask`

- `map` — incremental tree-sitter graph refresh (soft-inits store if needed)
- `ask search|entity|callers|callees|references|imports|importers|owners|contracts|what-changed`

Prefer `ask` over blind repo-wide grep.

### 3. `begin`

Create **Intent** + **Session**. Returns `intent_id` and `session_id`.

### 4. `claim` / `lease.release`

Claim paths/symbols before edit. Overlap → error. Globs match both directions (`src/**` ↔ `src/lib.rs`).

### 5. Session events

`session event` — record explore/edit/tool/verify notes.

### 6. `evidence`

Run gate commands; store Evidence. Required when `evidence_commands` is set and policy is on.

Provider evidence (`evidence xcode|gradle ...`) runs the real toolchain and stores an Evidence record bound to a snapshot of the working tree. Statuses `build_passed`, `tests_passed`, `analysis_clean`, `lint_passed` are passes; `unavailable`, `skipped`, `no_tests_run`, `stale` exit 3 (**not verified**); failures exit 1. Editing the tree afterwards makes the record `stale`. See [build-evidence.md](build-evidence.md).

### 7. `merge-check`

Vs target branch (`@{upstream}` / main):

- 3-way textual `merge-tree`
- Signature declaration diffs (fail when external callers break)
- Proto / SQL / OpenAPI / lockfile-major contract diffs
- Foreign lease overlap
- Swift / Kotlin `api_changes` (classified `breaking` / `risk`, `confidence: syntax`), see [language-support.md](language-support.md)
- Opt-in: JSON Schema compatibility reports (`schema_compat`), feature parity gate and `[[impact]]` evidence rules at `land` (policy profiles), see [policy-profiles.md](policy-profiles.md)

### 8. `land`

Git commit with trailers (Intent = **id**):

```
Intent: <intent_id>
Status: achieved
Session: <session_id>
Evidence: <cmd:exit:id>; …
Blast-Radius: …
Leases: …
Agents: <agent_id>
```

`--force` / `--skip-evidence` denied unless policy allows.

### 9. `verify`

`agensrc verify --range <rev-range>` checks trailers. Used by pre-push and CI. When policy sets `schema_compat` to `warn` or `block`, verify also runs merge-check and fails if that gate fails. When `parity` or `[[impact]]` rules are on, verify evaluates those too.

## Multi-agent primitives

| Call | Behavior |
|------|----------|
| `claim` | Lease with fail/serialize policy |
| `serialize` | Return `wait_for` on overlap |
| `commute-check` | Disjoint after graph expansion |
| `repair` | Advice after merge-check failure |

Leases are stored in `<git-common-dir>/agensrc/coord.db`, so every linked worktree of a repository shares them. `claim --mode shared_read` takes a read lease; holders heartbeat (`agents heartbeat`) and a lease whose holder went silent is reported `stale` and can be taken over with `--reclaim-stale`. `worktree list|status|conflicts|cleanup` show the cross-worktree picture. Single machine only: see [worktree-coordination.md](worktree-coordination.md).

## Recovery

`session recover` lists unfinished intents (`resumable`, `expired`, ...); `--resume <intent>` opens a continuation session (optionally `--reclaim` expired leases); `--abandon <intent>` releases leases. Neither touches working-tree files. See [codex-integration.md](codex-integration.md).

## Native mobile surface

| Area | Calls |
|------|-------|
| Codex | `init --codex`, `codex setup`, `codex status`, `codex doctor`, `codex remove` (project files only) |
| Evidence | `evidence xcode <build, test, analyze>`, `evidence gradle <build, test, lint, connected-test>`, `evidence list`, `evidence ... status` |
| Schema | `schema discover`, `validate`, `diff`, `compatibility`, `impact` |
| Parity | `parity init`, `list`, `status`, `check`, `diff`, `report`, `feature` |
| Policy | `policy`, `policy profiles`, `policy explain` |

Most of them are also MCP tools (`agensrc_*`); read-only tools carry `readOnlyHint`. Codex project-file setup (`codex setup` / `remove`) stays a CLI step. See [mcp/README.md](../mcp/README.md).

## History (truthful)

| Call | Behavior |
|------|----------|
| `history.log` / `blame` | Refuse on shallow clones |
| `history.status` | Reports shallow / partial clone state |

## Enforcement

Soft (default `agensrc init` / auto soft-init from `map`):

```toml
require_agensrc_land = false
block_bare_git_commit = false
allow_force = false
allow_skip_evidence = false
```

Enforce (`agensrc init --enforce`):

```toml
require_agensrc_land = true
block_bare_git_commit = true
allow_force = false
allow_skip_evidence = false
```

When policy is on, agents must use `agensrc land` (or MCP `agensrc_land`). Bare `git commit` fails commit-msg.
