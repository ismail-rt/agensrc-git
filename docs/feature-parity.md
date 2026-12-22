# Feature parity

For a product that ships on several platforms (iOS, Android, web, ...), agensrc can keep a small manifest of *which feature exists where* and check it against the repository. The manifest is written by people; agensrc never decides on its own that something is implemented.

## The manifest: `.agensrc/features.yaml` (version 1)

Commit it. Create a starter with `agensrc parity init` (it never overwrites an existing file).

```yaml
version: 1
platforms: [ios, android]            # optional; when present every feature must account for each

features:
  - id: login                        # [a-z0-9][a-z0-9_.-]*, unique
    name: Login
    owner: identity-team
    status: active                   # planned | active (default) | deprecated
    platforms:
      ios:
        status: implemented          # not_started | in_progress | implemented | not_applicable | deprecated
        paths: ["ios/Sources/Login"] # globs or folder prefixes, repo-relative
        tests: ["ios/Tests/LoginTests"]
        symbols: [LoginViewModel]    # optional: names expected in the `agensrc map` index
      android: in_progress           # short form: status only
    require: [ios, android]          # optional; default = every platform not not_applicable/deprecated
    schemas: ["schemas/login.schema.json"]
```

Unknown fields and unknown statuses are errors (typos are not silently ignored). `version` must be 1.

## Commands

```
agensrc parity init [--force]
agensrc parity list                         # what the manifest says, no file checks
agensrc parity status [--feature ID]        # claims checked against files on disk
agensrc parity check [--strict]             # gate: exit 1 on errors (and warnings with --strict)
agensrc parity diff [--base REV]            # manifest changes + one-sided drift since REV (default HEAD)
agensrc parity report [--format terminal|markdown|json]
agensrc parity feature ID                   # one feature, plus compatibility of its schemas vs HEAD
```

`report --format markdown` is meant for a PR comment; see `ci/examples/`.

## What "parity" means

Per feature, over its *required* platforms:

| Parity | Meaning |
|--------|---------|
| `full` | every required platform is `implemented`, declared paths match files, **and** declared test paths match files |
| `unverified` | every required platform claims `implemented`, but at least one claim is missing matching files or tests |
| `partial` | some required platforms are implemented, some are not |
| `none` | no required platform is implemented |
| `not_applicable` | nothing is required (all `not_applicable`/`deprecated`, or the feature is deprecated) |

`verified` on a platform requires matching implementation files **and** matching test files. Implementation files alone never qualify. This is still not a test *run*: parity does not execute XCTest or Gradle. Run build/test evidence (`agensrc evidence`) for that.

## What is checked

| Code | Severity | Condition |
|------|----------|-----------|
| `implemented_without_paths` | error | `implemented` with no `paths`: the claim cannot be checked |
| `paths_match_nothing` | error (warning if `in_progress`) | declared paths match no file (renamed or deleted) |
| `schema_missing` | error | a listed schema file does not exist |
| `bad_id`, `duplicate_id`, `unknown_platform`, `bad_require` | error | manifest structure |
| `tests_missing` | warning | `implemented` and no declared test path matches a file |
| `symbol_not_found` | warning | the symbol is not in the index (only when the repository has been mapped; otherwise symbols are reported as not checked) |
| `undeclared_platform` | warning | the manifest lists the platform but the feature says nothing about it |
| `parity_gap` | warning | an `active` feature is not implemented on a required platform |

`check` exits 1 on any error; `--strict` also fails on warnings. A gap on an in-flight feature is therefore not an error by default.

## Drift (`diff`)

`diff` lists (1) manifest changes since a revision: features added/removed, platforms added/removed, status transitions, lifecycle changes; and (2) features whose paths or tests changed on some required platforms but not others (committed since `--base`, plus uncommitted edits), with any listed schema that changed. Drift is a prompt to look, not a verdict: a one-platform change is often legitimate.

## Honest limits

* Only checks that files exist and symbols are indexed. It cannot tell that the Android code matches the iOS behaviour.
* Path ownership is by glob; overlapping globs across features are not detected.
* Symbol checks are name-based against a syntax-level index (see `docs/language-support.md`).
* YAML is parsed with `serde_yaml` 0.9 (archived upstream but stable); the manifest uses a small YAML subset (no anchors needed).
* No automatic inference of the manifest from code: it is declarative on purpose.

## MCP

`agensrc_parity_status`, `agensrc_parity_check`, `agensrc_parity_diff`, `agensrc_parity_report` (read-only) and `agensrc_parity_init` (writes only when no manifest exists).

## Tests

13 unit tests in `crates/agensrc-parity` and 7 CLI tests in `crates/agensrc/tests/parity_cli.rs` (real git repositories, indexed symbols, drift, invalid manifests, report formats).
