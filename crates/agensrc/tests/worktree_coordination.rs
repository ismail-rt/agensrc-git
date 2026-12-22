//! Acceptance tests: three real git worktrees coordinating through the shared store.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_agensrc")
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn ag(dir: &Path, args: &[&str]) -> Output {
    Command::new(bin())
        .arg("--json")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn ag_ok(dir: &Path, args: &[&str]) -> Value {
    let out = ag(dir, args);
    assert!(
        out.status.success(),
        "agensrc {args:?} failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

struct Fixture {
    _tmp: TempDir,
    main: PathBuf,
    wt1: PathBuf,
    wt2: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let main = root.join("main");
    std::fs::create_dir_all(main.join("src")).unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["config", "user.email", "t@t"]);
    git(&main, &["config", "user.name", "t"]);
    std::fs::write(main.join("src/a.rs"), "pub fn a() {}\n").unwrap();
    std::fs::write(main.join("src/b.rs"), "pub fn b() {}\n").unwrap();
    std::fs::write(main.join("Package.resolved"), "{}\n").unwrap();
    git(&main, &["add", "-A"]);
    git(&main, &["commit", "-q", "-m", "init"]);
    let wt1 = root.join("wt1");
    let wt2 = root.join("wt2");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat1",
            wt1.to_str().unwrap(),
        ],
    );
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat2",
            wt2.to_str().unwrap(),
        ],
    );
    for d in [&main, &wt1, &wt2] {
        let v = ag_ok(d, &["init"]);
        assert_eq!(v["ok"], true);
    }
    Fixture {
        _tmp: tmp,
        main,
        wt1,
        wt2,
    }
}

