# Sample fixture — semantic break

Minimal sources used by `examples/run-semantic-break.sh` and dogfood.

| File | Role |
|------|------|
| `src/pay.rs` | `charge(amount)` declaration |
| `src/caller.rs` | `checkout()` calls `charge(10)` (external caller) |
| `src/auth.ts` / `src/billing.py` | Extra language samples for map/ask |

This directory is **not** its own git repo. To reproduce the README hero:

```bash
# from agensrc repo root (needs agensrc on PATH or built)
./examples/run-semantic-break.sh
```

Expected: `textual_clean: true`, `ok: false`, semantic risk mentioning `external callers`.
