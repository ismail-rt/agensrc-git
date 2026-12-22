//! Policy profiles, `[[impact]]` rules and the parity gate through the real CLI (begin/claim/land).
//!
//! Tests that need a *passing* Xcode run are split in two on purpose:
//! * `*_constructed_evidence`: the evidence record is written directly (provider `xcode`,
//!   `tests_passed`, bound to the real snapshot). This tests policy evaluation, **not** Xcode.
//! * `real_xcode_*`: runs a real `xcodebuild` and is skipped (printing NOT VERIFIED) without Xcode.

use agensrc_core::{content_id_json, Evidence, Store};
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

fn ag(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_agensrc"))
        .arg("--json")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn out(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "not json ({e}): {}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    })
}

fn git(dir: &Path, args: &[&str]) {
    assert!(Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
}

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn policy(dir: &Path, body: &str) {
    write(
        dir,
        ".agensrc/policy.toml",
        &format!("require_agensrc_land = true\nblock_bare_git_commit = false\n{body}\n"),
    );
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    git(p, &["init", "-q", "-b", "main"]);
    git(p, &["config", "user.email", "t@t"]);
    git(p, &["config", "user.name", "t"]);
    git(p, &["config", "core.hooksPath", "/dev/null"]);
    write(p, "ios/Sources/A.swift", "struct A {}\n");
    write(p, "docs/readme.md", "x\n");
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "init"]);
    assert!(ag(p, &["init"]).status.success());
    d
}

struct Work {
    intent: String,
    session: String,
}

fn begin_and_claim(p: &Path, agent: &str, path: &str) -> Work {
    let b = out(&ag(p, &["begin", "--goal", "g", "--agent", agent]));
    let w = Work {
        intent: b["intent_id"].as_str().unwrap().to_string(),
        session: b["session_id"].as_str().unwrap().to_string(),
    };
    assert!(ag(
        p,
        &["claim", "--agent", agent, "--intent", &w.intent, "--path", path]
    )
    .status
    .success());
    w
}

fn land(p: &Path, w: &Work) -> Output {
    ag(
        p,
        &[
            "land",
            "--intent",
            &w.intent,
            "--session",
            &w.session,
            "--subject",
            "change",
        ],
    )
}

/// A `tests_passed` Xcode evidence record bound to the CURRENT snapshot. Constructed, not run.
fn constructed_xcode_evidence(p: &Path, intent: &str, status: &str) {
    let store = Store::open(p).unwrap();
    let snap = agensrc_evidence::snapshot::compute(p).unwrap();
    let mut e = Evidence {
        id: String::new(),
        intent_id: intent.into(),
        command: "xcodebuild test (CONSTRUCTED BY TEST)".into(),
        exit_code: 0,
        passed: status == "tests_passed",
        summary: "constructed".into(),
        at: chrono::Utc::now(),
        provider: Some("xcode".into()),
        kind: Some("test".into()),
        status: Some(status.into()),
        snapshot: Some(snap),
        details: None,
        artifacts: vec![],
        duration_ms: None,
    };
    e.id = content_id_json(&e).unwrap();
    store.put_evidence(&e).unwrap();
}

const RULE: &str = "\n[[impact]]\nname = \"ios-needs-xcode-tests\"\npaths = [\"ios/**\"]\nrequire_evidence = [\"xcode:test\"]\nmessage = \"run the iOS tests\"\n";

#[test]
fn profiles_listing() {
    let d = repo();
    let r = out(&ag(d.path(), &["policy", "profiles"]));
    let names: Vec<&str> = r
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["profile"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec!["advisory", "development", "pull_request", "release"]
    );
    assert_eq!(r[3]["schema_strict"], true);
}

#[test]
fn legacy_policy_is_unaffected() {
    let d = repo();
    let p = d.path();
    policy(p, "");
    let w = begin_and_claim(p, "a", "ios/Sources/A.swift");
    write(p, "ios/Sources/A.swift", "struct A { var x = 1 }\n");
    let e = out(&ag(p, &["policy", "explain"]));
    assert_eq!(e["blocked"], false);
    assert!(e["findings"].as_array().unwrap().is_empty());
    assert!(e["profile"].is_null());
    assert!(
        land(p, &w).status.success(),
        "no profile, no rules: land behaves as before"
    );
}

