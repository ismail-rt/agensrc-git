# Claude Code + agensrc

`agensrc init` / `agensrc hooks install` writes `.claude/settings.json` with a
`PreToolUse` Bash hook that blocks `git commit`.

Manual loop reminder:

```bash
agensrc begin --goal "$GOAL" --agent claude-code --json
agensrc claim --agent claude-code --intent "$INTENT" --path …
# edit
agensrc merge-check
agensrc land --intent "$INTENT" --session "$SESSION"
```

Do not set emergency bypasses; fix leases/merge-check instead.
