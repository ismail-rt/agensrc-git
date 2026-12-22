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
| `id` | string | `{path}#{qualified}#{kind}@{start_byte}` |
| `path` | string | File path |
| `name` | string | Symbol name |
| `qualified_name` | string | e.g. `Type::method` |
| `signature` | string | Declaration line |
| `kind` | `function` \| `class` \| `struct` \| `trait` \| `interface` \| `type` \| `module` \| `other` | |
| `start_line` / `end_line` | u32 | Span |
| `start_byte` / `end_byte` | u32 | Byte range |
| `parent_id` | string? | Containing entity |
| `language` | string | Detected language |

Edges: `calls`, `defines`, `imports`, `references`. Owners from `CODEOWNERS` when present.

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
| `worktree_id` | string | Worktree that holds it (empty on pre-schema-3 leases) |
| `mode` | `exclusive_write` \| `shared_read` | Default `exclusive_write` |
| `resource_kind` | string | `path`, `symbol`, `schema`, `feature`, `generated`, `lockfile`, `build_config` |
| `heartbeat_at` | RFC3339? | Last liveness signal; absent means `created_at` |
| `branch` | string? | Branch checked out in the holder's worktree |

Overlapping active leases on the same path/symbol are rejected (a `shared_read` lease only conflicts with an `exclusive_write` holder).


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
| `provider` | string? | `xcode`, `gradle`; absent for `evidence --command` records |
| `kind` | string? | `build`, `test`, `analyze`, `lint`, `connected-test` |
| `status` | string? | `build_passed`, `tests_passed`, `analysis_clean`, `lint_passed` (passes); `build_failed`, `tests_failed`, ... (failures); `unavailable`, `skipped`, `no_tests_run`, `stale` (not verified) |
| `snapshot` | object? | `SnapshotRef`: HEAD plus a digest of changed non-build files. Evidence is *fresh* only while the tree still matches |
| `details`, `artifacts`, `duration_ms` | | Parsed test counts / failures, result bundles, runtime |

Only the four pass statuses count as verification. Secrets are redacted from `summary` and `details`.

## Session additions

`harness` (`codex`, `cursor`, `claude-code`), `worktree_id`, `branch` and the starting `HEAD` are recorded so `session recover` can tell a resumable session from one whose branch moved.

## Declaration facts (Swift, Kotlin)

`Entity.facts` (`DeclFacts`) carries structured declaration data (access and effective access, parameters with labels/defaults, return type, async/throws, generics, inherited types, annotations, tags, `confidence: "syntax"`). Other languages keep the first-line `signature` only. `merge-check` turns fact changes into `api_changes` (`kind`, `severity`, `confidence`).

## Feature manifest and policy (files, not store objects)

`.agensrc/features.yaml` (parity), `.agensrc/evidence.toml` (provider settings) and `.agensrc/policy.toml` profiles / `[[impact]]` rules are plain committed files; see [feature-parity.md](feature-parity.md), [build-evidence.md](build-evidence.md), [policy-profiles.md](policy-profiles.md).

## Land

Gated promotion to git.

Requirements:

1. Intent status → `achieved`
2. Leases held by landing agent cover all dirty paths (when `require_agensrc_land`)
3. Evidence gates configured for the repo pass (unless `allow_skip_evidence`)
4. Semantic merge-check vs target branch passes (unless `allow_force`)
5. Result: ordinary git commit with Intent **id** trailers + `refs/notes/agensrc`

Independent work (disjoint paths/symbols after graph expansion) is treated as **commutative** for land ordering.
