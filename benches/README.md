# Benches / dogfood

```bash
cargo build -p agensrc
./benches/dogfood_two_agents.sh
```

Covers:

1. Lease collision (same path, two agents)
2. Disjoint commute-check
3. Bare `git commit` blocked by commit-msg hook
4. merge-check on signature-shaped edits
5. Dual land + `agensrc verify`