#[test]
fn impact_rule_blocks_land_until_fresh_passing_evidence_exists_constructed_evidence() {
    let d = repo();
    let p = d.path();
    policy(p, &format!("profile = \"pull_request\"\n{RULE}"));
    let w = begin_and_claim(p, "a", "ios/Sources/A.swift");
    write(p, "ios/Sources/A.swift", "struct A { var x = 1 }\n");

    // 1) no evidence at all
    let e = ag(p, &["policy", "explain", "--intent", &w.intent]);
    assert_eq!(e.status.code(), Some(1));
    let v = out(&e);
    assert_eq!(v["blocked"], true);
    let msg = v["findings"][0]["message"].as_str().unwrap();
    assert!(
        msg.contains("ios-needs-xcode-tests")
            && msg.contains("no `xcode:test` evidence")
            && msg.contains("run the iOS tests"),
        "{msg}"
    );
    let l = land(p, &w);
    assert!(!l.status.success());
    assert!(
        String::from_utf8_lossy(&l.stderr).contains("blocked land"),
        "{}",
        String::from_utf8_lossy(&l.stderr)
    );

    // 2) a failing run is not enough
    constructed_xcode_evidence(p, &w.intent, "tests_failed");
    let v = out(&ag(p, &["policy", "explain", "--intent", &w.intent]));
    assert_eq!(v["blocked"], true);
    assert!(v["findings"][0]["message"]
        .as_str()
        .unwrap()
        .contains("latest run was `tests_failed`"));

    // 3) a fresh pass satisfies it
    constructed_xcode_evidence(p, &w.intent, "tests_passed");
    let ok = ag(p, &["policy", "explain", "--intent", &w.intent]);
    assert_eq!(
        ok.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ok.stdout)
    );

    // 4) editing a source file afterwards makes it stale again
    write(p, "ios/Sources/A.swift", "struct A { var x = 2 }\n");
    let v = out(&ag(p, &["policy", "explain", "--intent", &w.intent]));
    assert_eq!(v["blocked"], true);
    assert!(
        v["findings"][0]["message"]
            .as_str()
            .unwrap()
            .contains("stale"),
        "{v}"
    );

    // 5) re-run (constructed) and land
    constructed_xcode_evidence(p, &w.intent, "tests_passed");
    let l = land(p, &w);
    assert!(
        l.status.success(),
        "{}{}",
        String::from_utf8_lossy(&l.stdout),
        String::from_utf8_lossy(&l.stderr)
    );
}

#[test]
fn rules_only_apply_to_matching_paths() {
    let d = repo();
    let p = d.path();
    policy(p, &format!("profile = \"pull_request\"\n{RULE}"));
    let w = begin_and_claim(p, "a", "docs/readme.md");
    write(p, "docs/readme.md", "changed\n");
    let v = out(&ag(p, &["policy", "explain", "--intent", &w.intent]));
    assert_eq!(v["blocked"], false);
    assert!(land(p, &w).status.success());
}

#[test]
fn development_profile_warns_instead_of_blocking() {
    let d = repo();
    let p = d.path();
    policy(p, &format!("profile = \"development\"\n{RULE}"));
    let w = begin_and_claim(p, "a", "ios/Sources/A.swift");
    write(p, "ios/Sources/A.swift", "struct A { var y = 1 }\n");
    let e = ag(p, &["policy", "explain", "--intent", &w.intent]);
    assert_eq!(e.status.code(), Some(0));
    assert_eq!(out(&e)["findings"][0]["severity"], "warn");
    let l = land(p, &w);
    assert!(l.status.success());
    let v = out(&l);
    assert!(
        v["policy_warnings"][0]
            .as_str()
            .unwrap()
            .contains("no `xcode:test` evidence"),
        "{v}"
    );
}

#[test]
fn explicit_severity_overrides_the_profile() {
    let d = repo();
    let p = d.path();
    let rule = RULE.to_string() + "severity = \"block\"\n";
    policy(p, &format!("profile = \"advisory\"\n{rule}"));
    let w = begin_and_claim(p, "a", "ios/Sources/A.swift");
    write(p, "ios/Sources/A.swift", "struct A { var z = 1 }\n");
    assert_eq!(
        ag(p, &["policy", "explain", "--intent", &w.intent])
            .status
            .code(),
        Some(1)
    );
}

#[test]
fn parity_gate_blocks_land_and_skip_evidence_does_not_waive_it() {
    let d = repo();
    let p = d.path();
    policy(
        p,
        "profile = \"pull_request\"\nallow_skip_evidence = true\n",
    );
    // an `implemented` claim no file supports
    write(
        p,
        ".agensrc/features.yaml",
        "version: 1\nfeatures:\n  - id: login\n    platforms:\n      ios: { status: implemented, paths: [\"ios/Nope\"] }\n",
    );
    let w = begin_and_claim(p, "a", "ios/Sources/A.swift");
    write(p, "ios/Sources/A.swift", "struct A { var q = 1 }\n");
    let e = ag(p, &["policy", "explain", "--intent", &w.intent]);
    assert_eq!(e.status.code(), Some(1));
    assert!(out(&e)["findings"]
        .to_string()
        .contains("paths_match_nothing"));
    let l = ag(
        p,
        &[
            "land",
            "--intent",
            &w.intent,
            "--session",
            &w.session,
            "--skip-evidence",
        ],
    );
    assert!(
        !l.status.success(),
        "parity is not evidence; --skip-evidence must not waive it"
    );
    // fix the manifest claim: now land passes
    write(
        p,
        ".agensrc/features.yaml",
        "version: 1\nfeatures:\n  - id: login\n    platforms:\n      ios: { status: implemented, paths: [\"ios/Sources\"], tests: [\"ios/Sources\"] }\n",
    );
    assert!(land(p, &w).status.success());
}

