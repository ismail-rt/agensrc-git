# Benches / dogfood

```bash
cargo build -p agensrc
./benches/dogfood_two_agents.sh
```

Covers:

1. Cross-file `ask callers` for `charge` → `checkout`
2. Lease collision (same path, two agents)
3. Disjoint commute-check
4. Bare `git commit` blocked when policy is on (`init --enforce`)
5. Signature hard-break: dirty `charge` signature, unchanged caller → `merge-check` with `textual_clean: true` and `ok: false`
6. Dual land + `agensrc verify`
7. Soft `agensrc init` still allows bare `git commit`

Hero demo only (prints JSON):

```bash
./examples/run-semantic-break.sh
```