#[test]
fn three_worktrees_share_leases_and_report_conflicts() {
    let f = fixture();

    // agent A in main claims src/a.rs
    let a = ag_ok(
        &f.main,
        &[
            "claim", "--agent", "A", "--intent", "ia", "--path", "src/a.rs",
        ],
    );
    assert_eq!(a["status"], "acquired");
    assert_eq!(a["lease"]["mode"], "exclusive_write");

    // agent B in wt1 sees A's lease and is refused, with a structured explanation
    let out = ag(
        &f.wt1,
        &[
            "claim", "--agent", "B", "--intent", "ib", "--path", "src/a.rs",
        ],
    );
    assert!(!out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"], "lease_conflict");
    assert_eq!(v["conflict"]["other_agent_id"], "A");
    assert_eq!(v["conflict"]["holder_status"], "active");
    assert_eq!(
        v["conflict"]["other_worktree_path"].as_str().unwrap(),
        f.main.to_str().unwrap()
    );
    assert_eq!(v["conflict"]["other_branch"], "main");

    // B takes disjoint src/b.rs, C (wt2) is refused b.rs but may read a.rs shared
    ag_ok(
        &f.wt1,
        &[
            "claim", "--agent", "B", "--intent", "ib", "--path", "src/b.rs",
        ],
    );
    let out = ag(
        &f.wt2,
        &[
            "claim", "--agent", "C", "--intent", "ic", "--path", "src/b.rs",
        ],
    );
    assert!(!out.status.success());
    let out = ag(
        &f.wt2,
        &[
            "claim",
            "--agent",
            "C",
            "--intent",
            "ic",
            "--path",
            "src/a.rs",
            "--mode",
            "shared_read",
        ],
    );
    assert!(
        !out.status.success(),
        "shared_read still conflicts with an exclusive writer"
    );

    // all worktrees see the same 2 leases
    for d in [&f.main, &f.wt1, &f.wt2] {
        let l = ag_ok(d, &["leases", "list"]);
        assert_eq!(l.as_array().unwrap().len(), 2, "from {d:?}");
    }
    let mine = ag_ok(&f.wt1, &["leases", "list", "--mine"]);
    assert_eq!(mine.as_array().unwrap().len(), 1);

    // worktree list shows three worktrees, with enforcement + lease counts
    let wts = ag_ok(&f.wt2, &["worktree", "list"]);
    let wts = wts.as_array().unwrap();
    assert_eq!(wts.len(), 3);
    assert_eq!(wts.iter().filter(|w| w["current"] == true).count(), 1);
    assert_eq!(wts.iter().filter(|w| w["kind"] == "linked").count(), 2);
    let leased: usize = wts
        .iter()
        .map(|w| w["leases"].as_u64().unwrap() as usize)
        .sum();
    assert_eq!(leased, 2);

    // same file edited in two worktrees without coordination is detected
    std::fs::write(f.wt1.join("src/a.rs"), "pub fn a() { 1; }\n").unwrap();
    std::fs::write(f.wt2.join("src/a.rs"), "pub fn a() { 2; }\n").unwrap();
    let c = ag_ok(&f.main, &["worktree", "conflicts"]);
    let kinds: Vec<&str> = c
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["kind"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"dirty_overlap"), "{kinds:?}");
    assert!(kinds.contains(&"lease_vs_dirty"), "{kinds:?}");

    // agents registry
    let agents = ag_ok(&f.main, &["agents", "list"]);
    let ids: Vec<&str> = agents
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["agent_id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"A") && ids.contains(&"B"));
    let hb = ag_ok(&f.wt1, &["agents", "heartbeat", "--agent", "B"]);
    assert_eq!(hb["leases_refreshed"], 1);

    // landing in one worktree releases only its own lease
    let st = ag_ok(&f.wt1, &["worktree", "status"]);
    assert_eq!(st["my_leases"].as_array().unwrap().len(), 1);
    assert_eq!(st["other_leases"].as_array().unwrap().len(), 1);
}

#[test]
fn removed_worktree_is_orphaned_and_cleanup_is_dry_run_first() {
    let f = fixture();
    ag_ok(
        &f.wt2,
        &[
            "claim", "--agent", "C", "--intent", "ic", "--path", "src/b.rs",
        ],
    );
    // wt2 vanishes without `git worktree remove` (crashed agent, rm -rf)
    std::fs::remove_dir_all(&f.wt2).unwrap();

    // the holder is reported as orphaned, and blocks until reclaimed explicitly
    let out = ag(
        &f.main,
        &[
            "claim", "--agent", "A", "--intent", "ia", "--path", "src/b.rs",
        ],
    );
    assert!(!out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["conflict"]["holder_status"], "orphaned");

    // dry run changes nothing
    let r = ag_ok(&f.main, &["worktree", "cleanup"]);
    assert_eq!(r["dry_run"], true);
    assert_eq!(r["leases_released"].as_array().unwrap().len(), 1);
    assert_eq!(
        ag_ok(&f.main, &["leases", "list"])
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // --reclaim-stale takes over an orphaned lease, and only that
    let a = ag_ok(
        &f.main,
        &[
            "claim",
            "--agent",
            "A",
            "--intent",
            "ia",
            "--path",
            "src/b.rs",
            "--reclaim-stale",
        ],
    );
    assert_eq!(a["status"], "acquired_after_reclaim");

    let r = ag_ok(&f.main, &["worktree", "cleanup", "--apply"]);
    assert_eq!(r["dry_run"], false);
    assert_eq!(r["worktrees_forgotten"].as_array().unwrap().len(), 1);
    // user files in the other worktrees are untouched
    assert!(f.wt1.join("src/a.rs").exists());
}

#[test]
fn concurrent_processes_in_different_worktrees_have_one_winner() {
    let f = fixture();
    let dirs = [f.main.clone(), f.wt1.clone(), f.wt2.clone()];
    let mut children = Vec::new();
    for i in 0..9 {
        let d = dirs[i % 3].clone();
        children.push(std::thread::spawn(move || {
            ag(
                &d,
                &[
                    "claim",
                    "--agent",
                    &format!("agent-{i}"),
                    "--intent",
                    &format!("intent-{i}"),
                    "--path",
                    "src/a.rs",
                ],
            )
            .status
            .success()
        }));
    }
    let wins = children
        .into_iter()
        .map(|c| c.join().unwrap())
        .filter(|w| *w)
        .count();
    assert_eq!(wins, 1);
    assert_eq!(
        ag_ok(&f.main, &["leases", "list"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn hot_files_are_flagged_in_conflicts() {
    let f = fixture();
    ag_ok(
        &f.main,
        &[
            "claim",
            "--agent",
            "A",
            "--intent",
            "ia",
            "--path",
            "Package.resolved",
        ],
    );
    let out = ag(
        &f.wt1,
        &[
            "claim",
            "--agent",
            "B",
            "--intent",
            "ib",
            "--path",
            "Package.resolved",
        ],
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["conflict"]["hot_resources"][0]["kind"], "lockfile");
}
