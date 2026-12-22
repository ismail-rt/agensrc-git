# Agensrc agent protocol (mandatory)

Do **not** use bare `git commit`. Land only via `agensrc land`.

## Loop

1. `agensrc map` if the graph may be stale  
2. Prefer `agensrc ask` (search/entity/callers/callees/references/imports) over repo-wide grep  
3. `agensrc begin --goal "…" --agent <id>`  
4. `agensrc claim --agent <id> --intent <id> --path …` before edits  
5. Record session events for files touched  
6. `agensrc merge-check` before land  
7. `agensrc land --intent … --session …`  
8. `agensrc verify --range HEAD` after land  

On lease conflict: `serialize` / wait / repair — do not force unless policy allows.

Hooks and harness configs installed by `agensrc init --enforce` deny bare `git commit`. Soft `init` / `map` does not.

## Codex

`agensrc codex setup` (or `init --codex`) writes a managed block in the repo `AGENTS.md` between `<!-- agensrc:codex:begin -->` and `<!-- agensrc:codex:end -->`, plus a project `.codex/config.toml` MCP entry. Text outside those markers is left alone. `agensrc codex remove` deletes only that managed text. Global `~/.codex` is never written. See [docs/codex-integration.md](../docs/codex-integration.md).
