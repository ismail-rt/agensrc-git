# CI examples

These workflows are **examples**. They have been checked for valid YAML, and the `agensrc` commands they call have been exercised locally against `examples/native-mobile-monorepo`. The agensrc project has not run these YAML files on hosted GitHub or GitLab runners. Adjust scheme names, simulator names, runner images and paths before use.

| File | What it shows |
|------|---------------|
| `github-actions-ios.yml` | macOS runner: `agensrc evidence xcode test`, schema compatibility vs the PR base, parity gate, parity PR comment |
| `github-actions-android.yml` | Linux runner: `agensrc evidence gradle test|lint`, honest handling of connected tests |
| `github-actions-monorepo.yml` | Per-platform jobs gated on changed paths, plus one parity job |
| `gitlab-ci.yml` | GitLab equivalent for parity, schema compatibility and Gradle |
| `policy.pull_request.toml`, `policy.release.toml` | Policy profiles and `[[impact]]` rules |

## Exit codes CI should rely on

| Command | 0 | 1 | 2 | 3 |
|---------|---|---|---|---|
| `evidence xcode|gradle ...` | verified pass | failed | n/a | **not verified** (toolchain missing, no tests ran, source changed) |
| `schema compatibility` | compatible | breaking | potentially breaking | unknown / unsupported |
| `parity check` | ok | errors (or warnings with `--strict`) | n/a | n/a |
| `policy explain` | not blocked | blocked | n/a | n/a |

Do not map exit code 3 to success. A job that "passed" because Xcode or Gradle was missing is the failure mode these commands exist to prevent.

## Notes

* `--no-record` is used because CI has no open intent. Record evidence (and let `policy`'s `[[impact]]` rules see it) only in the agent workflow where `begin`/`land` run: `land` evaluates those rules, CI cannot.
* Checkouts need history (`fetch-depth: 0`) for `--base` comparisons.
* Fork pull requests get a read-only token and cannot receive the parity comment.
* The Android example does not run connected tests; they need an emulator or device, and without one `agensrc` exits 3. Locally, `connected-test` has been run against a booted API 35 emulator.
* Install agensrc from a release binary when the commands you need are in that release, or `cargo install --git https://github.com/ismail-rt/agensrc-git --locked agensrc` for unreleased work. v0.1.0 does not include the native-mobile commands.
