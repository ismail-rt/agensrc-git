//! Source snapshot: binds evidence to the exact tree it was produced against.

use agensrc_core::SnapshotRef;
use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Command;

/// Paths that are build output or agensrc's own state; they never make evidence stale.
const IGNORED_PREFIXES: &[&str] = &[
    ".agensrc/",
    ".build/",
    "build/",
    ".gradle/",
    "DerivedData/",
    ".swiftpm/",
    ".idea/",
    "node_modules/",
    "target/",
];

fn ignored(path: &str) -> bool {
    IGNORED_PREFIXES.iter().any(|p| path.starts_with(p))
        || path.contains("/build/")
        || path.contains("/.build/")
        || path.contains("/DerivedData/")
        || path.contains("/.gradle/")
        || path.ends_with(".xcresult")
        || path.contains(".xcresult/")
}

fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git").args(args).current_dir(dir).output()?;
    anyhow::ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(out.stdout)
}

/// Compute the snapshot of the working tree at `repo`.
///
/// `id = sha256(HEAD, sorted(path, content-hash) of every changed/untracked, non-build file)`.
/// Files over 20 MB are fingerprinted by size and mtime instead of content.
pub fn compute(repo: &Path) -> Result<SnapshotRef> {
    let head = String::from_utf8(git(repo, &["rev-parse", "HEAD"]).unwrap_or_default())
        .unwrap_or_default()
        .trim()
        .to_string();
    let head = if head.is_empty() {
        "unborn".to_string()
    } else {
        head
    };
    let status = git(
        repo,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )
    .context("git status")?;
    let text = String::from_utf8_lossy(&status);
    let mut files: Vec<(String, String)> = Vec::new();
    let mut parts = text.split('\0').filter(|s| !s.is_empty());
    while let Some(entry) = parts.next() {
        if entry.len() < 4 {
            continue;
        }
        let (xy, rest) = entry.split_at(3);
        if xy.starts_with('R') || xy.starts_with('C') {
            parts.next();
        }
        if ignored(rest) {
            continue;
        }
        let p = repo.join(rest);
        let h = match std::fs::metadata(&p) {
            Ok(m) if m.is_file() => {
                if m.len() > 20 * 1024 * 1024 {
                    format!("big:{}:{:?}", m.len(), m.modified().ok())
                } else {
                    let bytes = std::fs::read(&p).unwrap_or_default();
                    hex::encode(Sha256::digest(&bytes))
                }
            }
            Ok(_) => "dir".into(),
            Err(_) => "deleted".into(),
        };
        files.push((rest.to_string(), h));
    }
    files.sort();
    let mut hasher = Sha256::new();
    hasher.update(head.as_bytes());
    for (p, h) in &files {
        hasher.update(b"\n");
        hasher.update(p.as_bytes());
        hasher.update(b"\0");
        hasher.update(h.as_bytes());
    }
    Ok(SnapshotRef {
        id: hex::encode(hasher.finalize())[..24].to_string(),
        head,
        dirty: !files.is_empty(),
        changed_files: files.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for a in [
            vec!["init", "-q"],
            vec!["config", "user.email", "t@t"],
            vec!["config", "user.name", "t"],
        ] {
            Command::new("git")
                .args(a)
                .current_dir(d.path())
                .status()
                .unwrap();
        }
        std::fs::write(d.path().join("a.swift"), "let a = 1\n").unwrap();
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
    fn id_changes_with_content_not_with_build_output() {
        let d = repo();
        let clean = compute(d.path()).unwrap();
        assert!(!clean.dirty);
        // build output does not count
        std::fs::create_dir_all(d.path().join("build")).unwrap();
        std::fs::write(d.path().join("build/x.o"), "obj").unwrap();
        std::fs::create_dir_all(d.path().join(".agensrc/cache")).unwrap();
        std::fs::write(d.path().join(".agensrc/cache/l.log"), "log").unwrap();
        assert_eq!(compute(d.path()).unwrap(), clean);
        // source edits do
        std::fs::write(d.path().join("a.swift"), "let a = 2\n").unwrap();
        let dirty = compute(d.path()).unwrap();
        assert!(dirty.dirty);
        assert_ne!(dirty.id, clean.id);
        // same edit again -> same id (content addressed)
        assert_eq!(compute(d.path()).unwrap().id, dirty.id);
        std::fs::write(d.path().join("a.swift"), "let a = 3\n").unwrap();
        assert_ne!(compute(d.path()).unwrap().id, dirty.id);
        // new untracked source file counts
        let before = compute(d.path()).unwrap();
        std::fs::write(d.path().join("b.swift"), "x\n").unwrap();
        assert_ne!(compute(d.path()).unwrap().id, before.id);
    }
}
