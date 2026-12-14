# Agensrc Object Model

All objects are content-addressable where practical. IDs are hex-encoded SHA-256 prefixes (full digests stored in the index).

## Intent

Goal of work plus lifecycle state.

| Field | Type | Description |
|-------|------|-------------|
| `id` | string | Content id |
| `goal` | string | What success means |
| `status` | `open` \| `achieved` \| `abandoned` \| `superseded` | Lifecycle |
| `acceptance` | string[] | Acceptance criteria |
| `constraints` | string[] | Hard constraints |
| `created_at` | RFC3339 | Creation time |
| `updated_at` | RFC3339 | Last update |
| `session_ids` | string[] | Linked sessions |
| `agent_id` | string | Owning agent identity |

## Session

Full agent provenance for one stretch of work toward an intent.

| Field | Type | Description |
|-------|------|-------------|
| `id` | string | Content id |
| `intent_id` | string | Parent intent |
| `agent_id` | string | Agent / harness id |
| `model` | string | Model name if known |
| `provider` | string | Provider if known |
| `goal_summary` | string | Short goal |
| `events` | Event[] | Ordered provenance events |
| `files_touched` | string[] | Paths |
| `tokens_in` | u64 | Optional |
| `tokens_out` | u64 | Optional |
| `cost_usd` | f64 | Optional |
| `started_at` / `ended_at` | RFC3339 | Window |

### Event

`{ "kind": "explore"|"edit"|"tool"|"verify"|"note", "at": "...", "detail": "...", "path": "..." }`

## Entity

A code symbol or module node in the graph.

| Field | Type | Description |
|-------|------|-------------|
| `id` | string | `path:name:kind` stable key |
| `path` | string | File path |
| `name` | string | Symbol name |
| `kind` | `function` \| `class` \| `struct` \| `trait` \| `interface` \| `type` \| `module` \| `other` | |
| `start_line` / `end_line` | u32 | Span |
| `language` | string | Detected language |

Edges: `calls`, `defines`, `imports`, `owned_by` (path ownership).

## Lease

Exclusive claim while work is in flight.

| Field | Type | Description |
|-------|------|-------------|
| `id` | string | Lease id |
| `agent_id` | string | Holder |
| `intent_id` | string | Related intent |
| `paths` | string[] | Path globs / exact paths |
| `symbols` | string[] | Entity ids |
| `expires_at` | RFC3339 | Expiry |
| `created_at` | RFC3339 | |

Overlapping active leases on the same path/symbol are rejected.

## Evidence

Verification bound to an intent before land.

| Field | Type | Description |
|-------|------|-------------|
| `id` | string | |
| `intent_id` | string | |
| `command` | string | What ran |
| `exit_code` | i32 | |
| `passed` | bool | |
| `summary` | string | Short output summary |
| `at` | RFC3339 | |

## Patch / Changeset

File- and entity-level transform relative to a base commit.

| Field | Type | Description |
|-------|------|-------------|
| `base_commit` | string | Git OID |
| `paths` | string[] | Changed paths |
| `entities` | string[] | Touched entity ids |
| `summary` | string | Human/agent summary |

Independent patches (disjoint paths/symbols) are treated as **commutative** for land ordering.

## Land

Gated promotion to git.

Requirements:

1. Intent status → `achieved` (or explicit abandon path)
2. Leases held by landing agent cover changed paths (or released after check)
3. Evidence gates configured for the repo pass
4. Semantic merge-check vs target branch passes (or override with reason)
5. Result: ordinary git commit with agensrc trailers + optional notes
