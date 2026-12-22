# Codex integration

agensrc works with any agent that can run a shell command. For OpenAI Codex it adds **project-scoped** setup that never touches your global Codex configuration.

> Verification status: `agensrc init --codex`, `codex setup/status/doctor/remove` were run against Codex CLI 0.174.0. With an isolated `CODEX_HOME`, Codex loaded the project `[mcp_servers.agensrc]` entry only after that project was marked trusted; an untrusted project skipped `.codex/config.toml`, matching Codex's documented trust rule. A logged-in Codex turn then called MCP `agensrc_ask` (`query=search`, `Greeter`) and received indexed Swift entities. Trust for that run was written only into the isolated `CODEX_HOME`; `~/.codex/config.toml` was unchanged. Node MCP tests still use a fake `AGENSRC_BIN`.

## Setup

```bash
agensrc codex setup --dry-run   # show what would change
agensrc codex setup             # soft-init if needed, AGENTS.md block, .codex/config.toml
agensrc init --codex            # same, as part of init (add --enforce for hooks + land policy)
agensrc codex status            # read-only
agensrc codex doctor            # read-only checks; exits 1 on failures
agensrc codex remove            # removes only what setup added
```

What `setup` writes (nothing else):

| File | Change |
|------|--------|
| `AGENTS.md` | A block between `<!-- agensrc:codex:begin v1 -->` and `<!-- agensrc:codex:end -->`. Created if the file is missing, appended if present, refreshed in place if the block is outdated. Content outside the markers is preserved byte for byte. |
| `.codex/config.toml` | A block between `# agensrc:codex:begin v1` and `# agensrc:codex:end` defining `[mcp_servers.agensrc]` (command `agensrc-mcp`, override with `--mcp-command`). If you already define `[mcp_servers.agensrc]` yourself it is left alone. |
| `.agensrc/` | Soft init only when not initialized (policy off, no hooks). `setup` never enables enforcement; use `init --enforce`. |

Guarantees (tested): idempotent; `--dry-run` writes nothing; `remove` restores the original text (a file is deleted only if the block was all it contained); an unterminated marker is reported (`skip`/`corrupt`) and never rewritten; `~/.codex` and `$CODEX_HOME` are never written (`status` only reads the global `config.toml` to report whether it mentions agensrc, and never prints it).

Codex loads project-level `.codex/config.toml` only for projects you have marked as trusted. Per-user MCP configuration, if you prefer it, stays your decision: add the same `[mcp_servers.agensrc]` table to `~/.codex/config.toml` yourself.

## What Codex sees

The AGENTS.md block tells Codex to: navigate with `agensrc ask`, `begin` + `claim` before editing, register new worktrees, treat project files (`project.pbxproj`, lockfiles) as hot spots, run `merge-check` and `land`, recover with `session recover`, and heartbeat on long tasks. It is conditional on policy: bare `git commit` is only forbidden when `agensrc policy` shows `require_agensrc_land = true`.

Codex has no pre-tool hook equivalent to Cursor's `beforeShellExecution`, so agensrc does not install one for it. Commit blocking relies on the git `commit-msg` / `pre-push` hooks from `agensrc hooks install`, which apply regardless of harness, but only in worktrees that have `.agensrc/hooks` (see [worktree-coordination.md](worktree-coordination.md)).

## MCP tools

`agensrc-mcp` (in `mcp/`) wraps the CLI. Tools are annotated for clients that honor MCP hints.

| Tool | Hint | Notes |
|------|------|-------|
| `agensrc_ask`, `agensrc_map`, `agensrc_languages`, `agensrc_blast_radius`, `agensrc_history_status`, `agensrc_serialize`, `agensrc_commute_check`, `agensrc_merge_check`, `agensrc_repair`, `agensrc_verify` | read-only | `ask` gained `diagnostics`; `map` refreshes only the local index |
| `agensrc_worktree_status`, `agensrc_worktree_list`, `agensrc_worktree_conflicts`, `agensrc_leases_list`, `agensrc_agents_list`, `agensrc_codex_status` | read-only | cross-worktree views |
| `agensrc_init`, `agensrc_begin`, `agensrc_claim`, `agensrc_session_event`, `agensrc_evidence`, `agensrc_agents_heartbeat`, `agensrc_session_recover` | mutating | `claim` takes `mode`, `resource_kind`, `reclaim_stale`; `begin` takes `harness`; `session_recover` is a read-only scan unless `resume`/`abandon` is passed |
| `agensrc_land` | destructive | refuses `force` when policy requires land |

A failed command returns `isError` with stderr **and** the structured JSON from stdout (for example the lease conflict with `suggestion`). The server uses `repo` or its working directory, so launch it from the project root. Test with `cd mcp && npm test`.

## Interrupted sessions

```bash
agensrc session recover                       # list unfinished intents: state, last event, uncovered edits
agensrc session recover --resume <intent> [--reclaim]
agensrc session recover --abandon <intent>
agensrc session recover --rebuild             # re-import .agensrc/sessions/*.json after index.db loss
```

States: `resumable` (live leases), `leases_expired`, `stale_holder`, `no_leases`. `--resume` opens a continuation session (`resumes` links the previous one) if the last session ended, refreshes heartbeats, and with `--reclaim` re-claims expired lease paths **only if still free** (otherwise reports the holder). `--abandon` ends sessions and releases leases. Recovery never modifies working-tree files; uncommitted edits outside your leases are listed (`uncovered_dirty_paths`) for you to claim or review. Sessions now record `harness`, `worktree_id`, `branch`, and `base_head` (the report flags `head_moved`).

## `doctor` checks

`git`, `init`, `agensrc_binary` (on PATH), `agents_md` (current / outdated / corrupt / missing), `mcp_config`, `mcp_binary`, `hooks` (fails when policy requires land but this worktree has no `.agensrc/hooks`), `worktree` (info), `codex_binary` (info only; not required for setup).
