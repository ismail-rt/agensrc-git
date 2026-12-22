# Worktree coordination

Several agents (for example parallel Codex tasks) often work in separate `git worktree`s of one repository. Before this change each worktree had its own `.agensrc/index.db`, so leases were invisible across worktrees. Now leases, agents and the worktree registry live in **one shared SQLite database**.

> Scope: **one machine**. The database sits in the git common dir, so every worktree of the same repository *on the same filesystem* shares it. It does not coordinate across machines, containers with separate volumes, or separate clones. Those still serialize through git (merge-check at land time). Nothing here claims distributed coordination.

## Where state lives

| State | Location | Shared by worktrees |
|-------|----------|---------------------|
| Code graph, intents, sessions, evidence | `<worktree>/.agensrc/index.db` | no (per worktree) |
| Leases, agents, worktree registry | `<git-common-dir>/agensrc/coord.db` (WAL) | **yes** |
| Policy, hooks | `<worktree>/.agensrc/{policy.toml,hooks/}` | no (checked out with the repo if tracked) |

`<git-common-dir>` is `.git` in the main worktree; linked worktrees resolve it through `git rev-parse --git-common-dir`. A repository without git discovery falls back to `.agensrc/coord.db`.

## Correctness

- **Atomic claim.** `claim` runs `find conflicts` and `insert lease` in one `BEGIN IMMEDIATE` transaction with a 10 s busy timeout. Tests: 8 threads and 9 processes across 3 worktrees race for one path; exactly one wins.
- **Modes.** `exclusive_write` (default) conflicts with any overlapping lease of another agent *or another worktree*. `shared_read` leases are compatible with each other but still conflict with an exclusive writer. The same agent id in the same worktree never conflicts with itself (backward compatible); the same agent id in a *different* worktree does.
- **Resource kinds.** `path`, `symbol`, plus inferred `generated_project` (`*.xcodeproj/project.pbxproj`, `*.xcworkspace`), `lockfile` (`Package.resolved`, `Podfile.lock`, `gradle.lockfile`, `Cargo.lock`, npm/yarn/pnpm), `build_config` (`libs.versions.toml`, `settings.gradle(.kts)`, `gradle.properties`), `feature_manifest`, `schema`. Conflicts on these report `hot_resources` and advise serializing; claims get a warning.
- **Liveness.** Each lease carries `heartbeat_at`. `agensrc agents heartbeat --agent A [--extend-secs N]` refreshes it. A holder is `active`, `stale` (no heartbeat for `heartbeat_timeout_secs`, default 900), or `orphaned` (its registered worktree directory no longer exists). This is heartbeat based, not OS process liveness.
- **No silent steals.** A stale or orphaned holder **still blocks** until you pass `--reclaim-stale` (only succeeds when *all* blockers are non-active) or run `worktree cleanup --apply`. An active holder is never reclaimed.
- **Cleanup is coordination-only.** `worktree cleanup` is a dry run unless `--apply`; it deletes registry/agent/lease rows (and expired leases). It never edits or deletes files and never runs `git worktree remove|prune`.
- **Hooks are per worktree.** `core.hooksPath` is the relative path `.agensrc/hooks`, so a linked worktree without that directory silently skips the commit-msg hook. `worktree status` and `codex doctor` warn about it (`hooks_missing`); fix with `agensrc hooks install`.

## Commands

```bash
agensrc worktree list                 # all git worktrees + leases/agents/enforcement
agensrc worktree status               # this worktree: own leases, others', conflicts, warnings
agensrc worktree register [--bootstrap]  # record this worktree; --bootstrap copies the main policy.toml if absent
agensrc worktree conflicts            # lease_overlap | dirty_overlap | lease_vs_dirty across worktrees
agensrc worktree cleanup [--apply] [--include-stale]

agensrc agents list|status [--agent A]
agensrc agents heartbeat --agent A [--intent I] [--extend-secs N]

agensrc leases list [--agent A] [--mine]
agensrc leases reclaim [--apply]      # release leases of orphaned/stale holders

agensrc claim --agent A --intent I --path P [--mode shared_read] [--resource-kind K] [--reclaim-stale]
```

All support `--json`. A refused claim with `--json` prints on stdout:

```json
{"error":"lease_conflict","conflict":{"other_agent_id":"A","other_worktree_path":"/repo",
 "other_branch":"main","other_mode":"exclusive_write","holder_status":"active",
 "overlapping_paths":["src/a.rs"],"hot_resources":[],"suggestion":"serialize: wait for the holder ..."}}
```

and exits 1 (the human message goes to stderr).

`worktree conflicts` kinds:

- `lease_overlap`: two worktrees hold overlapping exclusive leases.
- `dirty_overlap`: the same file is modified (uncommitted) in two worktrees, leased or not.
- `lease_vs_dirty`: a file is modified in one worktree while another worktree holds an exclusive lease on it.

## Schema and migration

`index.db` `schema_version` is now `3`. On the first open, unexpired rows of the old per-worktree `leases` table are **moved** into `coord.db` (stamped with the current worktree id, `exclusive_write`, `path`); `meta.leases_migrated_at` makes this idempotent. The old table is left in place, empty. `coord.db` has its own `schema_version` (`1`). Older binaries opening a v3 index would not see the shared leases; use one version per repo.

`Lease` JSON gained `worktree_id`, `mode`, `resource_kind`, `heartbeat_at`, `branch` (all defaulted when reading old data). `ClaimResult` gains optional `reclaimed` and `warnings`. `merge-check` ignores a lease only when it is the same agent **and** the same worktree, and ignores `shared_read` leases.

## Limits

- Same machine, same filesystem only. SQLite WAL on network filesystems (NFS/SMB) is unsupported.
- Worktree ids are the hash of the canonical path; moving a worktree directory registers it as a new one (the old row is reported as orphaned).
- Stale detection needs agents to heartbeat; an agent that never heartbeats is `stale` after the timeout even if alive. Raise `heartbeat_timeout_secs` in `policy.toml` for slow tasks.
- Landing in one worktree releases only that worktree's leases for the intent.
