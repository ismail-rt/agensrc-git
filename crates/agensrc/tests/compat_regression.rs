//! Backward compatibility of the CLI's JSON output.
//!
//! The key lists below were captured from the pre-change binary (git HEAD before the native
//! mobile work, built in a separate directory) running exactly these commands. New fields are
//! allowed; a key that existed before must still be there, with the same JSON type.

use serde_json::Value;
use std::path::Path;
use std::process::Command;

fn ag(dir: &Path, args: &[&str]) -> Value {
    let o = Command::new(env!("CARGO_BIN_EXE_agensrc"))
        .arg("--json")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{args:?}: {}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{args:?}: not json ({e})"))
}

fn first(v: Value) -> Value {
    match v {
        Value::Array(a) => a.into_iter().next().expect("empty array"),
        v => v,
    }
}

fn assert_keeps(label: &str, got: &Value, legacy: &[&str]) {
    let obj = got
        .as_object()
        .unwrap_or_else(|| panic!("{label}: not an object: {got}"));
    for k in legacy {
        assert!(
            obj.contains_key(*k),
            "{label}: legacy key `{k}` disappeared; have {:?}",
            obj.keys().collect::<Vec<_>>()
        );
    }
}

fn git(dir: &Path, args: &[&str]) {
    assert!(Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
}

#[test]
fn legacy_json_keys_survive_in_every_existing_command() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    git(p, &["init", "-q", "-b", "main"]);
    git(p, &["config", "user.email", "t@t"]);
    git(p, &["config", "user.name", "t"]);
    std::fs::create_dir_all(p.join("src")).unwrap();
    std::fs::write(
        p.join("src/pay.rs"),
        "pub fn charge(amount: i64) -> i64 {\n    amount\n}\n",
    )
    .unwrap();
    std::fs::write(
        p.join("src/caller.rs"),
        "pub fn checkout() -> i64 {\n    charge(10)\n}\n",
    )
    .unwrap();
    git(p, &["add", "."]);
    git(p, &["commit", "-qm", "base"]);

    assert_keeps(
        "init",
        &ag(p, &["init"]),
        &["agensrc", "enforce", "hooks", "ok", "repo"],
    );
    assert_keeps(
        "map",
        &ag(p, &["map"]),
        &["edges", "entities", "files", "skipped_unchanged"],
    );
    let entity = &[
        "end_byte",
        "end_line",
        "id",
        "kind",
        "language",
        "name",
        "path",
        "qualified_name",
        "signature",
        "start_byte",
        "start_line",
    ];
    assert_keeps(
        "ask callers",
        &first(ag(p, &["ask", "callers", "charge"])),
        entity,
    );
    assert_keeps(
        "ask search",
        &first(ag(p, &["ask", "search", "charge"])),
        entity,
    );

    let begin = ag(p, &["begin", "--goal", "g", "--agent", "a"]);
    assert_keeps(
        "begin",
        &begin,
        &["agent_id", "goal", "intent_id", "session_id"],
    );
    let intent = begin["intent_id"].as_str().unwrap().to_string();

    let claim = ag(
        p,
        &[
            "claim",
            "--agent",
            "a",
            "--intent",
            &intent,
            "--path",
            "src/pay.rs",
        ],
    );
    assert_keeps("claim", &claim, &["lease", "status"]);
    assert_eq!(claim["status"], "acquired");
    assert_keeps(
        "lease list",
        &first(ag(p, &["lease", "list"])),
        &[
            "agent_id",
            "created_at",
            "expires_at",
            "id",
            "intent_id",
            "paths",
            "symbols",
        ],
    );
    assert_keeps(
        "policy",
        &ag(p, &["policy"]),
        &[
            "allow_force",
            "allow_skip_evidence",
            "block_bare_git_commit",
            "evidence_commands",
            "lease_ttl_secs",
            "require_agensrc_land",
        ],
    );

    std::fs::write(
        p.join("src/pay.rs"),
        "pub fn charge(amount: i64, c: &str) -> i64 {\n    amount\n}\n",
    )
    .unwrap();
    let mc = ag(p, &["merge-check"]);
    assert_keeps(
        "merge-check",
        &mc,
        &[
            "breaking_symbols",
            "contract_hits",
            "ok",
            "overlapping_entities",
            "overlapping_paths",
            "semantic_risks",
            "textual_clean",
        ],
    );
    assert_eq!(mc["ok"], false, "the Rust semantic break is still detected");
    assert!(
        mc["semantic_risks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.as_str().unwrap().contains("external callers")),
        "{mc}"
    );

    assert_keeps(
        "blast-radius",
        &ag(p, &["blast-radius", "--path", "src/pay.rs"]),
        &["entities", "entity_count", "packages", "path_count"],
    );
    assert_keeps(
        "evidence --command",
        &ag(p, &["evidence", "--intent", &intent, "--command", "true"]),
        &[
            "at",
            "command",
            "exit_code",
            "id",
            "intent_id",
            "passed",
            "summary",
        ],
    );
}

/// The legacy hand-written policy (no profile, no new keys) still means exactly what it meant.
#[test]
fn a_pre_change_policy_file_keeps_its_meaning() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    git(p, &["init", "-q", "-b", "main"]);
    ag(p, &["init"]);
    std::fs::write(
        p.join(".agensrc/policy.toml"),
        "require_agensrc_land = true\nblock_bare_git_commit = true\nallow_force = false\nallow_skip_evidence = true\nlease_ttl_secs = 123\n",
    )
    .unwrap();
    let pol = ag(p, &["policy"]);
    assert_eq!(pol["lease_ttl_secs"], 123);
    assert_eq!(pol["allow_skip_evidence"], true);
    assert_eq!(pol["profile"], Value::Null, "no profile unless asked for");
    assert_eq!(pol["schema_compat"], "off");
    assert_eq!(pol["parity"], "off");
    assert_eq!(pol["impact_rules"], serde_json::json!([]));
}
