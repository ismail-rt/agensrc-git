//! Git interop: status, commit with trailers, notes, history truth, merge-tree.

use agensrc_core::HistoryStatus;
use anyhow::{bail, Context, Result};
use git2::{DiffOptions, Oid, Repository, StatusOptions};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct GitRepo {
    pub path: PathBuf,
    repo: Repository,
}

impl GitRepo {
    pub fn open(path: &Path) -> Result<Self> {
        let repo = Repository::discover(path).context("open git repo")?;
        let path = repo
            .workdir()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| path.to_path_buf());
        Ok(Self { path, repo })
    }

    pub fn head_oid(&self) -> Result<String> {
        let head = self.repo.head()?.peel_to_commit()?;
        Ok(head.id().to_string())
    }

    pub fn changed_paths(&self) -> Result<Vec<String>> {
        let mut opts = StatusOptions::new();
        opts.include_untracked(true)
            .recurse_untracked_dirs(true)
            .include_unmodified(false);
        let statuses = self.repo.statuses(Some(&mut opts))?;
        let mut paths = HashSet::new();
        for entry in statuses.iter() {
            if let Some(path) = entry.path() {
                if path.starts_with(".agensrc/") {
                    continue;
                }
                paths.insert(path.to_string());
            }
        }
        let mut v: Vec<_> = paths.into_iter().collect();
        v.sort();
        Ok(v)
    }

    pub fn staged_or_workdir_paths(&self) -> Result<Vec<String>> {
        self.changed_paths()
    }

    /// Build commit message with agensrc trailers.
    pub fn format_commit_message(
        subject: &str,
        trailers: &[(&str, &str)],
    ) -> String {
        let mut msg = subject.trim().to_string();
        if !msg.ends_with('\n') {
            msg.push('\n');
        }
        msg.push('\n');
        for (k, v) in trailers {
            msg.push_str(&format!("{k}: {v}\n"));
        }
        msg
    }

    /// Stage paths and create a commit via `git` CLI so hooks see AGENSRC_LAND=1.
    pub fn commit_with_trailers(
        &self,
        subject: &str,
        trailers: &[(&str, &str)],
        paths: &[String],
    ) -> Result<String> {
        let to_stage = if paths.is_empty() {
            self.changed_paths()?
        } else {
            paths.to_vec()
        };
        for p in &to_stage {
            let full = self.path.join(p);
            if full.exists() {
                let st = Command::new("git")
                    .args(["add", "--", p])
                    .current_dir(&self.path)
                    .status()
                    .context("git add")?;
                if !st.success() {
                    bail!("git add failed for {p}");
                }
            } else {
                let _ = Command::new("git")
                    .args(["rm", "--", p])
                    .current_dir(&self.path)
                    .status();
            }
        }
        let message = Self::format_commit_message(subject, trailers);
        let mut cmd = Command::new("git");
        cmd.args(["commit", "-m", &message])
            .current_dir(&self.path)
            .env("AGENSRC_LAND", "1");
        let out = cmd.output().context("git commit")?;
        if !out.status.success() {
            // fallback: empty repo may need allow empty author config — surface stderr
            bail!(
                "git commit failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let oid = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&self.path)
            .output()
            .context("rev-parse")?;
        Ok(String::from_utf8_lossy(&oid.stdout).trim().to_string())
    }

    /// Write git notes under refs/notes/agensrc.
    pub fn add_note(&self, commit: &str, body: &str) -> Result<()> {
        let oid = Oid::from_str(commit)?;
        let notes_ref = "refs/notes/agensrc";
        // Use CLI for notes to avoid complex git2 notes API edge cases
        let status = Command::new("git")
            .args(["notes", "--ref", "agensrc", "add", "-f", "-m", body, commit])
            .current_dir(&self.path)
            .status()
            .context("git notes")?;
        if !status.success() {
            // create empty and retry
            let _ = Command::new("git")
                .args(["notes", "--ref", "agensrc", "add", "-f", "-m", body, &oid.to_string()])
                .current_dir(&self.path)
                .status();
            let _ = notes_ref;
        }
        Ok(())
    }

    pub fn history_status(&self) -> Result<HistoryStatus> {
        let shallow_file = self.repo.path().join("shallow");
        let shallow = shallow_file.exists();
        let mut depth = None;
        if shallow {
            if let Ok(text) = std::fs::read_to_string(&shallow_file) {
                depth = Some(text.lines().count() as u64);
            }
        }
        // detect partial clone filters via config
        let config = self.repo.config().ok();
        let filter = config
            .as_ref()
            .and_then(|c| c.get_string("remote.origin.partialclonefilter").ok())
            .unwrap_or_default();
        let blobless = filter.contains("blob:none");
        let treeless = filter.contains("tree:0");
        let safe_for_blame = !shallow || depth.unwrap_or(0) > 1;
        let message = if shallow && !safe_for_blame {
            "SHALLOW clone: blame/log may silently lie. Use blobless or full clone for history."
                .into()
        } else if shallow {
            format!("Shallow clone (boundary commits: {:?}). Deepen before long history queries.", depth)
        } else if treeless {
            "Treeless partial clone: path history may be slow or incomplete.".into()
        } else if blobless {
            "Blobless partial clone: history OK; blobs fetched on demand.".into()
        } else {
            "Full history available.".into()
        };
        Ok(HistoryStatus {
            shallow,
            depth,
            blobless,
            treeless,
            safe_for_blame,
            message,
        })
    }

    pub fn ensure_history_safe(&self, for_blame: bool) -> Result<HistoryStatus> {
        let st = self.history_status()?;
        if for_blame && !st.safe_for_blame {
            bail!(
                "refusing history operation: {}. Run `agensrc history status` / unshallow or use --filter=blob:none.",
                st.message
            );
        }
        if st.shallow && st.depth == Some(1) {
            bail!("refusing history operation on depth-1 shallow clone: {}", st.message);
        }
        Ok(st)
    }

    pub fn log_oneline(&self, n: usize, path: Option<&str>) -> Result<Vec<String>> {
        self.ensure_history_safe(false)?;
        let mut args = vec!["log".into(), format!("-{n}"), "--oneline".into()];
        if let Some(p) = path {
            args.push("--".into());
            args.push(p.into());
        }
        let out = Command::new("git")
            .args(&args)
            .current_dir(&self.path)
            .output()
            .context("git log")?;
        if !out.status.success() {
            bail!("git log failed: {}", String::from_utf8_lossy(&out.stderr));
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|s| s.to_string())
            .collect())
    }

    pub fn blame_file(&self, path: &str) -> Result<String> {
        self.ensure_history_safe(true)?;
        let out = Command::new("git")
            .args(["blame", "--", path])
            .current_dir(&self.path)
            .output()
            .context("git blame")?;
        if !out.status.success() {
            bail!("git blame failed: {}", String::from_utf8_lossy(&out.stderr));
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    /// Textual merge check via git merge-tree (no checkout).
    pub fn merge_tree_clean(&self, ours: &str, theirs: &str) -> Result<(bool, String)> {
        let out = Command::new("git")
            .args(["merge-tree", ours, theirs])
            .current_dir(&self.path)
            .output()
            .context("git merge-tree")?;
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let conflict = text.contains("changed in both")
            || text.contains("CONFLICT")
            || text.contains("<<<<<<");
        Ok((!conflict && out.status.success(), text))
    }

    pub fn diff_paths_between(&self, a: &str, b: &str) -> Result<Vec<String>> {
        let out = Command::new("git")
            .args(["diff", "--name-only", a, b])
            .current_dir(&self.path)
            .output()
            .context("git diff")?;
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.is_empty())
            .map(|s| s.to_string())
            .collect())
    }

    pub fn worktree_paths(&self) -> Result<Vec<String>> {
        // list worktrees for multi-agent awareness
        let out = Command::new("git")
            .args(["worktree", "list", "--porcelain"])
            .current_dir(&self.path)
            .output()?;
        let mut paths = Vec::new();
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                paths.push(p.to_string());
            }
        }
        Ok(paths)
    }

    pub fn is_inside_worktree(&self) -> bool {
        self.repo.is_worktree()
    }

    /// Files changed in working tree vs HEAD as unified path list for blast radius.
    pub fn diff_name_only_head(&self) -> Result<Vec<String>> {
        let mut opts = DiffOptions::new();
        opts.include_untracked(true);
        let diff = self
            .repo
            .diff_index_to_workdir(None, Some(&mut opts))?;
        let mut paths = Vec::new();
        diff.foreach(
            &mut |delta, _| {
                if let Some(p) = delta.new_file().path().or_else(|| delta.old_file().path()) {
                    let s = p.to_string_lossy().to_string();
                    if !s.starts_with(".agensrc/") {
                        paths.push(s);
                    }
                }
                true
            },
            None,
            None,
            None,
        )?;
        // also include staged
        for p in self.changed_paths()? {
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn commit_trailers_roundtrip() {
        let dir = tempdir().unwrap();
        let path = dir.path();
        Command::new("git").args(["init"]).current_dir(path).status().unwrap();
        Command::new("git")
            .args(["config", "user.email", "t@t.com"])
            .current_dir(path)
            .status()
            .unwrap();
        Command::new("git")
            .args(["config", "user.name", "t"])
            .current_dir(path)
            .status()
            .unwrap();
        fs::write(path.join("a.txt"), "hi").unwrap();
        let g = GitRepo::open(path).unwrap();
        let oid = g
            .commit_with_trailers(
                "test land",
                &[("Intent", "demo"), ("Agents", "test")],
                &["a.txt".into()],
            )
            .unwrap();
        assert!(!oid.is_empty());
        let msg = Command::new("git")
            .args(["log", "-1", "--format=%B"])
            .current_dir(path)
            .output()
            .unwrap();
        let body = String::from_utf8_lossy(&msg.stdout);
        assert!(body.contains("Intent: demo"));
    }
}
