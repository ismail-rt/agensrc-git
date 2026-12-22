# Native mobile development and Codex: roadmap and design

agensrc stays a general-purpose, Git-based coordination layer for coding agents. This work teaches it about the things native mobile teams hit every day (Swift and Kotlin sources, Xcode and Gradle builds, shared contracts between an iOS and an Android app, several agents in several worktrees) and gives Codex a first-class setup path. Nothing is app-specific, nothing needs a service, and everything is additive: a repository that ignores the new features sees the old behaviour.

Status per phase lives in [implementation-progress.md](implementation-progress.md); the outcome and honest limits are in [implementation-report.md](implementation-report.md).

## Principles

1. **Additive and opt-in.** New JSON keys are only ever added (a test compares output keys against the pre-change binary). New gates (schema, parity, impact rules) are off unless a policy key or profile turns them on. `init` stays soft; hooks and enforcement are still explicit.
2. **Say what was verified.** Results carry a confidence (`syntax`, `inferred`) or a status. A missing toolchain, a skipped test or a stale result is never reported as a pass; the CLI exits 3 ("not verified") for those.
3. **Git is the source of truth.** State lives in the repo (`.agensrc/*.yaml|toml`, trailers, notes) or in a SQLite file inside the git common dir. No daemon, no network.
4. **Never touch what is not ours.** No writes to `~/.codex`, no silent `AGENTS.md` overwrites (managed block with markers), no signing credentials, secret-named environment variables are dropped from child processes and output is redacted.

## Phases

| Phase | Capability | Doc |
|-------|------------|-----|
| P1, P2 | Swift and Kotlin/KTS indexing with tree-sitter: structured declaration facts, classified `api_changes` in `merge-check` | [language-support.md](language-support.md) |
| P3 | Codex: `codex setup/status/doctor/remove`, managed `AGENTS.md` block, project MCP config, `session recover` | [codex-integration.md](codex-integration.md) |
| P4 | Coordination across linked worktrees: shared store, claim modes, heartbeats, stale holders, cross-worktree conflicts | [worktree-coordination.md](worktree-coordination.md) |
| P5 | Xcode evidence: real `xcodebuild`, results from `xcresulttool`, bound to a tree snapshot | [build-evidence.md](build-evidence.md) |
| P6 | Gradle evidence on the same framework: JUnit/lint reports, device-less connected tests report `unavailable` | [build-evidence.md](build-evidence.md) |
| P7 | Local JSON Schema discover/validate/diff/compatibility/impact, optional `merge-check` gate | [schema-compatibility.md](schema-compatibility.md) |
| P8 | Feature parity manifest `.agensrc/features.yaml` and `parity` commands | [feature-parity.md](feature-parity.md) |
| P9 | Policy profiles (`advisory`, `development`, `pull_request`, `release`) and `[[impact]]` evidence rules | [policy-profiles.md](policy-profiles.md) |
| P10 | CI examples for GitHub Actions and GitLab | [../ci/examples](../ci/examples/README.md) |
| P11 | Example monorepo with eight runnable demos, regression and compatibility tests | [../examples/native-mobile-monorepo](../examples/native-mobile-monorepo/README.md) |
| P12 | Documentation and the final report | [implementation-report.md](implementation-report.md) |

## Architecture

```mermaid
flowchart LR
  subgraph surfaces [Surfaces]
    cli["agensrc CLI"]
    mcp["agensrc-mcp (Codex, Cursor, Claude)"]
  end
  subgraph crates [Crates]
    graph["agensrc-graph: tree-sitter, api diff, schema"]
    evidence["agensrc-evidence: Xcode, Gradle, snapshot"]
    parity["agensrc-parity: features.yaml"]
    lease["agensrc-lease: shared claims"]
    land["agensrc-land: merge-check, policy eval, land"]
    session["agensrc-session: recover"]
    core["agensrc-core: types, store, policy, codex"]
  end
  files[".agensrc/*.yaml, *.toml"]
  coord["git-common-dir/agensrc/coord.db"]
  index[".agensrc/index.db"]
  cli --> crates
  mcp --> cli
  graph --> index
  lease --> coord
  parity --> files
  evidence --> files
  land --> graph
  land --> evidence
  land --> parity
  land --> lease
```

Key decisions:

* **Evidence is bound to a snapshot**, not to "the last run". The snapshot digest covers `HEAD` plus changed non-build files and ignores `.agensrc/`, build directories and `*.xcresult`; a result produced while the tree changed is downgraded to `stale`.
* **Compatibility is computed on the set of valid documents**, not by diffing text, with direction `backward`, `forward` or `full`. Anything agensrc does not model yields `unsupported` or `unknown`, never `compatible`.
* **Parity is declarative.** The manifest says what the team claims; agensrc checks files, indexed symbols and schemas exist. It never infers parity and never treats it as a test result.
* **Policy parsing keeps the legacy parser** and adds a structured TOML pass for new keys, so old policy files cannot change meaning.

## Deferred / not done

* Connected Android tests (need a device or emulator) and the CI examples (need hosted runners). Gradle unit test and lint were run against a real SDK; see the report.
* Compiler-backed analysis (SourceKit, kotlinc). Both languages stay syntax-level.
* Networked coordination across machines. Coordination is single machine.
* Xcode UI tests, physical devices, code coverage, Gradle connected tests on a device.
* Remote `$ref` resolution and the less common JSON Schema keywords.