#[test]
fn release_profile_is_strict_about_parity_warnings() {
    let d = repo();
    let p = d.path();
    policy(p, "profile = \"release\"\n");
    write(
        p,
        ".agensrc/features.yaml",
        // no tests declared for an implemented feature: a warning, which `strict` treats as blocking
        "version: 1\nfeatures:\n  - id: login\n    platforms:\n      ios: { status: implemented, paths: [\"ios/Sources\"] }\n",
    );
    let e = ag(p, &["policy", "explain"]);
    assert_eq!(
        e.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&e.stdout)
    );
    assert!(out(&e)["findings"].to_string().contains("tests_missing"));
    // the same manifest under pull_request is only a warning
    policy(p, "profile = \"pull_request\"\n");
    assert_eq!(ag(p, &["policy", "explain"]).status.code(), Some(0));
}

#[test]
fn invalid_policy_entries_are_reported_not_silently_applied() {
    let d = repo();
    let p = d.path();
    policy(
        p,
        "profile = \"yolo\"\n[[impact]]\nname = \"x\"\npaths = []\n",
    );
    let e = out(&ag(p, &["policy", "explain"]));
    let notes = e["notes"].to_string();
    assert!(notes.contains("unknown profile"), "{notes}");
    assert!(notes.contains("needs at least one path glob"), "{notes}");
    assert_eq!(e["blocked"], false);
}

#[test]
fn schema_strict_in_release_blocks_unverifiable_schema_changes() {
    let d = repo();
    let p = d.path();
    write(
        p,
        "schemas/a.schema.json",
        r#"{"type":"object","properties":{"x":{"type":"string"}}}"#,
    );
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "schema"]);
    // a remote $ref cannot be resolved: outcome `unknown`
    write(
        p,
        "schemas/a.schema.json",
        r#"{"type":"object","properties":{"x":{"$ref":"https://example.com/x.json"},"y":{"type":"string"}}}"#,
    );
    policy(p, "profile = \"pull_request\"\n");
    assert_eq!(
        out(&ag(p, &["merge-check"]))["ok"],
        true,
        "pull_request blocks only `breaking`"
    );
    policy(p, "profile = \"release\"\n");
    assert_eq!(
        out(&ag(p, &["merge-check"]))["ok"],
        false,
        "release also blocks what it could not verify"
    );
}

fn xcode_present() -> bool {
    cfg!(target_os = "macos")
        && Command::new("xcodebuild")
            .arg("-version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
}

#[test]
fn real_xcode_satisfies_an_impact_rule_end_to_end() {
    if !xcode_present() {
        eprintln!("NOT VERIFIED: Xcode is not available; real Xcode policy test skipped");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    git(p, &["init", "-q", "-b", "main"]);
    git(p, &["config", "user.email", "t@t"]);
    git(p, &["config", "user.name", "t"]);
    git(p, &["config", "core.hooksPath", "/dev/null"]);
    write(p, ".gitignore", ".build/\n*.xcresult\n");
    write(
        p,
        "Package.swift",
        "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"G\", platforms: [.macOS(.v13)],\n  products: [.library(name: \"G\", targets: [\"G\"])],\n  targets: [.target(name: \"G\"), .testTarget(name: \"GTests\", dependencies: [\"G\"])])\n",
    );
    write(p, "Sources/G/G.swift", "public func g() -> Int { 1 }\n");
    write(p, "Tests/GTests/GTests.swift", "import XCTest\n@testable import G\nfinal class GTests: XCTestCase { func testG() { XCTAssertEqual(g(), 1) } }\n");
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "init"]);
    assert!(ag(p, &["init"]).status.success());
    policy(
        p,
        "profile = \"pull_request\"\n[[impact]]\nname = \"swift\"\npaths = [\"Sources/**\"]\nrequire_evidence = [\"xcode:test\"]\n",
    );
    let w = begin_and_claim(p, "a", "Sources/G/G.swift");
    write(
        p,
        "Sources/G/G.swift",
        "public func g() -> Int { 1 }\npublic func h() -> Int { 2 }\n",
    );
    assert_eq!(
        ag(p, &["policy", "explain", "--intent", &w.intent])
            .status
            .code(),
        Some(1)
    );
    let ev = ag(
        p,
        &[
            "evidence",
            "xcode",
            "test",
            "--intent",
            &w.intent,
            "--destination",
            "platform=macOS",
        ],
    );
    assert_eq!(
        ev.status.code(),
        Some(0),
        "{}{}",
        String::from_utf8_lossy(&ev.stdout),
        String::from_utf8_lossy(&ev.stderr)
    );
    assert_eq!(
        ag(p, &["policy", "explain", "--intent", &w.intent])
            .status
            .code(),
        Some(0)
    );
    let l = land(p, &w);
    assert!(
        l.status.success(),
        "{}{}",
        String::from_utf8_lossy(&l.stdout),
        String::from_utf8_lossy(&l.stderr)
    );
}
