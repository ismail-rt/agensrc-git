# Agensrc Agent Protocol

Open protocol for coding agents. CLI (`agensrc …`) and MCP tools share the same names.

## Identity

Every mutating call should include:

- `agent_id` — stable id for the agent/session harness (e.g. `agensrc/cli`, `claude-code/main`)
- `intent_id` — after `begin`

## Lifecycle (mandatory)

```
init → map → begin → claim → edit… → evidence → merge-check → land → verify
```

### 1. `init` / `hooks install`

Attach agensrc. Creates `.agensrc/`, default policy **on**, installs:

- `.agensrc/hooks/commit-msg` + `pre-push` via `core.hooksPath`
- `.cursor/hooks.json` and `.claude/settings.json`

### 2. `map` / `ask`

- `map` — incremental tree-sitter graph refresh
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

### 7. `merge-check`

Vs target branch (`@{upstream}` / main):

- 3-way textual `merge-tree`
- Signature declaration diffs (fail when external callers break)
- Proto / SQL / OpenAPI / lockfile-major contract diffs
- Foreign lease overlap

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

`agensrc verify --range <rev-range>` checks trailers. Used by pre-push and CI.

## Multi-agent primitives

| Call | Behavior |
|------|----------|
| `claim` | Lease with fail/serialize policy |
| `serialize` | Return `wait_for` on overlap |
| `commute-check` | Disjoint after graph expansion |
| `repair` | Advice after merge-check failure |

## History (truthful)

| Call | Behavior |
|------|----------|
| `history.log` / `blame` | Refuse on shallow clones |
| `history.status` | Reports shallow / partial clone state |

## Enforcement

Default `.agensrc/policy.toml`:

```toml
require_agensrc_land = true
block_bare_git_commit = true
allow_force = false
allow_skip_evidence = false
```

Agents must use `agensrc land` (or MCP `agensrc_land`). Bare `git commit` fails commit-msg when policy is on.
