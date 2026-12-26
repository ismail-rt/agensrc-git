# Implementation report: native mobile development and Codex integration

Date: 2026-12-25. Platform: macOS, Xcode 27.3, OpenJDK 22, Node 24, Codex CLI 0.174.0, Gradle 9.9.4, Android SDK 35 (command-line tools), API 35 ARM emulator. No Kotlin compiler (`kotlinc`).

**State of the work tree:** the native-mobile / Codex work is on `master` (merge of PR #3). v0.1.0 is still the latest published release and does not include these commands.

## Summary

Twelve phases were implemented. P3, P5 and P6 were verified against real Codex, Xcode, Gradle, the Android SDK, an iOS simulator and an Android emulator on this machine. P10 remains syntax-checked examples only (not run on hosted runners).

| Phase | Result | How it was exercised |
|-------|--------|----------------------|
| P1 Swift | Tested | 26 integration tests on fixtures (real tree-sitter-swift 0.7); demo 1 |
| P2 Kotlin | Tested | same suite (real tree-sitter-kotlin-ng 1.1); demo 2 |
| P3 Codex | **Verified** | unit and CLI tests; isolated `CODEX_HOME`; logged-in Codex 0.174.0 called MCP `agensrc_ask` and received Greeter entities. `~/.codex` unchanged |
| P4 Worktrees | Tested | three real `git worktree`s via the CLI; thread and 9-process concurrent claim tests; schema 2 to 3 migration test; demo 3 |
| P5 Xcode | **Verified on real Xcode 27.3** | real `xcodebuild` on a SwiftPM package (macOS destination and iOS simulator): pass, failing test named, compile error, stale after edit; demo 5; real Xcode satisfying an impact rule in a land flow |
| P6 Gradle | **Verified on real Gradle 9.9 + Android SDK 35** | JVM test/build pass, named failure, compile error, stale-after-edit; Android `testDebugUnitTest` and `lintDebug`; connected-test passed on an API 35 emulator and `unavailable` with no device |
| P7 Schema | Tested | 28 unit + 9 CLI tests; demo 4 |
| P8 Parity | Tested | 13 unit + 7 CLI tests; demos 6 and 7 |
| P9 Policy profiles | Tested | 3 core + 11 CLI tests (one uses real Xcode) |
| P10 CI examples | **Not run on any runner** | YAML/TOML parsed; every flag checked against `--help`; example policies loaded through `policy explain` |
| P11 Example + regression | Tested | 8 demos (7 run anywhere, 1 needs Xcode); compatibility tests against the pre-change binary |
| P12 Docs | Done | see the docs table below |

## Verified, tested with mocks, and not executed

**Verified against the real tool on this machine**
* `xcodebuild` build/test, `xcresulttool` parsing, simulator destination resolution, iOS simulator test, stale detection after edits, unavailable-toolchain behaviour (PATH with only git).
* Gradle 9.9 JVM `test`/`build` and Android `testDebugUnitTest` / `lintDebug` against SDK 35; `connectedDebugAndroidTest` on a booted API 35 emulator; connected-test reported `unavailable` with no device.
* Logged-in Codex CLI 0.174.0 called MCP `agensrc_ask` after project trust in an isolated `CODEX_HOME`.
* Real git worktrees and real concurrent processes for the coordination store.
* All CLI behaviour exercised through `cargo test` runs the real binary against real git repositories.

**Tested with mocked or constructed input (identified as such in the code)**
* Gradle parser edge cases: `ScriptedRunner` plus synthetic JUnit/lint XML (`crates/agensrc-evidence/tests/providers_mocked.rs`). Real Gradle runs are in `crates/agensrc/tests/evidence_cli.rs`.
* MCP wrapper: Node tests with a fake `AGENSRC_BIN` verify argument mapping and annotations, not CLI behaviour.
* Policy-profile impact rules: most tests insert a constructed evidence record bound to the real snapshot; one test uses real Xcode.

**Not executed**
* CI example workflows on GitHub Actions and GitLab runners.
* Xcode UI tests, physical iOS/Android devices, and coverage.

## Quality commands (final run)

| Command | Result |
|---------|--------|
| `cargo fmt --all --check` | All files created or modified-from-clean by this work are formatted. **Pre-existing diffs remain** in 9 files that were already unformatted before this work (core `lib.rs`/`store.rs`, git, graph `contracts.rs`/`extract.rs`/`lib.rs`, land `lib.rs`, lease `lib.rs`, `main.rs`); I left them to keep the diff reviewable |
| `cargo check --workspace` | pass |
| `cargo test --workspace` | **208 passed, 0 failed, 0 ignored** (includes real Gradle/Android evidence tests, iOS simulator, and emulator connected-test on this machine) |
| `cargo clippy --workspace --all-targets -- -D warnings` | pass |
| `./benches/dogfood_two_agents.sh` | pass |
| `./examples/run-semantic-break.sh` | pass (`textual_clean: true`, `ok: false`) |
| `npm test` in `mcp/` | 9 pass, 0 fail (mocked CLI) |
| `examples/native-mobile-monorepo/run-all.sh` | 8 passed, 0 not verified, 0 failed (demo 5 ran on real Xcode) |

Tests that need a toolchain print `NOT VERIFIED` and return when it is absent; a skipped test is not a verification. On a machine without Xcode the real-Xcode tests and demo 5 would be skipped, and the tracker would still say what remains.

## Performance and size

`agensrc map`, release builds, median of five runs each on a fresh copy:

| Tree | Before | After |
|------|--------|-------|
| `examples/sample-repo` cold / warm | 0.031 s / 0.027 s | 0.036 s / 0.033 s |
| this repository's pre-change sources (18 source files) cold / warm | 0.751 s / 0.686 s | 0.734 s / 0.665 s |
| `examples/native-mobile-monorepo` (new) | n/a | 0.066 s / 0.053 s |

No meaningful regression for existing languages (differences on the tiny tree are a few milliseconds of process start-up). **Release binary grew from 11.9 MB to 22.7 MB** (two new tree-sitter grammars, `toml`, `serde_yaml`, and the new crates' code; not profiled further).

## Backward compatibility

* `crates/agensrc/tests/compat_regression.rs` records, for 11 existing commands, the JSON keys produced by the **pre-change binary** (built from `git archive HEAD`) and asserts each is still present. Result: purely additive (for example `policy` gained `profile`, `schema_compat`, `parity`, `impact_rules`; `lease list` gained `mode`, `worktree_id`, ...; `init` gained `codex`).
* A pre-change `policy.toml` keeps its meaning (profile null, schema/parity off).
* The existing Rust `merge-check` semantic-break detection is unchanged (same risk text).
* `index.db` migrates to schema 3 on first open; leases move to the shared store. This is one-way per repository: do not mix old and new binaries on the same repo.

## Documentation delivered

[mobile-development-roadmap.md](mobile-development-roadmap.md), [implementation-progress.md](implementation-progress.md), [language-support.md](language-support.md), [codex-integration.md](codex-integration.md), [worktree-coordination.md](worktree-coordination.md), [build-evidence.md](build-evidence.md), [schema-compatibility.md](schema-compatibility.md), [feature-parity.md](feature-parity.md), [policy-profiles.md](policy-profiles.md); updated `README.md`, [protocol.md](protocol.md), [object-model.md](object-model.md), `mcp/README.md`; [ci/examples](../ci/examples/README.md); [examples/native-mobile-monorepo](../examples/native-mobile-monorepo/README.md).

## Known limitations

* Swift/Kotlin analysis is syntax-level. Call edges are name-based; overloads, trailing closures, Kotlin infix calls, macros and `#if` branches are not resolved. Defaulted-parameter binary compatibility (JVM) is not analysed.
* Gradle connected tests were run on an emulator, not a physical device. Homebrew Gradle 9 on this Mac needs `JAVA_HOME` set to JDK 17–22 for Kotlin 2.0. Public CA bundle environment variables are kept so Maven TLS works on runners that set `SSL_CERT_FILE`.
* Codex loads the project MCP block only for trusted projects. Codex has no pre-tool hook equivalent, so bare-commit blocking relies on git hooks.
* Coordination: one machine, one filesystem; stale detection is heartbeat-based, not process liveness; SQLite WAL on network filesystems is unsupported.
* Schema analysis: local `$ref`s only; `not`, `if/then/else`, `patternProperties`, `unevaluated*` and similar keywords are `unsupported` when changed; regex/format are not compared; `impact` is textual. When `schema_compat` is on, `verify` runs merge-check.
* Parity: file/symbol/schema existence only; the manifest is hand-written.
* Policy: legacy hand parser kept, so a policy that fails strict TOML parsing yields a warning and structured keys are ignored; impact rules only check recorded evidence and run where `land` runs.
* `serde_yaml` is archived upstream (works; a maintained replacement is a future swap).
* Xcode provider has no UI tests, devices or coverage.
* Binary size doubled.

## Recommended next steps

1. Publish a release that includes the native-mobile / Codex commands so CI examples can install a binary instead of `cargo install --git`.
2. Run the example workflows themselves on a consuming monorepo runner.
3. Decide whether to format the nine pre-existing unformatted files in a separate commit.
