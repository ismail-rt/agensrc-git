# Native mobile monorepo (example)

A deliberately tiny iOS + Android project showing the native-mobile features of agensrc. Nothing here is app-specific: replace the payment code with yours and keep the structure.

```
ios/                 SwiftPM package (Package.swift, Sources/Payments, Tests/PaymentsTests)
android/             Gradle project (Kotlin JVM module `payments`; no Android SDK needed to read it)
schemas/             shared JSON Schema (payment.schema.json)
fixtures/            shared test payloads, valid against the schema
.agensrc/
  features.yaml      feature parity manifest (payments: implemented on both platforms)
  policy.toml        advisory profile; nothing blocks, impact rules only warn
  evidence.toml      optional Xcode/Gradle settings (everything is auto-detected without it)
AGENTS.md            project notes plus the managed block written by `agensrc codex setup`
demos/               eight reproducible demonstrations (below)
```

## Run the demos

```bash
cargo build -p agensrc          # from the repository root
examples/native-mobile-monorepo/run-all.sh
# or one at a time:
examples/native-mobile-monorepo/demos/01-swift-breaking-api.sh
AGENSRC_BIN=/path/to/agensrc examples/native-mobile-monorepo/demos/04-shared-schema-break.sh
```

Every demo copies this directory into a temporary git repository, so your checkout is never modified, and fails loudly if the behaviour it demonstrates is not observed. They need `bash`, `git` and `python3`. Exit code 77 means *could not run* (reported as NOT VERIFIED, never as a pass).

| # | Demo | What it shows | Needs |
|---|------|---------------|-------|
| 1 | `01-swift-breaking-api.sh` | Adding a parameter to a Swift function is a textually clean merge but a `breaking` `signature_changed` with an unchanged caller | nothing |
| 2 | `02-kotlin-breaking-api.sh` | Same for Kotlin; a defaulted parameter is not reported as breaking | nothing |
| 3 | `03-cross-worktree-conflict.sh` | Two agents in two linked worktrees: lease conflict names holder, branch and worktree; dirty-overlap detection | nothing |
| 4 | `04-shared-schema-break.sh` | Schema change classified (backward/full), fixtures stop validating, `merge-check` reports it | nothing |
| 5 | `05-stale-build-evidence.sh` | Real `xcodebuild test` evidence goes stale after an edit | **real Xcode** (else 77) |
| 6 | `06-missing-android-feature.sh` | iOS-only feature: `partial` parity, one-sided drift, and an unbacked "implemented" claim is an error | nothing |
| 7 | `07-parity-pass.sh` | Both platforms implemented: `parity check --strict` passes; markdown report | nothing |
| 8 | `08-codex-session-recovery.sh` | `init --codex`, an interrupted Codex session found and resumed; `~/.codex` untouched | nothing |

## What these demos do **not** prove

* Swift and Kotlin analysis is **syntax-level** (tree-sitter). Demos 1 and 2 show agensrc flags the signature change; neither Swift nor Kotlin was compiled.
* Demo 5 runs a real Xcode on a macOS destination. These demos do not run Gradle, a Kotlin compiler, an Android SDK, an emulator, or an iOS simulator. Real Gradle and iOS-simulator evidence is covered by `crates/agensrc/tests/evidence_cli.rs` (`docs/build-evidence.md`).
* Parity `full` means the manifest's claims match files and indexed symbols. It is not a test result.
* Demo 8 checks Codex project files and session recovery. It does not start a logged-in Codex model turn.
* Coordination (demo 3) is single machine.

The same behaviours are asserted by `cargo test -p agensrc --test native_mobile_example`.
