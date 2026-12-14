# Claude Code / agent harness hooks for agensrc

Add to your project instructions or Claude Code hooks:

## Before editing

```bash
agensrc begin --goal "$TASK" --agent "claude-code/$SESSION" --json
agensrc claim --agent "claude-code/$SESSION" --intent "$INTENT_ID" --path <files> --json
```

## After edits / before finish

```bash
agensrc session event "$SESSION_ID" --kind edit --detail "batch" --path <file>
agensrc merge-check --json
agensrc land --intent "$INTENT_ID" --session "$SESSION_ID"
```

## Stop conditions

- If `claim` fails with lease conflict → call `agensrc serialize` and wait or pick other files.
- If `history status` reports shallow unsafe → do not answer blame questions; report SHALLOW.
