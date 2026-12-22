//! Runs the eight demos in `examples/native-mobile-monorepo/demos` against the freshly built CLI.
//!
//! Each demo builds a throwaway git repo from the example and asserts real agensrc behaviour.
//! Demo 5 (stale Xcode evidence) needs a real Xcode. Without one the demo exits 77 and this test
//! prints `NOT VERIFIED` and returns: that is a skip, not a verification of the Xcode provider.
//! Nothing in these demos runs Gradle or a Kotlin compiler (none is installed in the
//! development environment, and Kotlin analysis is syntax-level by design).

use std::path::PathBuf;
use std::process::Command;

fn run_demo(name: &str) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/native-mobile-monorepo/demos");
    let script = dir.join(name);
    assert!(script.exists(), "missing demo {}", script.display());
    let out = Command::new("bash")
        .arg(&script)
        .env("AGENSRC_BIN", env!("CARGO_BIN_EXE_agensrc"))
        .output()
        .expect("bash is required to run the demos");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    match out.status.code() {
        Some(0) => {}
        Some(77) => eprintln!("NOT VERIFIED: demo {name} could not run on this machine:\n{text}"),
        other => panic!("demo {name} failed (exit {other:?}):\n{text}"),
    }
}

#[test]
fn demo_01_swift_breaking_api() {
    run_demo("01-swift-breaking-api.sh");
}

#[test]
fn demo_02_kotlin_breaking_api() {
    run_demo("02-kotlin-breaking-api.sh");
}

#[test]
fn demo_03_cross_worktree_conflict() {
    run_demo("03-cross-worktree-conflict.sh");
}

#[test]
fn demo_04_shared_schema_break() {
    run_demo("04-shared-schema-break.sh");
}

#[test]
fn demo_05_stale_build_evidence_needs_real_xcode() {
    run_demo("05-stale-build-evidence.sh");
}

#[test]
fn demo_06_missing_android_feature() {
    run_demo("06-missing-android-feature.sh");
}

#[test]
fn demo_07_parity_pass() {
    run_demo("07-parity-pass.sh");
}

#[test]
fn demo_08_codex_session_recovery() {
    run_demo("08-codex-session-recovery.sh");
}
