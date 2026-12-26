# Build evidence (Xcode and Gradle)

`agensrc evidence` records what a build or test run actually proved, bound to the source tree it ran against. It does not decide whether a change may land (that is [policy](protocol.md)); it supplies facts policy and agents can rely on.

## Commands

```
agensrc evidence xcode  build|test|analyze [--intent I] [--scheme S] [--workspace W | --project P]
                        [--destination D] [--configuration C] [--timeout-secs N] [--no-record] [-- <xcodebuild args>]
agensrc evidence xcode  status
agensrc evidence gradle build|test|lint|connected-test [--intent I] [--project-dir DIR] [--task T]
                        [--timeout-secs N] [--no-record] [-- <gradle args>]
agensrc evidence gradle status
agensrc evidence list --intent I
agensrc evidence --intent I --command "<shell>"      # legacy gate command, unchanged
agensrc evidence --intent I --policy                 # legacy, runs policy gate commands
```

Without `--intent`, the latest open intent is used; `--no-record` prints the result without storing it.

## Exit codes and statuses

| Exit | Meaning | Statuses |
|------|---------|----------|
| 0 | verified pass | `build_passed`, `tests_passed`, `analysis_clean`, `lint_passed` |
| 1 | the tool ran and the result is bad | `build_failed`, `tests_failed`, `analysis_issues`, `lint_failed`, `timed_out`, `error` |
| 3 | **not verified** | `unavailable`, `skipped`, `no_tests_run`, `stale` |

Only the four pass statuses count as passes. A missing Xcode, simulator, Gradle, Android SDK or device is `unavailable`. A run that executed zero tests (or whose Gradle task was up to date and produced no fresh reports) is `no_tests_run`. Neither can be mistaken for success by a script that checks the exit code.

## Snapshot binding and freshness

Each record stores a `snapshot` (`id`, `head`, `dirty`, `changed_files`): a sha256 over `HEAD` and the content of every changed or untracked source file. Build output directories (`build/`, `.build/`, `DerivedData`, `.gradle`, `.agensrc`, `*.xcresult`) are ignored.

* If the snapshot changed **during** a run, a passing result is downgraded to `stale`.
* `agensrc evidence list` recomputes the snapshot now: `fresh` means the tree is the one the run saw; `stale` means it changed since. `verified` is true only for a pass status that is also fresh.
* Land trailers carry `provider:kind=status:id8` for the evidence attached to the intent.

## Xcode provider

* Requires macOS and a usable `xcodebuild`. Otherwise `unavailable`.
* Container auto-detected: `.xcworkspace` > `.xcodeproj` > `Package.swift`. Several of the same kind is an `error` that tells you to pass `--workspace`/`--project`.
* Scheme: flag, then `[xcode].scheme`, then `xcodebuild -list -json` (a Swift package's `Name-Package` scheme is ignored when `Name` exists). Several candidates is an `error`.
* Destination: flag or config; otherwise `build`/`analyze` use `generic/platform=iOS Simulator`, and `test` uses the first available iPhone simulator (`unavailable` if there is none). A destination xcodebuild cannot find is `unavailable`, not a failure of the code.
* Always passes `CODE_SIGNING_ALLOWED=NO`. agensrc never reads keychains, provisioning profiles or certificates.
* Results come from the `.xcresult` bundle via `xcrun xcresulttool get test-results summary|build-results --compact` (counts, failing test identifiers and messages, compile errors with locations). If the bundle is missing it falls back to scanning stdout for `: error:`.
* Result bundle and redacted log are kept under `.agensrc/cache/evidence/` (local state, not committed).

## Gradle provider

* Finds Gradle roots (`settings.gradle[.kts]`, else `build.gradle[.kts]`); several roots is an `error` unless one is the repo root or `--project-dir` is given. Uses `./gradlew` when present, otherwise `gradle` on PATH, otherwise `unavailable`.
* Default tasks: Android `assembleDebug`, `testDebugUnitTest`, `lintDebug`, `connectedDebugAndroidTest`; JVM `assemble`, `test`, `check`. Override with `--task` or `.agensrc/evidence.toml`.
* Test results come from JUnit XML, lint results from lint XML. **Only reports newer than the start of the run are read**, so reports left by an earlier run cannot be mistaken for this one.
* `connected-test` needs `adb` and at least one attached device or emulator, otherwise `unavailable` (Gradle is not started).
* Lint with no XML report falls back to the exit code and says so (`verdict_source: exit_code`).

## Configuration: `.agensrc/evidence.toml` (optional)

```toml
[xcode]
scheme = "App"
destination = "platform=iOS Simulator,name=iPhone 16"
timeout_secs = 1800
extra_args = ["-skipPackagePluginValidation"]

[gradle]
project_dir = "android"
test_task = "testDebugUnitTest"
extra_args = ["--no-daemon"]
```

Every key is optional; flags override the file.

## Safety

* The child process environment drops secret-looking variables (names containing `TOKEN`, `SECRET`, `PASSW`, `CREDENTIAL`, `API_KEY`, `SIGNING`, `KEYSTORE`, `CERT`, ...). Public CA bundle paths (`SSL_CERT_FILE`, `SSL_CERT_DIR`, `CURL_CA_BUNDLE`, `REQUESTS_CA_BUNDLE`, `NODE_EXTRA_CA_CERTS`, `CARGO_HTTP_CAINFO`, `GIT_SSL_CAINFO`) are kept so Gradle/Maven TLS still works. The names withheld are recorded under `details.env_withheld`; values never are.
* Output is redacted before it is stored: private key blocks, `key=value` secrets (`storePassword=...`), AWS/GitHub/OpenAI/Slack tokens, bearer tokens, Apple signing identities, and `/Users/<name>` paths.
* Output is capped (tail kept) and every run has a timeout (default 1800 s) after which the process is killed (`timed_out`).

## MCP

`agensrc_evidence_provider` (run), `agensrc_evidence_list` (read-only) and `agensrc_evidence_status` (read-only, no build). A non-pass result is returned with `isError=true` so an agent cannot read an unavailable toolchain as success.

## What is verified, and what is not

* Xcode: exercised for real on this machine (Xcode 27.3) against a Swift package on a macOS destination and on an iOS simulator: passing build, passing test, failing test (named), compile error, stale-after-edit, status. See `crates/agensrc/tests/evidence_cli.rs`; those tests skip (and print `NOT VERIFIED`) on machines without Xcode or an available iPhone simulator.
* Gradle: exercised for real on this machine (Gradle 9.9.4, JDK 22, Android SDK 35): JVM unit tests (pass, named failure, compile error, stale-after-edit), Android `testDebugUnitTest` and `lintDebug` with real XML reports, and `connectedDebugAndroidTest` on a booted API 35 emulator. Without a device, connected-test is `unavailable`. See `crates/agensrc/tests/evidence_cli.rs`; those tests skip (and print `NOT VERIFIED`) without Gradle or the SDK. Mocked parser tests remain in `crates/agensrc-evidence/tests/providers_mocked.rs`. Real Gradle tests select JDK 17–22 when one is installed: Homebrew Gradle 9 otherwise launches JDK 27, and GitHub `ubuntu-latest` defaults to JDK 25; Android `lintDebug` with AGP 8.7 rejects both.
* Not covered: Xcode Cloud/xcodebuild remote destinations, physical iOS/Android devices, UI tests that need a booted app host, and code coverage.
