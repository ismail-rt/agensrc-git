//! JSON Schema commands and the opt-in merge-check integration, through the real CLI.

use serde_json::{json, Value};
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

const SCHEMA: &str = "schemas/user.schema.json";

fn user_schema() -> Value {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "https://example.com/user.schema.json",
        "type": "object",
        "required": ["id"],
        "properties": {
            "id": {"type": "string"},
            "name": {"type": "string"},
            "role": {"enum": ["admin", "member"]}
        }
    })
}

fn write_schema(dir: &Path, v: &Value) {
    std::fs::write(dir.join(SCHEMA), serde_json::to_string_pretty(v).unwrap()).unwrap();
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    git(p, &["init", "-q", "-b", "main"]);
    git(p, &["config", "user.email", "t@t"]);
    git(p, &["config", "user.name", "t"]);
    std::fs::create_dir_all(p.join("schemas")).unwrap();
    std::fs::create_dir_all(p.join("Sources")).unwrap();
    write_schema(p, &user_schema());
    std::fs::write(p.join("package.json"), r#"{"name":"x","version":"1"}"#).unwrap();
    std::fs::write(
        p.join("Sources/User.swift"),
        "// decodes user.schema.json\nstruct User: Codable {\n  let id: String\n  let role: String\n}\n",
    )
    .unwrap();
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "init"]);
    assert!(ag(p, &["init"]).status.success());
    d
}

fn edit(dir: &Path, f: impl FnOnce(&mut Value)) {
    let mut v = user_schema();
    f(&mut v);
    write_schema(dir, &v);
}

#[test]
fn discover_finds_schemas_and_skips_other_json() {
    let d = repo();
    let v = out(&ag(d.path(), &["schema", "discover"]));
    let paths: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, vec![SCHEMA]);
    assert_eq!(v[0]["id"], "https://example.com/user.schema.json");
}

#[test]
fn unchanged_schema_is_compatible_exit_0() {
    let d = repo();
    let o = ag(d.path(), &["schema", "compatibility", "--path", SCHEMA]);
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(out(&o)["outcome"], "compatible");
}

