# Agensrc Agent Protocol

Open protocol for coding agents. All operations are available via CLI (`agensrc …`) and MCP tools with the same names.

## Identity

Every mutating call should include:

- `agent_id` — stable id for the agent/session harness (e.g. `cursor/composer`, `claude-code/main`)
- `intent_id` — after `intent.create` / `begin`

## Lifecycle

```
init → map → begin(intent) → lease.claim → edit… → evidence.run → merge-check → land → end
```

### 1. `init`

Attach agensrc to a git repo. Creates `.agensrc/`.

### 2. `map` / `ask`

- `map` — refresh code graph
- `ask search|entity|callers|owners|contracts|what-changed` — navigate without dumping the tree

### 3. `begin`

Create or resume an **Intent** + **Session**. Returns `intent_id` and `session_id`.

### 4. `lease.claim` / `lease.release`

Claim paths/symbols before edit. Overlap → error with conflicting agent/intent.

### 5. Session events

`session.event` — record explore/edit/tool/verify notes (optional but recommended).

### 6. `evidence.run`

Run configured gate commands; store Evidence objects.

### 7. `merge-check`

Compare working tree / branch against target: textual git merge + entity/contract heuristics.

### 8. `land`

Create a git commit with trailers:

```
Intent: …
Status: achieved
Session: sha256:…
Evidence: …
Blast-Radius: …
Leases: …
Agents: …
```

### 9. `end`

Close session; release remaining leases if still held.

## Multi-agent primitives

| Call | Behavior |
|------|----------|
| `claim` | Alias of lease.claim with wait/fail policy |
| `serialize` | If overlap, return `wait_for: <lease_id>` |
| `commute-check` | True if two intents touch disjoint paths/symbols |
| `repair` | After conflict: suggest rebase target + overlapping entities |

## History (truthful)

| Call | Behavior |
|------|----------|
| `history.log` | Refuses if shallow and depth insufficient |
| `history.blame` | Refuses if shallow boundary would lie |
| `history.status` | Reports clone depth / filter state |

## Enforcement

Repos may enable `.agensrc/policy.toml`:

```toml
require_agensrc_land = true
block_bare_git_commit = true  # via hooks/pre-commit
```

Agents must use `agensrc land` (or MCP `land`) when policy is on.
