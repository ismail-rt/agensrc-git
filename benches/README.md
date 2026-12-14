# Benchmarks / dogfood

## Two-agent collision demo

```bash
cargo build -p agensrc
./benches/dogfood_two_agents.sh
```

Compares coordination under agensrc vs bare git mentally:

| Scenario | Bare git | Agensrc |
|----------|----------|---------|
| Two agents edit same file | Silent race → merge conflict later | Lease conflict **before** edit |
| Disjoint files | OK | `commute-check` true → parallel land |
| Land record | Free-form message | Intent/Session/Evidence trailers |

## Metrics to collect (fleet dogfood)

- % tasks blocked by lease before write
- % clean lands with intent trailers
- Token/time spent in `ask` vs unrestricted grep (manual / harness)
- Semantic merge-check warnings that caught contract files
