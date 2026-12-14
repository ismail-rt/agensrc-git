# Agensrc — required agent workflow

This repository uses **agensrc** (source for agents on git). Do not use bare `git commit` for agent landings when policy requires agensrc.

## Required loop

1. `agensrc map` (if graph stale or first time in repo)
2. `agensrc ask …` to navigate — prefer ask over blind repo-wide grep
3. `agensrc begin --goal "…" --agent "<your-id>"`
4. `agensrc claim --agent … --intent … --path …` before editing claimed files
5. Edit; record `agensrc session event … --kind edit --path …`
6. `agensrc merge-check` then `agensrc evidence` (if configured)
7. `agensrc land --intent … --session …` — **not** plain `git commit`
8. On conflict: `agensrc repair` / `agensrc serialize` — do not force-push

## History

Before `blame` / deep `log`: run `agensrc history status`. If shallow, do not invent history answers.

## MCP

Prefer MCP tools `agensrc_*` when available (see `mcp/`).
