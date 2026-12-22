# Policy profiles and impact rules

Profiles bundle defaults for the opt-in checks added for native mobile work. They are **opt-in**: a repository whose `.agensrc/policy.toml` has no `profile` keeps the exact behaviour it had before (schema, parity and impact checks all off).

```toml
# .agensrc/policy.toml
profile = "pull_request"
```

| Profile | `schema_compat` | `schema_strict` | `parity` | impact rules |
|---------|-----------------|-----------------|----------|--------------|
| `advisory` | warn | false | off | warn |
| `development` | warn | false | warn | warn |
| `pull_request` | block | false | block | block |
| `release` | block | true | strict | block |

* **Explicit keys always win** over the profile (`profile = "release"` plus `parity = "warn"` warns).
* An unknown profile name is ignored and reported as a policy warning (visible in `policy explain` and the land result); it never silently enables a check.
* `parity`: `off`, `warn`, `block` (manifest errors block) or `strict` (warnings block too). See [feature-parity.md](feature-parity.md).
* `schema_compat` / `schema_strict`: see [schema-compatibility.md](schema-compatibility.md).

## Impact rules

```toml
[[impact]]
name = "ios-sources-need-xcode-tests"
paths = ["ios/Sources/**"]                 # globs against changed paths
require_evidence = ["xcode:test"]          # provider:kind
severity = "block"                         # optional; default comes from the profile
message = "run: agensrc evidence xcode test"
```

If any changed file matches `paths`, the intent must carry evidence for every `provider:kind` entry that is

1. **passing** (`build_passed`, `tests_passed`, `analysis_clean`, `lint_passed`; `unavailable`, `skipped`, `no_tests_run`, `stale` and failures do not count), and
2. **fresh**: bound to the current working-tree snapshot. Editing a file after the run makes the evidence stale and the rule fails again.

Rules are evaluated by `merge-check`/`land` and on demand:

```bash
agensrc policy profiles          # the table above
agensrc policy explain           # evaluate the rules for the current intent; exit 1 if land would be blocked
```

Invalid rules (missing name, no paths, malformed `provider:kind`) are skipped and reported as policy warnings rather than silently matching nothing.

## What this does not do

* Impact rules cannot run builds themselves; they only check recorded evidence. Run `agensrc evidence ...` first.
* They are checked at land time on the machine that runs `land`. CI jobs that use `--no-record` do not feed them.
* Nothing here enables enforcement. Hooks and `init --enforce` are unchanged and still explicit.

Examples: [ci/examples/policy.pull_request.toml](../ci/examples/policy.pull_request.toml), [ci/examples/policy.release.toml](../ci/examples/policy.release.toml).
