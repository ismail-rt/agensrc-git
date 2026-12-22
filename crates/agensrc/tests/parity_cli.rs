//! Feature parity manifest through the real CLI.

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

fn ag_text(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_agensrc"))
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

const MANIFEST: &str = r#"version: 1
platforms: [ios, android]
features:
  - id: login
    name: Login
    owner: identity
    platforms:
      ios:
        status: implemented
        paths: ["ios/Sources/Login"]
        tests: ["ios/Tests/LoginTests"]
        symbols: [LoginViewModel]
      android:
        status: implemented
        paths: ["android/app/src/main/kotlin/login"]
        tests: ["android/app/src/test/kotlin/login"]
    schemas: ["schemas/login.schema.json"]
  - id: payments
    platforms:
      ios: { status: implemented, paths: ["ios/Sources/Pay"], tests: ["ios/Tests/PayTests"] }
      android: in_progress
"#;

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    git(p, &["init", "-q", "-b", "main"]);
    git(p, &["config", "user.email", "t@t"]);
    git(p, &["config", "user.name", "t"]);
    write(
        p,
        "ios/Sources/Login/LoginViewModel.swift",
        "final class LoginViewModel {}\n",
    );
    write(
        p,
        "ios/Tests/LoginTests/LoginTests.swift",
        "import XCTest\n",
    );
    write(p, "ios/Sources/Pay/Pay.swift", "struct Pay {}\n");
    write(p, "ios/Tests/PayTests/PayTests.swift", "import XCTest\n");
    write(
        p,
        "android/app/src/main/kotlin/login/Login.kt",
        "class Login\n",
    );
    write(
        p,
        "android/app/src/test/kotlin/login/LoginTest.kt",
        "class LoginTest\n",
    );
    write(
        p,
        "schemas/login.schema.json",
        r#"{"type":"object","properties":{"u":{"type":"string"}}}"#,
    );
    write(p, ".agensrc/features.yaml", MANIFEST);
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "init"]);
    assert!(ag(p, &["init"]).status.success());
    d
}

#[test]
fn init_writes_a_template_once_and_never_overwrites() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    git(p, &["init", "-q", "-b", "main"]);
    assert!(ag(p, &["init"]).status.success());
    assert!(ag(p, &["parity", "init"]).status.success());
    let text = std::fs::read_to_string(p.join(".agensrc/features.yaml")).unwrap();
    assert!(text.contains("version: 1"));
    std::fs::write(
        p.join(".agensrc/features.yaml"),
        "version: 1\nfeatures: []\n",
    )
    .unwrap();
    let again = ag(p, &["parity", "init"]);
    assert!(!again.status.success());
    assert_eq!(
        std::fs::read_to_string(p.join(".agensrc/features.yaml")).unwrap(),
        "version: 1\nfeatures: []\n"
    );
    assert!(ag(p, &["parity", "init", "--force"]).status.success());
    // the generated template must pass `check`
    assert_eq!(ag(p, &["parity", "check"]).status.code(), Some(0));
}

#[test]
fn list_and_status() {
    let d = repo();
    let l = out(&ag(d.path(), &["parity", "list"]));
    assert_eq!(l[0]["id"], "login");
    assert_eq!(l[1]["platforms"]["android"], "in_progress");

    let r = out(&ag(d.path(), &["parity", "status"]));
    assert_eq!(r["features"][0]["parity"], "full");
    assert_eq!(r["features"][1]["parity"], "partial");
    assert_eq!(r["features"][1]["gaps"][0], "android");
    assert_eq!(r["summary"]["features"], 2);
    let one = out(&ag(d.path(), &["parity", "status", "--feature", "login"]));
    assert_eq!(one["features"].as_array().unwrap().len(), 1);
    assert_ne!(
        ag(d.path(), &["parity", "status", "--feature", "nope"])
            .status
            .code(),
        Some(0)
    );
}

#[test]
fn check_gates_on_errors_and_strict_on_warnings() {
    let d = repo();
    let p = d.path();
    // the gap on payments/android is only a warning
    assert_eq!(ag(p, &["parity", "check"]).status.code(), Some(0));
    assert_eq!(
        ag(p, &["parity", "check", "--strict"]).status.code(),
        Some(1)
    );

    // a claim that no file supports is an error
    std::fs::remove_dir_all(p.join("ios/Sources/Login")).unwrap();
    let o = ag(p, &["parity", "check"]);
    assert_eq!(o.status.code(), Some(1));
    let r = out(&o);
    assert_eq!(r["features"][0]["parity"], "unverified");
    assert!(r["issues"].to_string().contains("paths_match_nothing"));
}

