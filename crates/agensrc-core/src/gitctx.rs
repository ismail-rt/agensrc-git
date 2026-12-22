//! Git worktree discovery (main vs linked worktrees, shared common dir).
//!
//! Uses the `git` CLI so the answer matches what git itself reports, including
//! `GIT_DIR`-style setups, submodules, and `git worktree add`.

use crate::content_id;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Serialize)]
pub struct GitContext {
    /// Top level of *this* worktree.
    pub worktree_root: PathBuf,
    /// Per-worktree git dir (`.git` for the main worktree, `.git/worktrees/<n>` for linked).
    pub git_dir: PathBuf,
    /// Git dir shared by all worktrees of the repository.
    pub common_dir: PathBuf,
    pub is_linked: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    pub locked: bool,
    /// Set when git considers the worktree prunable (directory missing, ...).
    pub prunable: Option<String>,
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .with_context(|| format!("run git {}", args.join(" ")))?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

impl GitContext {
    pub fn discover(start: &Path) -> Result<Self> {
        let out = git(
            start,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--absolute-git-dir",
                "--git-common-dir",
            ],
        )?;
        let mut lines = out.lines();
        let root = lines.next().context("git rev-parse: no toplevel")?;
        let git_dir = lines.next().context("git rev-parse: no git dir")?;
        let common = lines.next().context("git rev-parse: no common dir")?;
        let canon = |p: &str| {
            let pb = PathBuf::from(p);
            pb.canonicalize().unwrap_or(pb)
        };
        let git_dir = canon(git_dir);
        let common_dir = canon(common);
        Ok(Self {
            worktree_root: canon(root),
            is_linked: git_dir != common_dir,
            git_dir,
            common_dir,
        })
    }

    /// Stable short id for a worktree path (survives renames of branches, not moves of the directory).
    pub fn worktree_id_for(path: &Path) -> String {
        let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        content_id(canon.to_string_lossy().as_bytes())[..12].to_string()
    }

    pub fn worktree_id(&self) -> String {
        Self::worktree_id_for(&self.worktree_root)
    }

    pub fn branch(&self) -> Option<String> {
        git(
            &self.worktree_root,
            &["symbolic-ref", "--short", "-q", "HEAD"],
        )
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    }

    pub fn head(&self) -> Option<String> {
        git(&self.worktree_root, &["rev-parse", "HEAD"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    /// Shared coordination database path (`<common-dir>/agensrc/coord.db`).
    pub fn coord_db_path(&self) -> PathBuf {
        self.common_dir.join("agensrc").join("coord.db")
    }

    /// Worktrees of this repository as reported by `git worktree list --porcelain`.
    /// The first entry is always the main worktree.
    pub fn list_worktrees(&self) -> Result<Vec<WorktreeEntry>> {
        let out = git(&self.worktree_root, &["worktree", "list", "--porcelain"])?;
        Ok(parse_worktree_porcelain(&out))
    }

    /// Paths with uncommitted changes in a worktree (staged, unstaged, untracked), repo-relative.
    pub fn changed_paths(worktree: &Path) -> Result<Vec<String>> {
        let out = git(
            worktree,
            &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        )?;
        let mut paths = Vec::new();
        let mut parts = out.split('\0').filter(|s| !s.is_empty());
        while let Some(entry) = parts.next() {
            if entry.len() < 4 {
                continue;
            }
            let (xy, rest) = entry.split_at(3);
            paths.push(rest.to_string());
            // renames carry the original path as the next NUL field
            if xy.starts_with('R') || xy.starts_with('C') {
                parts.next();
            }
        }
        paths.retain(|p| !p.starts_with(".agensrc/"));
        Ok(paths)
    }
}

pub fn parse_worktree_porcelain(text: &str) -> Vec<WorktreeEntry> {
    let mut out: Vec<WorktreeEntry> = Vec::new();
    let mut cur: Option<WorktreeEntry> = None;
    for line in text.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            if let Some(c) = cur.take() {
                out.push(c);
            }
            cur = Some(WorktreeEntry {
                path: PathBuf::from(p),
                head: None,
                branch: None,
                detached: false,
                bare: false,
                locked: false,
                prunable: None,
            });
        } else if let Some(c) = cur.as_mut() {
            if let Some(h) = line.strip_prefix("HEAD ") {
                c.head = Some(h.to_string());
            } else if let Some(b) = line.strip_prefix("branch ") {
                c.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
            } else if line == "detached" {
                c.detached = true;
            } else if line == "bare" {
                c.bare = true;
            } else if line == "locked" || line.starts_with("locked ") {
                c.locked = true;
            } else if line == "prunable" || line.starts_with("prunable ") {
                c.prunable = Some(
                    line.strip_prefix("prunable")
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                );
            }
        }
    }
    if let Some(c) = cur.take() {
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain() {
        let t = "worktree /a/main\nHEAD abc\nbranch refs/heads/main\n\nworktree /a/wt1\nHEAD def\nbranch refs/heads/feat\nlocked\n\nworktree /a/gone\nHEAD 123\ndetached\nprunable gitdir file points to non-existent location\n";
        let w = parse_worktree_porcelain(t);
        assert_eq!(w.len(), 3);
        assert_eq!(w[0].branch.as_deref(), Some("main"));
        assert!(w[1].locked);
        assert!(w[2].detached);
        assert!(w[2].prunable.as_deref().unwrap().contains("non-existent"));
    }
}
