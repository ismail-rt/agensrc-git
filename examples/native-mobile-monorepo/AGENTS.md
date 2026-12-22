# Native mobile monorepo: agent instructions

Project notes go above the managed block; agensrc owns only what is between its markers.

- iOS: `ios/` (SwiftPM). Android: `android/` (Gradle). Shared contract: `schemas/`, `fixtures/`.
- A feature that changes on one platform needs the other platform updated, or a `not_started` / `not_applicable` entry in `.agensrc/features.yaml`.

<!-- agensrc:codex:begin v1 -->
## agensrc (managed block)

This repository uses [agensrc](https://github.com/ismail-rt/agensrc-git) on top of git.
`agensrc codex remove` deletes this block; edit outside the markers.

1. **Navigate with the graph**: `agensrc map` when stale, then `agensrc ask search|entity|callers|callees|references|imports <name>` before repo-wide grep. `agensrc ask diagnostics` lists what the analysis could not parse (Swift/Kotlin are syntax-level).
2. **Claim before editing**: `agensrc begin --goal "…" --agent <id> --harness codex`, then `agensrc claim --agent <id> --intent <intent> --path <files>`. Leases are shared across every git worktree of this repo, so a parallel Codex worktree sees your claim. On conflict read `conflict.suggestion` (`--json`); serialize or pick disjoint paths. Do not `--force`.
3. **Own your worktree**: in a new linked worktree run `agensrc worktree register --bootstrap` (copies the policy) and `agensrc hooks install` if `agensrc worktree status` warns about hooks. `agensrc worktree conflicts` shows overlapping edits across worktrees.
4. **Project files are hot spots**: `*.xcodeproj/project.pbxproj`, `Package.resolved`, Gradle lockfiles and version catalogs are flagged as hot resources; keep their leases short and land them alone.
5. **Evidence is real or it is nothing**: `agensrc evidence xcode build|test|analyze` and `agensrc evidence gradle build|test|lint|connected-test` run the actual toolchain. Exit 0 is a verified pass; exit 1 a failure; exit 3 means *not verified* (toolchain missing, no tests ran, source changed). `agensrc evidence list --intent <id>` shows freshness: edits after a run make it stale.
6. **Check, then land**: `agensrc merge-check` (Swift/Kotlin `api_changes` list breaking vs risk), then `agensrc land --intent … --session …`. If `agensrc policy` shows `require_agensrc_land = true`, never run a bare `git commit`.
7. **If interrupted** (crash, closed terminal, context limit): `agensrc session recover` lists unfinished intents; `--resume <intent>` continues, `--abandon <intent>` releases leases. Working-tree files are never touched by recovery.
8. Keep leases alive on long tasks: `agensrc agents heartbeat --agent <id>`.

Verification honesty: a missing toolchain (Xcode, Gradle, Android SDK) or a skipped test is reported as `unavailable`/`skipped`, never as a pass.
<!-- agensrc:codex:end -->