#[test]
fn symbols_are_checked_only_when_an_index_exists() {
    let d = repo();
    let p = d.path();
    let r = out(&ag(p, &["parity", "status"]));
    let ios = &r["features"][0]["platforms"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["platform"] == "ios")
        .unwrap()
        .clone();
    assert!(
        ios["symbols"][0]["found"].is_null(),
        "no index: not checked, not 'missing'"
    );

    assert!(ag(p, &["map"]).status.success());
    let r = out(&ag(p, &["parity", "status"]));
    let ios = &r["features"][0]["platforms"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["platform"] == "ios")
        .unwrap()
        .clone();
    assert_eq!(ios["symbols"][0]["found"], true);

    // rename the class: now it is missing from the index
    write(
        p,
        "ios/Sources/Login/LoginViewModel.swift",
        "final class LoginModel {}\n",
    );
    assert!(ag(p, &["map"]).status.success());
    let r = out(&ag(p, &["parity", "status"]));
    assert!(
        r["issues"].to_string().contains("symbol_not_found"),
        "{}",
        r["issues"]
    );
}

#[test]
fn report_formats() {
    let d = repo();
    let md = ag_text(d.path(), &["parity", "report", "--format", "markdown"]);
    let t = String::from_utf8_lossy(&md.stdout);
    assert!(t.contains("| Feature | ios | android | Parity |"), "{t}");
    assert!(t.contains("Login"));
    assert!(t.contains("not a test result"));
    let term = ag_text(d.path(), &["parity", "report"]);
    assert!(String::from_utf8_lossy(&term.stdout).contains("payments"));
    let j = out(&ag(d.path(), &["parity", "report", "--format", "json"]));
    assert_eq!(j["summary"]["features"], 2);
    assert!(!ag(d.path(), &["parity", "report", "--format", "pdf"])
        .status
        .success());
}

#[test]
fn diff_reports_manifest_changes_and_one_sided_drift() {
    let d = repo();
    let p = d.path();
    // a change on iOS only (uncommitted) + a manifest status change
    write(
        p,
        "ios/Sources/Login/LoginViewModel.swift",
        "final class LoginViewModel { var x = 1 }\n",
    );
    let m = std::fs::read_to_string(p.join(".agensrc/features.yaml"))
        .unwrap()
        .replace("android: in_progress", "android: implemented");
    write(p, ".agensrc/features.yaml", &m);
    write(
        p,
        "schemas/login.schema.json",
        r#"{"type":"object","properties":{"u":{"type":"integer"}}}"#,
    );
    let r = out(&ag(p, &["parity", "diff"]));
    assert!(r["manifest_changes"].to_string().contains("status_changed"));
    let drift = &r["drift"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["feature"] == "login")
        .unwrap()
        .clone();
    assert_eq!(drift["touched"][0], "ios");
    assert_eq!(drift["untouched"][0], "android");
    assert_eq!(drift["schemas_changed"][0], "schemas/login.schema.json");

    // the feature view cross-links schema compatibility
    let f = out(&ag(p, &["parity", "feature", "login"]));
    assert_eq!(f["schema_reports"][0]["outcome"], "breaking");
}

#[test]
fn invalid_manifests_are_rejected_loudly() {
    let d = repo();
    let p = d.path();
    write(p, ".agensrc/features.yaml", "version: 9\nfeatures: []\n");
    let o = ag(p, &["parity", "status"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("not supported"));
    write(
        p,
        ".agensrc/features.yaml",
        "version: 1\nfeatures:\n  - id: a\n    platfroms: {}\n",
    );
    assert!(!ag(p, &["parity", "status"]).status.success());
    // duplicate ids are manifest errors, so `check` fails
    write(
        p,
        ".agensrc/features.yaml",
        "version: 1\nfeatures:\n  - id: a\n  - id: a\n",
    );
    assert_eq!(ag(p, &["parity", "check"]).status.code(), Some(1));
    std::fs::remove_file(p.join(".agensrc/features.yaml")).unwrap();
    assert!(!ag(p, &["parity", "status"]).status.success());
}