#[test]
fn breaking_change_exits_1_and_direction_matters() {
    let d = repo();
    edit(d.path(), |v| {
        v["required"] = json!(["id", "name"]);
    });
    let o = ag(d.path(), &["schema", "compatibility", "--path", SCHEMA]);
    assert_eq!(o.status.code(), Some(1));
    let r = out(&o);
    assert_eq!(r["outcome"], "breaking");
    assert_eq!(r["base"], "HEAD");
    assert!(r["changes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["kind"] == "required_added" && c["pointer"] == "/required/name"));
    // adding a required property only breaks old *data*; old readers of new data are fine
    let f = ag(
        d.path(),
        &[
            "schema",
            "compatibility",
            "--path",
            SCHEMA,
            "--direction",
            "forward",
        ],
    );
    assert_eq!(f.status.code(), Some(0));
    assert_eq!(out(&f)["outcome"], "compatible");
    let b = ag(
        d.path(),
        &[
            "schema",
            "compatibility",
            "--path",
            SCHEMA,
            "--direction",
            "backward",
        ],
    );
    assert_eq!(b.status.code(), Some(1));
    // diff is informational
    let diff = ag(d.path(), &["schema", "diff", "--path", SCHEMA]);
    assert_eq!(diff.status.code(), Some(0));
}

#[test]
fn potentially_breaking_exits_2_and_compare_against_a_base_revision() {
    let d = repo();
    edit(d.path(), |v| {
        v["properties"].as_object_mut().unwrap().remove("name");
    });
    let o = ag(d.path(), &["schema", "compatibility", "--path", SCHEMA]);
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(out(&o)["outcome"], "potentially_breaking");
    // commit it; HEAD now equals the file, but an earlier base still shows the change
    git(d.path(), &["commit", "-qam", "drop name"]);
    let same = ag(d.path(), &["schema", "compatibility", "--path", SCHEMA]);
    assert_eq!(out(&same)["outcome"], "compatible");
    let old = ag(
        d.path(),
        &[
            "schema",
            "compatibility",
            "--path",
            SCHEMA,
            "--base",
            "HEAD~1",
        ],
    );
    assert_eq!(old.status.code(), Some(2));
}

#[test]
fn unsupported_and_unknown_exit_3_never_compatible() {
    let d = repo();
    edit(d.path(), |v| {
        v["properties"]["id"] = json!({"type": "string", "not": {"const": "root"}});
    });
    // `not` appears only in the new version: that is a change to an unanalysed keyword
    let o = ag(d.path(), &["schema", "compatibility", "--path", SCHEMA]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(out(&o)["outcome"], "unsupported");
    // remote $ref
    edit(d.path(), |v| {
        v["properties"]["id"] = json!({"$ref": "https://example.com/id.json"});
    });
    let o = ag(d.path(), &["schema", "compatibility", "--path", SCHEMA]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(out(&o)["outcome"], "unknown");
}

#[test]
fn compare_two_files_outside_git_history() {
    let d = repo();
    let mut newer = user_schema();
    newer["properties"]["id"]["type"] = json!("integer");
    std::fs::write(d.path().join("old.json"), user_schema().to_string()).unwrap();
    std::fs::write(d.path().join("new.json"), newer.to_string()).unwrap();
    let o = ag(
        d.path(),
        &[
            "schema",
            "compatibility",
            "--old",
            "old.json",
            "--new",
            "new.json",
        ],
    );
    assert_eq!(o.status.code(), Some(1));
    assert!(out(&o)["changes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["pointer"] == "/properties/id/type"));
}

#[test]
fn validate_schema_and_instances() {
    let d = repo();
    let p = d.path();
    let o = ag(p, &["schema", "validate", SCHEMA]);
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(out(&o)["ok"], true);

    std::fs::write(p.join("good.json"), r#"{"id":"1","role":"admin"}"#).unwrap();
    std::fs::write(p.join("bad.json"), r#"{"name":"x","role":"root"}"#).unwrap();
    let ok = ag(
        p,
        &["schema", "validate", SCHEMA, "--instance", "good.json"],
    );
    assert_eq!(ok.status.code(), Some(0));
    let bad = ag(p, &["schema", "validate", SCHEMA, "--instance", "bad.json"]);
    assert_eq!(bad.status.code(), Some(1));
    let r = out(&bad);
    let msgs = r["instances"][0]["result"]["errors"].to_string();
    assert!(msgs.contains("missing required property `id`"), "{msgs}");
    assert!(msgs.contains("is not one of"), "{msgs}");

    // a broken schema document is reported, not accepted
    std::fs::write(
        p.join("schemas/broken.schema.json"),
        r##"{"type":"objekt","properties":{"a":{"$ref":"#/$defs/nope"}}}"##,
    )
    .unwrap();
    let b = ag(p, &["schema", "validate", "schemas/broken.schema.json"]);
    assert_eq!(b.status.code(), Some(1));
    assert_eq!(out(&b)["ok"], false);
}

#[test]
fn impact_finds_references_and_property_mentions() {
    let d = repo();
    edit(d.path(), |v| {
        v["properties"]["role"] = json!({"enum": ["admin", "member", "guest"]});
    });
    let o = ag(d.path(), &["schema", "impact", "--path", SCHEMA]);
    let r = out(&o);
    assert_eq!(r["report"]["outcome"], "breaking");
    let refs = r["impact"]["references"].to_string();
    assert!(refs.contains("Sources/User.swift"), "{refs}");
    let props = r["impact"]["property_impact"].as_array().unwrap();
    let role = props
        .iter()
        .find(|p| p["property"] == "role")
        .expect("role impact");
    assert!(role["hits"].to_string().contains("Sources/User.swift"));
    assert!(r["impact"]["caveats"].to_string().contains("textual"));
}

#[test]
fn merge_check_schema_policy_off_warn_block() {
    let d = repo();
    let p = d.path();
    edit(p, |v| {
        v["required"] = json!(["id", "name"]);
    });
    let policy = p.join(".agensrc/policy.toml");
    let base = std::fs::read_to_string(&policy).unwrap_or_default();
    let set = |mode: &str| {
        std::fs::write(&policy, format!("{base}\nschema_compat = \"{mode}\"\n")).unwrap()
    };

    // default (off): no schema analysis at all
    let r = out(&ag(p, &["merge-check"]));
    assert!(r.get("schema_reports").is_none(), "{r}");
    assert_eq!(r["ok"], true);

    set("warn");
    let r = out(&ag(p, &["merge-check"]));
    assert_eq!(r["schema_reports"][0]["outcome"], "breaking");
    assert!(r["semantic_risks"].to_string().contains("breaking change"));
    assert_eq!(r["ok"], true, "warn must not block");

    set("block");
    let r = out(&ag(p, &["merge-check"]));
    assert_eq!(r["ok"], false);

    // a compatible edit is not blocked even in block mode
    edit(p, |v| {
        v["properties"]["nick"] = json!({"type": "string"});
    });
    let r = out(&ag(p, &["merge-check"]));
    assert_eq!(r["ok"], true);
}

#[test]
fn verify_runs_schema_gate_when_policy_opts_in() {
    let d = repo();
    let p = d.path();
    edit(p, |v| {
        v["required"] = json!(["id", "name"]);
    });
    let policy = p.join(".agensrc/policy.toml");
    let base = std::fs::read_to_string(&policy).unwrap_or_default();
    std::fs::write(&policy, format!("{base}\nschema_compat = \"block\"\n")).unwrap();

    let o = ag(p, &["verify", "--range", "HEAD"]);
    assert_eq!(
        o.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    let r = out(&o);
    assert_eq!(r["ok"], false);
    assert_eq!(r["merge_check_ok"], false);
    assert_eq!(r["schema_reports"][0]["outcome"], "breaking");
}

#[test]
fn identical_circular_schema_is_compatible() {
    let d = repo();
    let p = d.path();
    std::fs::write(
        p.join("schemas/cycle.schema.json"),
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"A":{"$ref":"#/$defs/B"},"B":{"$ref":"#/$defs/A"}},"$ref":"#/$defs/A"}"##,
    )
    .unwrap();
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "cycle"]);
    let o = ag(
        p,
        &[
            "schema",
            "compatibility",
            "--path",
            "schemas/cycle.schema.json",
        ],
    );
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    assert_eq!(out(&o)["outcome"], "compatible");
}
