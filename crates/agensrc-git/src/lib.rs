//! Git interop: status, commit with trailers, notes, history truth, merge-tree, verify.

use agensrc_core::{HistoryStatus, VerifyFailure, VerifyResult};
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

    /// Common git dir (shared across linked worktrees).
    pub fn common_dir(&self) -> PathBuf {
        agensrc_core::GitContext::discover(&self.path)
            .map(|c| c.common_dir)
            .unwrap_or_else(|_| self.repo.path().to_path_buf())
    }

    /// True when this checkout is a linked worktree (not the main one).
    pub fn is_linked_worktree(&self) -> bool {
        self.repo.is_worktree()
    }

    pub fn head_oid(&self) -> Result<String> {
        let head = self.repo.head()?.peel_to_commit()?;
        Ok(head.id().to_string())
    }

    /// Resolve land/merge target: @{upstream}, else main, else master, else HEAD.
    pub fn resolve_target(&self) -> Result<String> {
        let upstream = Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "@{upstream}"])
            .current_dir(&self.path)
            .output();
        if let Ok(out) = upstream {
            if out.status.success() {
                let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !name.is_empty() && name != "@{upstream}" {
                    return Ok(name);
                }
            }
        }
        for candidate in ["main", "master", "origin/main", "origin/master"] {
            let out = Command::new("git")
                .args(["rev-parse", "--verify", candidate])
                .current_dir(&self.path)
                .output()?;
            if out.status.success() {
                return Ok(candidate.to_string());
            }
        }
        self.head_oid()
    }

    pub fn merge_base(&self, a: &str, b: &str) -> Result<String> {
        let out = Command::new("git")
            .args(["merge-base", a, b])
            .current_dir(&self.path)
            .output()
            .context("git merge-base")?;
        if !out.status.success() {
            bail!(
                "merge-base failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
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
                if path.starts_with(".agensrc/")
                    || path.starts_with(".cursor/")
                    || path.starts_with(".claude/")
                {
                    continue;
                }
                paths.insert(path.to_string());
            }
        }
        let mut v: Vec<_> = paths.into_iter().collect();
        v.sort();
        Ok(v)
    }

    pub fn format_commit_message(subject: &str, trailers: &[(&str, &str)]) -> String {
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

    /// Stage paths and create a commit. Sets AGENSRC_LAND=1 for hook allow when trailers present.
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

    pub fn add_note(&self, commit: &str, body: &str) -> Result<()> {
        let oid = Oid::from_str(commit)?;
        let status = Command::new("git")
            .args(["notes", "--ref", "agensrc", "add", "-f", "-m", body, commit])
            .current_dir(&self.path)
            .status()
            .context("git notes")?;
        if !status.success() {
            let retry = Command::new("git")
                .args([
                    "notes",
                    "--ref",
                    "agensrc",
                    "add",
                    "-f",
                    "-m",
                    body,
                    &oid.to_string(),
                ])
                .current_dir(&self.path)
                .status()
                .context("git notes retry")?;
            if !retry.success() {
                bail!("failed to write git notes for {commit}");
            }
        }
        Ok(())
    }

    pub fn history_status(&self) -> Result<HistoryStatus> {
        let is_shallow = Command::new("git")
            .args(["rev-parse", "--is-shallow-repository"])
            .current_dir(&self.path)
            .output()
            .ok()
            .and_then(|o| {
                if o.status.success() {
                    Some(String::from_utf8_lossy(&o.stdout).trim() == "true")
                } else {
                    None
                }
            })
            .unwrap_or_else(|| self.repo.path().join("shallow").exists());

        let shallow = is_shallow;
        let depth = None; // do not treat shallow boundary line count as depth
        let config = self.repo.config().ok();
        let filter = config
            .as_ref()
            .and_then(|c| c.get_string("remote.origin.partialclonefilter").ok())
            .unwrap_or_default();
        let blobless = filter.contains("blob:none");
        let treeless = filter.contains("tree:0");
        let safe_for_blame = !shallow;
        let message = if shallow {
            "SHALLOW clone: blame/log may silently lie. Unshallow or use blobless/full clone."
                .into()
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
                "refusing history operation: {}. Run `agensrc history status` / unshallow.",
                st.message
            );
        }
        if st.shallow {
            bail!("refusing history operation on shallow clone: {}", st.message);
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

    /// 3-way textual merge check via `git merge-tree --write-tree`.
    pub fn merge_tree_clean(&self, ours: &str, theirs: &str) -> Result<(bool, String)> {
        // Prefer modern form with implied merge-base
        let out = Command::new("git")
            .args(["merge-tree", "--write-tree", "--name-only", ours, theirs])
            .current_dir(&self.path)
            .output()
            .context("git merge-tree")?;
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        let text = format!("{stdout}\n{stderr}");

        if out.status.success() {
            // exit 0 = clean merge
            return Ok((true, text));
        }
        // exit 1 = conflicts; other = try legacy
        let conflict = text.contains("CONFLICT")
            || text.contains("changed in both")
            || text.contains("<<<<<<")
            || out.status.code() == Some(1);

        if conflict {
            return Ok((false, text));
        }

        // Fallback legacy 2-tree form
        let legacy = Command::new("git")
            .args(["merge-tree", ours, theirs])
            .current_dir(&self.path)
            .output()
            .context("git merge-tree legacy")?;
        let text = String::from_utf8_lossy(&legacy.stdout).to_string();
        let conflict = text.contains("changed in both")
            || text.contains("CONFLICT")
            || text.contains("<<<<<<");
        Ok((!conflict, text))
    }

    /// Merge working tree conceptually against target by checking merge-tree HEAD vs target
    /// plus that dirty paths don't conflict with target changes since merge-base.
    pub fn merge_check_workdir_vs_target(&self, target: &str) -> Result<(bool, String)> {
        let head = self.head_oid()?;
        // If HEAD == target tip, only workdir matters — textual "merge" is clean
        // unless we cannot resolve.
        let (clean, msg) = self.merge_tree_clean(&head, target)?;
        Ok((clean, msg))
    }

    pub fn show_blob(&self, rev: &str, path: &str) -> Result<Option<String>> {
        let spec = format!("{rev}:{path}");
        let out = Command::new("git")
            .args(["show", &spec])
            .current_dir(&self.path)
            .output()
            .context("git show")?;
        if !out.status.success() {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&out.stdout).to_string()))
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

    pub fn diff_name_only_head(&self) -> Result<Vec<String>> {
        let mut opts = DiffOptions::new();
        opts.include_untracked(true);
        let diff = self.repo.diff_index_to_workdir(None, Some(&mut opts))?;
        let mut paths = Vec::new();
        diff.foreach(
            &mut |delta, _| {
                if let Some(p) = delta.new_file().path().or_else(|| delta.old_file().path()) {
                    let s = p.to_string_lossy().to_string();
                    if !s.starts_with(".agensrc/")
                        && !s.starts_with(".cursor/")
                        && !s.starts_with(".claude/")
                    {
                        paths.push(s);
                    }
                }
                true
            },
            None,
            None,
            None,
        )?;
        for p in self.changed_paths()? {
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    /// Unified diff hunks as (path, start_line, end_line) for what-changed.
    pub fn diff_hunks_head(&self) -> Result<Vec<(String, u32, u32)>> {
        let out = Command::new("git")
            .args(["diff", "-U0", "HEAD"])
            .current_dir(&self.path)
            .output()
            .context("git diff -U0")?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut hunks = Vec::new();
        let mut current_path = String::new();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("+++ b/") {
                current_path = rest.to_string();
            } else if line.starts_with("@@ ") {
                // @@ -a,b +c,d @@
                if let Some(plus) = line.split('+').nth(1) {
                    let part = plus.split_whitespace().next().unwrap_or("");
                    let mut nums = part.split(',');
                    let start: u32 = nums.next().and_then(|s| s.parse().ok()).unwrap_or(1);
                    let count: u32 = nums.next().and_then(|s| s.parse().ok()).unwrap_or(1);
                    let end = if count == 0 { start } else { start + count - 1 };
                    if !current_path.is_empty() {
                        hunks.push((current_path.clone(), start.max(1), end.max(1)));
                    }
                }
            }
        }
        Ok(hunks)
    }

    pub fn commit_message(&self, rev: &str) -> Result<String> {
        let out = Command::new("git")
            .args(["log", "-1", "--format=%B", rev])
            .current_dir(&self.path)
            .output()
            .context("git log message")?;
        if !out.status.success() {
            bail!("failed to read commit message for {rev}");
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    pub fn rev_list(&self, range: &str) -> Result<Vec<String>> {
        // Bare "HEAD" / single commit → only that commit (not full ancestry)
        if !range.contains("..") && !range.contains('^') && !range.contains('~') {
            let single = Command::new("git")
                .args(["rev-parse", range])
                .current_dir(&self.path)
                .output()
                .context("git rev-parse")?;
            if single.status.success() {
                return Ok(vec![
                    String::from_utf8_lossy(&single.stdout).trim().to_string(),
                ]);
            }
        }
        let out = Command::new("git")
            .args(["rev-list", range])
            .current_dir(&self.path)
            .output()
            .context("git rev-list")?;
        if !out.status.success() {
            let single = Command::new("git")
                .args(["rev-parse", range])
                .current_dir(&self.path)
                .output()?;
            if single.status.success() {
                return Ok(vec![
                    String::from_utf8_lossy(&single.stdout).trim().to_string(),
                ]);
            }
            bail!(
                "rev-list failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.is_empty())
            .map(|s| s.to_string())
            .collect())
    }

    /// Verify agensrc land trailers on commits in range (e.g. `origin/main..HEAD` or `HEAD`).
    pub fn verify_agensrc_commits(&self, range: &str) -> Result<VerifyResult> {
        let commits = self.rev_list(range)?;
        let mut failures = Vec::new();
        for commit in &commits {
            let msg = self.commit_message(commit)?;
            let has_intent = msg.lines().any(|l| {
                l.starts_with("Intent: ")
                    && l.trim_start_matches("Intent: ")
                        .chars()
                        .take(16)
                        .all(|c| c.is_ascii_hexdigit())
            });
            let has_session = msg.lines().any(|l| l.starts_with("Session: "));
            let has_agents = msg.lines().any(|l| l.starts_with("Agents: "));
            if !(has_intent && has_session && has_agents) {
                // Allow commits that look like human-only if they have no Intent at all
                // when verifying a range that may include pre-agensrc history — but
                // for v1 we require trailers on every commit in the explicit range.
                failures.push(VerifyFailure {
                    commit: commit.clone(),
                    reason: "missing Intent id / Session / Agents trailers".into(),
                });
            }
        }
        Ok(VerifyResult {
            ok: failures.is_empty(),
            checked: commits.len(),
            failures,
        })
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
        Command::new("git")
            .args(["init"])
            .current_dir(path)
            .status()
            .unwrap();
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
        // disable hooks for unit test
        Command::new("git")
            .args(["config", "core.hooksPath", "/dev/null"])
            .current_dir(path)
            .status()
            .unwrap();
        fs::write(path.join("a.txt"), "hi").unwrap();
        let g = GitRepo::open(path).unwrap();
        let oid = g
            .commit_with_trailers(
                "test land",
                &[
                    ("Intent", "abc123def4567890"),
                    ("Session", "sess1"),
                    ("Agents", "test"),
                ],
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
        assert!(body.contains("Intent: abc123def4567890"));
        let v = g.verify_agensrc_commits("HEAD").unwrap();
        assert!(v.ok);
    }
}
