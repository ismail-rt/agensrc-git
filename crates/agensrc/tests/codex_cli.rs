//! Codex integration and session recovery through the real CLI.

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

fn ag(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_agensrc"))
        .arg("--json")
        .args(args)
        .current_dir(dir)
        .env("CODEX_HOME", dir.join("fake-codex-home"))
        .output()
        .unwrap()
}

fn ag_ok(dir: &Path, args: &[&str]) -> Value {
    let o = ag(dir, args);
    assert!(
        o.status.success(),
        "{args:?}: {}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    serde_json::from_slice(&o.stdout).unwrap()
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for a in [
        vec!["init", "-q", "-b", "main"],
        vec!["config", "user.email", "t@t"],
        vec!["config", "user.name", "t"],
    ] {
        Command::new("git")
            .args(a)
            .current_dir(d.path())
            .status()
            .unwrap();
    }
    std::fs::write(d.path().join("a.rs"), "fn a() {}\n").unwrap();
    Command::new("git")
        .args(["add", "-A"])
        .current_dir(d.path())
        .status()
        .unwrap();
    Command::new("git")
        .args(["commit", "-qm", "i"])
        .current_dir(d.path())
        .status()
        .unwrap();
    d
}

#[test]
fn init_codex_setup_status_doctor_remove() {
    let d = repo();
    let p = d.path();
    std::fs::write(p.join("AGENTS.md"), "# Mine\n\nkeep me\n").unwrap();

    let dry = ag_ok(p, &["codex", "setup", "--dry-run"]);
    assert_eq!(dry["dry_run"], true);
    assert_eq!(
        std::fs::read_to_string(p.join("AGENTS.md")).unwrap(),
        "# Mine\n\nkeep me\n"
    );
    assert!(!p.join(".codex").exists());

    let init = ag_ok(p, &["init", "--codex"]);
    assert_eq!(init["enforce"], false);
    assert_eq!(init["codex"]["actions"][0]["action"], "append");

    let st = ag_ok(p, &["codex", "status"]);
    assert_eq!(st["agents_md"], "current");
    assert_eq!(st["project_config"], "managed");
    assert_eq!(st["initialized"], true);

    // idempotent
    let again = ag_ok(p, &["codex", "setup"]);
    assert!(again["actions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|a| a["action"] == "unchanged"));

    let doc = ag(p, &["codex", "doctor"]);
    let v: Value = serde_json::from_slice(&doc.stdout).unwrap();
    assert!(v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["id"] == "agents_md" && c["status"] == "ok"));

    // nothing written to the (fake) global Codex home
    assert!(!p.join("fake-codex-home").exists());

    ag_ok(p, &["codex", "remove"]);
    assert_eq!(
        std::fs::read_to_string(p.join("AGENTS.md"))
            .unwrap()
            .trim_end(),
        "# Mine\n\nkeep me"
    );
    assert!(!p.join(".codex").exists());
}

#[test]
fn doctor_fails_when_enforced_hooks_are_missing_in_this_worktree() {
    let d = repo();
    let p = d.path();
    ag_ok(p, &["init", "--enforce"]);
    std::fs::remove_dir_all(p.join(".agensrc/hooks")).unwrap();
    let out = ag(p, &["codex", "doctor"]);
    assert!(!out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], false);
    let hooks = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "hooks")
        .unwrap();
    assert_eq!(hooks["status"], "fail");
}

#[test]
fn session_recover_cli_flow() {
    let d = repo();
    let p = d.path();
    ag_ok(p, &["init"]);
    let b = ag_ok(
        p,
        &[
            "begin",
            "--goal",
            "port a",
            "--agent",
            "codex-1",
            "--harness",
            "codex",
        ],
    );
    let intent = b["intent_id"].as_str().unwrap().to_string();
    let session = b["session_id"].as_str().unwrap().to_string();
    ag_ok(
        p,
        &[
            "claim", "--agent", "codex-1", "--intent", &intent, "--path", "a.rs",
        ],
    );
    ag_ok(
        p,
        &[
            "session", "event", &session, "--kind", "edit", "--detail", "x", "--path", "a.rs",
        ],
    );
    ag_ok(p, &["session", "end", &session]); // the agent vanished

    let rep = ag_ok(p, &["session", "recover"]);
    assert_eq!(rep["items"][0]["state"], "resumable");
    assert_eq!(rep["items"][0]["harness"], "codex");

    let r = ag_ok(
        p,
        &[
            "session", "recover", "--resume", &intent, "--agent", "codex-1",
        ],
    );
    assert_eq!(r["new_session"], true);
    assert_eq!(r["leases_refreshed"], 1);

    let a = ag_ok(p, &["session", "recover", "--abandon", &intent]);
    assert_eq!(a["leases_released"], 1);
    assert_eq!(
        ag_ok(p, &["session", "recover"])["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        std::fs::read_to_string(p.join("a.rs")).unwrap(),
        "fn a() {}\n"
    );
}
