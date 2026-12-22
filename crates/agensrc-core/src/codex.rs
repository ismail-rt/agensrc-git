//! Codex integration: a managed block in `AGENTS.md` and an MCP entry in the project-level
//! `.codex/config.toml`.
//!
//! Safety rules (enforced here, covered by tests):
//! - Only text between our begin/end markers is ever rewritten or removed. Everything else in
//!   `AGENTS.md` / `.codex/config.toml` is preserved byte for byte.
//! - Global Codex configuration (`~/.codex`, `$CODEX_HOME`) is **never written**. `status`/`doctor`
//!   only check, read-only, whether it mentions agensrc.
//! - An existing user-defined `[mcp_servers.agensrc]` is left alone.
//! - `dry_run` computes the same report without touching the disk.

use crate::{agensrc_dir, load_policy, POLICY_FILE};
use anyhow::{Context, Result};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

pub const BLOCK_VERSION: &str = "v1";
pub const MD_BEGIN: &str = "<!-- agensrc:codex:begin";
pub const MD_END: &str = "<!-- agensrc:codex:end -->";
pub const TOML_BEGIN: &str = "# agensrc:codex:begin";
pub const TOML_END: &str = "# agensrc:codex:end";

/// Text between the markers in `AGENTS.md`.
pub fn managed_block() -> String {
    format!(
        r#"{MD_BEGIN} {BLOCK_VERSION} -->
## agensrc (managed block)

This repository uses [agensrc](https://github.com/ismail-rt/agensrc-git) on top of git.
`agensrc codex remove` deletes this block; edit outside the markers.

1. **Navigate with the graph**: `agensrc map` when stale, then `agensrc ask search|entity|callers|callees|references|imports <name>` before repo-wide grep. `agensrc ask diagnostics` lists what the analysis could not parse (Swift/Kotlin are syntax-level).
2. **Claim before editing**: `agensrc begin --goal "…" --agent <id> --harness codex`, then `agensrc claim --agent <id> --intent <intent> --path <files>`. Leases are shared across every git worktree of this repo, so a parallel Codex worktree sees your claim. On conflict read `conflict.suggestion` (`--json`); serialize or pick disjoint paths. Do not `--force`.
3. **Own your worktree**: in a new linked worktree run `agensrc worktree register --bootstrap` (copies the policy) and `agensrc hooks install` if `agensrc worktree status` warns about hooks. `agensrc worktree conflicts` shows overlapping edits across worktrees.
4. **Project files are hot spots**: `*.xcodeproj/project.pbxproj`, `Package.resolved`, Gradle lockfiles and version catalogs are flagged as hot resources; keep their leases short and land them alone.
5. **Evidence is real or it is nothing**: `agensrc evidence xcode build|test|analyze` and `agensrc evidence gradle build|test|lint|connected-test` run the actual toolchain. Exit 0 is a verified pass; exit 1 a failure; exit 3 means *not verified* (toolchain missing, no tests ran, source changed). `agensrc evidence list --intent <id>` shows freshness: edits after a run make it stale.
6. **Check, then land**: `agensrc merge-check` (Swift/Kotlin `api_changes` list breaking vs risk), then `agensrc land --intent … --session …`. If `agensrc policy` shows `require_agensrc_land = true`, never run a bare `git commit`.
7. **If interrupted** (crash, closed terminal, context limit): `agensrc session recover` lists unfinished intents; `--resume <intent>` continues, `--abandon <intent>` releases leases. Working-tree files are never touched by recovery.
8. Keep leases alive on long tasks: `agensrc agents heartbeat --agent <id>`.

Verification honesty: a missing toolchain (Xcode, Gradle, Android SDK) or a skipped test is reported as `unavailable`/`skipped`, never as a pass.
{MD_END}
"#
    )
}

fn toml_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Text between the markers in `.codex/config.toml`.
pub fn managed_toml(mcp_command: &str) -> String {
    format!(
        r#"{TOML_BEGIN} {BLOCK_VERSION}
# Project-scoped MCP server for agensrc. Codex only loads project config for trusted projects.
[mcp_servers.agensrc]
command = "{}"
args = []
{TOML_END}
"#,
        toml_escape(mcp_command)
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct CodexAction {
    pub target: String,
    /// create | append | update | unchanged | remove | skip | init
    pub action: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CodexReport {
    pub dry_run: bool,
    pub actions: Vec<CodexAction>,
}

#[derive(Debug, Clone)]
pub struct CodexOptions {
    pub dry_run: bool,
    pub agents_md: bool,
    pub mcp_config: bool,
    pub mcp_command: String,
}

impl Default for CodexOptions {
    fn default() -> Self {
        Self {
            dry_run: false,
            agents_md: true,
            mcp_config: true,
            mcp_command: "agensrc-mcp".into(),
        }
    }
}

// ---------- pure text transforms ----------

#[derive(Debug, PartialEq, Eq)]
pub enum BlockState {
    Absent,
    /// Present; `current` tells whether the body equals what this binary would write.
    Present {
        current: bool,
    },
    /// begin without end (or end without begin): refuse to edit.
    Corrupt,
}

fn find_block<'a>(text: &'a str, begin: &str, end: &str) -> Option<(usize, usize, &'a str)> {
    let b = text.find(begin)?;
    let line_start = text[..b].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let e_rel = text[b..].find(end)?;
    let mut e = b + e_rel + end.len();
    if text[e..].starts_with('\n') {
        e += 1;
    }
    Some((line_start, e, &text[line_start..e]))
}

pub fn md_state(text: &str) -> BlockState {
    let has_b = text.contains(MD_BEGIN);
    let has_e = text.contains(MD_END);
    match (has_b, has_e) {
        (false, false) => BlockState::Absent,
        (true, true) => match find_block(text, MD_BEGIN, MD_END) {
            Some((_, _, body)) => BlockState::Present {
                current: body == managed_block(),
            },
            None => BlockState::Corrupt,
        },
        _ => BlockState::Corrupt,
    }
}

/// Insert or refresh the managed block. Returns (new text, action name).
pub fn upsert_md_block(existing: Option<&str>) -> Result<(String, &'static str)> {
    let block = managed_block();
    match existing {
        None => Ok((block, "create")),
        Some(text) => match md_state(text) {
            BlockState::Corrupt => {
                anyhow::bail!("unterminated agensrc block in AGENTS.md; fix it manually")
            }
            BlockState::Absent => {
                let mut out = text.to_string();
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&block);
                Ok((out, "append"))
            }
            BlockState::Present { current } => {
                if current {
                    return Ok((text.to_string(), "unchanged"));
                }
                let (s, e, _) = find_block(text, MD_BEGIN, MD_END).context("block vanished")?;
                let mut out = String::new();
                out.push_str(&text[..s]);
                out.push_str(&block);
                out.push_str(&text[e..]);
                Ok((out, "update"))
            }
        },
    }
}

/// Remove the managed block. Returns None when there was no block, else the remaining text.
pub fn strip_md_block(text: &str) -> Result<Option<String>> {
    match md_state(text) {
        BlockState::Absent => Ok(None),
        BlockState::Corrupt => {
            anyhow::bail!("unterminated agensrc block in AGENTS.md; fix it manually")
        }
        BlockState::Present { .. } => {
            let (s, e, _) = find_block(text, MD_BEGIN, MD_END).context("block vanished")?;
            let mut out = String::new();
            out.push_str(text[..s].trim_end_matches('\n'));
            let rest = &text[e..];
            if !out.is_empty() && !rest.trim().is_empty() {
                out.push_str("\n\n");
            } else if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(rest.trim_start_matches('\n'));
            Ok(Some(out))
        }
    }
}

pub fn toml_has_user_server(text: &str) -> bool {
    // a table header named agensrc outside our managed region
    let outside = match find_block(text, TOML_BEGIN, TOML_END) {
        Some((s, e, _)) => format!("{}{}", &text[..s], &text[e..]),
        None => text.to_string(),
    };
    outside.lines().any(|l| {
        let l = l.trim();
        l == "[mcp_servers.agensrc]" || l == "[mcp_servers.\"agensrc\"]"
    })
}

pub fn toml_state(text: &str) -> BlockState {
    toml_state_for(text, "agensrc-mcp")
}

pub fn toml_state_for(text: &str, mcp_command: &str) -> BlockState {
    match (text.contains(TOML_BEGIN), text.contains(TOML_END)) {
        (false, false) => BlockState::Absent,
        (true, true) => match find_block(text, TOML_BEGIN, TOML_END) {
            Some((_, _, body)) => {
                // `--mcp-command` may write a path other than `agensrc-mcp`. Status has no
                // flag for that command, so a managed block is current when it matches the
                // template for the command it already contains.
                let written = managed_mcp_command(body);
                let current = body == managed_toml(mcp_command)
                    || written
                        .as_deref()
                        .is_some_and(|cmd| body == managed_toml(cmd));
                BlockState::Present { current }
            }
            None => BlockState::Corrupt,
        },
        _ => BlockState::Corrupt,
    }
}

fn managed_mcp_command(body: &str) -> Option<String> {
    for line in body.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("command") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim();
        if rest.len() >= 2 && rest.starts_with('"') && rest.ends_with('"') {
            let inner = &rest[1..rest.len() - 1];
            return Some(inner.replace("\\\\", "\\").replace("\\\"", "\""));
        }
    }
    None
}

pub fn upsert_toml_block(existing: Option<&str>, cmd: &str) -> Result<(String, &'static str)> {
    let block = managed_toml(cmd);
    match existing {
        None => Ok((block, "create")),
        Some(text) => {
            if toml_state(text) == BlockState::Corrupt {
                anyhow::bail!("unterminated agensrc block in .codex/config.toml; fix it manually");
            }
            if let Some((s, e, body)) = find_block(text, TOML_BEGIN, TOML_END) {
                if body == block {
                    return Ok((text.to_string(), "unchanged"));
                }
                let mut out = String::new();
                out.push_str(&text[..s]);
                out.push_str(&block);
                out.push_str(&text[e..]);
                return Ok((out, "update"));
            }
            let mut out = text.to_string();
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&block);
            Ok((out, "append"))
        }
    }
}

pub fn strip_toml_block(text: &str) -> Result<Option<String>> {
    match toml_state(text) {
        BlockState::Absent => Ok(None),
        BlockState::Corrupt => anyhow::bail!("unterminated agensrc block in .codex/config.toml"),
        BlockState::Present { .. } => {
            let (s, e, _) = find_block(text, TOML_BEGIN, TOML_END).context("block vanished")?;
            let mut out = String::new();
            out.push_str(text[..s].trim_end_matches('\n'));
            let rest = &text[e..];
            if !out.is_empty() && !rest.trim().is_empty() {
                out.push_str("\n\n");
            } else if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(rest.trim_start_matches('\n'));
            Ok(Some(out))
        }
    }
}

// ---------- filesystem operations ----------

pub fn agents_md_path(repo: &Path) -> PathBuf {
    repo.join("AGENTS.md")
}

pub fn codex_config_path(repo: &Path) -> PathBuf {
    repo.join(".codex").join("config.toml")
}

fn read_opt(p: &Path) -> Result<Option<String>> {
    match fs::read_to_string(p) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", p.display())),
    }
}

pub fn setup(repo: &Path, opts: &CodexOptions) -> Result<CodexReport> {
    let mut actions = Vec::new();

    if opts.agents_md {
        let p = agents_md_path(repo);
        let existing = read_opt(&p)?;
        match upsert_md_block(existing.as_deref()) {
            Ok((text, action)) => {
                if action != "unchanged" && !opts.dry_run {
                    fs::write(&p, text)?;
                }
                actions.push(CodexAction {
                    target: "AGENTS.md".into(),
                    action: action.into(),
                    detail: match action {
                        "create" => "new file containing only the managed block".into(),
                        "append" => "existing content preserved; managed block appended".into(),
                        "update" => {
                            "managed block refreshed; content outside markers untouched".into()
                        }
                        _ => "managed block already current".into(),
                    },
                });
            }
            Err(e) => actions.push(CodexAction {
                target: "AGENTS.md".into(),
                action: "skip".into(),
                detail: e.to_string(),
            }),
        }
    }

    if opts.mcp_config {
        let p = codex_config_path(repo);
        let existing = read_opt(&p)?;
        if existing.as_deref().is_some_and(toml_has_user_server) {
            actions.push(CodexAction {
                target: ".codex/config.toml".into(),
                action: "skip".into(),
                detail: "[mcp_servers.agensrc] is already defined by you; left untouched".into(),
            });
        } else {
            match upsert_toml_block(existing.as_deref(), &opts.mcp_command) {
                Ok((text, action)) => {
                    if action != "unchanged" && !opts.dry_run {
                        fs::create_dir_all(p.parent().unwrap())?;
                        fs::write(&p, text)?;
                    }
                    actions.push(CodexAction {
                        target: ".codex/config.toml".into(),
                        action: action.into(),
                        detail: format!(
                            "project-scoped MCP server `{}` (global ~/.codex is never modified)",
                            opts.mcp_command
                        ),
                    });
                }
                Err(e) => actions.push(CodexAction {
                    target: ".codex/config.toml".into(),
                    action: "skip".into(),
                    detail: e.to_string(),
                }),
            }
        }
    }
    Ok(CodexReport {
        dry_run: opts.dry_run,
        actions,
    })
}

/// Remove everything `setup` added. Deletes a file only if it contains nothing else afterwards.
pub fn remove(repo: &Path, dry_run: bool) -> Result<CodexReport> {
    let mut actions = Vec::new();
    for (rel, p, md) in [
        ("AGENTS.md", agents_md_path(repo), true),
        (".codex/config.toml", codex_config_path(repo), false),
    ] {
        let Some(text) = read_opt(&p)? else {
            actions.push(CodexAction {
                target: rel.into(),
                action: "unchanged".into(),
                detail: "file does not exist".into(),
            });
            continue;
        };
        let stripped = if md {
            strip_md_block(&text)
        } else {
            strip_toml_block(&text)
        };
        match stripped {
            Ok(None) => actions.push(CodexAction {
                target: rel.into(),
                action: "unchanged".into(),
                detail: "no agensrc managed block".into(),
            }),
            Ok(Some(rest)) => {
                let empty = rest.trim().is_empty();
                if !dry_run {
                    if empty {
                        fs::remove_file(&p)?;
                        if !md {
                            // remove .codex/ only when we leave it empty
                            let _ = fs::remove_dir(p.parent().unwrap());
                        }
                    } else {
                        fs::write(&p, rest)?;
                    }
                }
                actions.push(CodexAction {
                    target: rel.into(),
                    action: "remove".into(),
                    detail: if empty {
                        "managed block removed; file was otherwise empty and was deleted".into()
                    } else {
                        "managed block removed; other content preserved".into()
                    },
                });
            }
            Err(e) => actions.push(CodexAction {
                target: rel.into(),
                action: "skip".into(),
                detail: e.to_string(),
            }),
        }
    }
    Ok(CodexReport { dry_run, actions })
}

// ---------- status / doctor ----------

#[derive(Debug, Clone, Serialize)]
pub struct CodexStatus {
    pub repo: String,
    pub initialized: bool,
    pub require_agensrc_land: bool,
    pub agents_md: String,
    pub project_config: String,
    pub global_config_path: Option<String>,
    /// `Some(true/false)` when the global file exists and was read (read-only); `None` otherwise.
    pub global_config_mentions_agensrc: Option<bool>,
    pub codex_binary: Option<String>,
    pub agensrc_binary: Option<String>,
    pub mcp_binary: Option<String>,
    pub node_binary: Option<String>,
    pub linked_worktree: bool,
    pub hooks_installed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorCheck {
    pub id: String,
    /// ok | warn | fail | info
    pub status: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub checks: Vec<DoctorCheck>,
}

pub fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(bin))
        .find(|p| p.is_file())
}

pub fn global_codex_config() -> Option<PathBuf> {
    if let Some(h) = std::env::var_os("CODEX_HOME") {
        return Some(PathBuf::from(h).join("config.toml"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex").join("config.toml"))
}

pub fn status(repo: &Path) -> Result<CodexStatus> {
    let initialized =
        agensrc_dir(repo).join(POLICY_FILE).exists() || agensrc_dir(repo).join("index.db").exists();
    let policy = load_policy(repo);
    let agents_md = match read_opt(&agents_md_path(repo))? {
        None => "missing".to_string(),
        Some(t) => match md_state(&t) {
            BlockState::Absent => "no_managed_block".into(),
            BlockState::Corrupt => "corrupt".into(),
            BlockState::Present { current: true } => "current".into(),
            BlockState::Present { current: false } => "outdated".into(),
        },
    };
    let project_config = match read_opt(&codex_config_path(repo))? {
        None => "missing".to_string(),
        Some(t) => {
            if toml_has_user_server(&t) {
                "user_defined".into()
            } else {
                match toml_state(&t) {
                    BlockState::Absent => "no_agensrc_server".into(),
                    BlockState::Corrupt => "corrupt".into(),
                    BlockState::Present { current: true } => "managed".into(),
                    BlockState::Present { current: false } => "outdated".into(),
                }
            }
        }
    };
    let global = global_codex_config();
    let mentions = global
        .as_ref()
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|t| t.contains("agensrc"));
    let git = crate::GitContext::discover(repo).ok();
    Ok(CodexStatus {
        repo: repo.to_string_lossy().into(),
        initialized,
        require_agensrc_land: initialized && policy.require_agensrc_land,
        agents_md,
        project_config,
        global_config_path: global.map(|p| p.to_string_lossy().into()),
        global_config_mentions_agensrc: mentions,
        codex_binary: which("codex").map(|p| p.to_string_lossy().into()),
        agensrc_binary: which("agensrc").map(|p| p.to_string_lossy().into()),
        mcp_binary: which("agensrc-mcp").map(|p| p.to_string_lossy().into()),
        node_binary: which("node").map(|p| p.to_string_lossy().into()),
        linked_worktree: git.map(|g| g.is_linked).unwrap_or(false),
        hooks_installed: agensrc_dir(repo).join("hooks").join("commit-msg").exists(),
    })
}

pub fn doctor(repo: &Path) -> Result<DoctorReport> {
    let s = status(repo)?;
    let mut checks = Vec::new();
    let mut add = |id: &str, status: &str, message: String, fix: Option<&str>| {
        checks.push(DoctorCheck {
            id: id.into(),
            status: status.into(),
            message,
            fix: fix.map(str::to_string),
        });
    };

    if crate::GitContext::discover(repo).is_ok() {
        add("git", "ok", "inside a git worktree".into(), None);
    } else {
        add(
            "git",
            "fail",
            "not a git repository".into(),
            Some("git init"),
        );
    }
    if s.initialized {
        add("init", "ok", "agensrc initialized".into(), None);
    } else {
        add(
            "init",
            "fail",
            "agensrc not initialized".into(),
            Some("agensrc init --codex"),
        );
    }
    match &s.agensrc_binary {
        Some(p) => add(
            "agensrc_binary",
            "ok",
            format!("agensrc on PATH: {p}"),
            None,
        ),
        None => add(
            "agensrc_binary",
            "warn",
            "`agensrc` is not on PATH (hooks and MCP need it or $AGENSRC_BIN)".into(),
            Some("cargo install --path crates/agensrc  # or set AGENSRC_BIN"),
        ),
    }
    match s.agents_md.as_str() {
        "current" => add(
            "agents_md",
            "ok",
            "AGENTS.md managed block is current".into(),
            None,
        ),
        "outdated" => add(
            "agents_md",
            "warn",
            "AGENTS.md managed block is from an older agensrc".into(),
            Some("agensrc codex setup"),
        ),
        "corrupt" => add(
            "agents_md",
            "fail",
            "AGENTS.md has an unterminated agensrc block".into(),
            Some("restore the `agensrc:codex:end` marker or delete the block by hand"),
        ),
        other => add(
            "agents_md",
            "warn",
            format!("AGENTS.md: {other}; Codex will not see the agensrc protocol"),
            Some("agensrc codex setup"),
        ),
    }
    match s.project_config.as_str() {
        "managed" | "user_defined" => add(
            "mcp_config",
            "ok",
            format!(".codex/config.toml: {}", s.project_config),
            None,
        ),
        "corrupt" => add(
            "mcp_config",
            "fail",
            ".codex/config.toml has an unterminated agensrc block".into(),
            Some("restore the `agensrc:codex:end` marker"),
        ),
        other => add(
            "mcp_config",
            "warn",
            format!(".codex/config.toml: {other}; MCP tools are not configured for this project"),
            Some("agensrc codex setup"),
        ),
    }
    if s.mcp_binary.is_some() {
        add("mcp_binary", "ok", "agensrc-mcp on PATH".into(), None);
    } else if s.node_binary.is_some() {
        add(
            "mcp_binary",
            "warn",
            "agensrc-mcp not on PATH (node is available)".into(),
            Some("cd mcp && npm install && npm link"),
        );
    } else {
        add(
            "mcp_binary",
            "warn",
            "neither agensrc-mcp nor node found; CLI use still works, MCP tools will not".into(),
            Some("install Node >= 18"),
        );
    }
    if s.require_agensrc_land && !s.hooks_installed {
        add(
            "hooks",
            "fail",
            "policy requires land but this worktree has no .agensrc/hooks (bare `git commit` is not blocked)".into(),
            Some("agensrc hooks install"),
        );
    } else if s.require_agensrc_land {
        add(
            "hooks",
            "ok",
            "commit-msg / pre-push hooks present".into(),
            None,
        );
    } else {
        add(
            "hooks",
            "info",
            "policy is soft (no land enforcement)".into(),
            None,
        );
    }
    if s.linked_worktree {
        add(
            "worktree",
            "info",
            "linked worktree: leases are shared via the git common dir".into(),
            Some("agensrc worktree register --bootstrap"),
        );
    }
    match (s.codex_binary.as_ref(), s.global_config_mentions_agensrc) {
        (None, _) => add(
            "codex_binary",
            "info",
            "`codex` CLI not found on PATH (not required for setup)".into(),
            None,
        ),
        (Some(p), m) => add(
            "codex_binary",
            "ok",
            format!(
                "codex found: {p}{}",
                match m {
                    Some(true) => "; global config mentions agensrc (read-only check)",
                    _ => "",
                }
            ),
            None,
        ),
    }
    let ok = !checks.iter().any(|c| c.status == "fail");
    Ok(DoctorReport { ok, checks })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn create_then_idempotent_then_remove_deletes_file() {
        let d = tempdir().unwrap();
        let o = CodexOptions::default();
        let r = setup(d.path(), &o).unwrap();
        assert_eq!(r.actions[0].action, "create");
        assert_eq!(r.actions[1].action, "create");
        let r = setup(d.path(), &o).unwrap();
        assert!(r.actions.iter().all(|a| a.action == "unchanged"));
        let r = remove(d.path(), false).unwrap();
        assert!(r.actions.iter().all(|a| a.action == "remove"));
        assert!(!agents_md_path(d.path()).exists());
        assert!(!codex_config_path(d.path()).exists());
        assert!(!d.path().join(".codex").exists());
    }

    #[test]
    fn existing_agents_md_is_preserved_byte_for_byte() {
        let d = tempdir().unwrap();
        let original = "# My rules\n\nDo not touch X.\n\n- keep tabs\t\n";
        fs::write(agents_md_path(d.path()), original).unwrap();
        let r = setup(d.path(), &CodexOptions::default()).unwrap();
        assert_eq!(r.actions[0].action, "append");
        let after = fs::read_to_string(agents_md_path(d.path())).unwrap();
        assert!(after.starts_with(original));
        assert!(after.contains(MD_BEGIN));
        remove(d.path(), false).unwrap();
        let back = fs::read_to_string(agents_md_path(d.path())).unwrap();
        assert_eq!(back.trim_end(), original.trim_end());
    }

    #[test]
    fn content_after_block_survives_update_and_remove() {
        let d = tempdir().unwrap();
        let stale = format!("top\n\n{MD_BEGIN} v0 -->\nold text\n{MD_END}\n\nbottom\n");
        fs::write(agents_md_path(d.path()), &stale).unwrap();
        assert_eq!(status(d.path()).unwrap().agents_md, "outdated");
        let r = setup(
            d.path(),
            &CodexOptions {
                mcp_config: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.actions[0].action, "update");
        let t = fs::read_to_string(agents_md_path(d.path())).unwrap();
        assert!(t.starts_with("top\n\n") && t.ends_with("\nbottom\n"));
        assert!(!t.contains("old text"));
        assert_eq!(status(d.path()).unwrap().agents_md, "current");
        remove(d.path(), false).unwrap();
        assert_eq!(
            fs::read_to_string(agents_md_path(d.path())).unwrap().trim(),
            "top\n\nbottom"
        );
    }

    #[test]
    fn dry_run_writes_nothing() {
        let d = tempdir().unwrap();
        let r = setup(
            d.path(),
            &CodexOptions {
                dry_run: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(r.dry_run && r.actions.len() == 2);
        assert!(!agents_md_path(d.path()).exists());
        assert!(!d.path().join(".codex").exists());
        setup(d.path(), &CodexOptions::default()).unwrap();
        let before = fs::read_to_string(agents_md_path(d.path())).unwrap();
        let r = remove(d.path(), true).unwrap();
        assert!(r.actions.iter().any(|a| a.action == "remove"));
        assert_eq!(
            fs::read_to_string(agents_md_path(d.path())).unwrap(),
            before
        );
    }

    #[test]
    fn user_defined_mcp_server_is_never_touched() {
        let d = tempdir().unwrap();
        fs::create_dir_all(d.path().join(".codex")).unwrap();
        let cfg = "model = \"x\"\n\n[mcp_servers.agensrc]\ncommand = \"/my/own\"\n";
        fs::write(codex_config_path(d.path()), cfg).unwrap();
        let r = setup(d.path(), &CodexOptions::default()).unwrap();
        assert_eq!(r.actions[1].action, "skip");
        assert_eq!(
            fs::read_to_string(codex_config_path(d.path())).unwrap(),
            cfg
        );
        remove(d.path(), false).unwrap();
        assert_eq!(
            fs::read_to_string(codex_config_path(d.path())).unwrap(),
            cfg
        );
        assert_eq!(status(d.path()).unwrap().project_config, "user_defined");
    }

    #[test]
    fn custom_mcp_command_is_reported_managed() {
        let d = tempdir().unwrap();
        setup(
            d.path(),
            &CodexOptions {
                mcp_command: "/opt/agensrc-mcp".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(status(d.path()).unwrap().project_config, "managed");
        let stale = managed_toml("/opt/agensrc-mcp").replace("args = []", "args = [\"--old\"]");
        fs::write(codex_config_path(d.path()), stale).unwrap();
        assert_eq!(status(d.path()).unwrap().project_config, "outdated");
    }

    #[test]
    fn appends_to_existing_codex_config_and_removes_cleanly() {
        let d = tempdir().unwrap();
        fs::create_dir_all(d.path().join(".codex")).unwrap();
        let cfg = "model = \"gpt\"\n\n[mcp_servers.other]\ncommand = \"o\"\n";
        fs::write(codex_config_path(d.path()), cfg).unwrap();
        setup(
            d.path(),
            &CodexOptions {
                agents_md: false,
                ..Default::default()
            },
        )
        .unwrap();
        let t = fs::read_to_string(codex_config_path(d.path())).unwrap();
        assert!(t.starts_with(cfg) && t.contains("[mcp_servers.agensrc]"));
        assert!(t.parse::<toml_like::Probe>().is_ok());
        remove(d.path(), false).unwrap();
        assert_eq!(
            fs::read_to_string(codex_config_path(d.path()))
                .unwrap()
                .trim_end(),
            cfg.trim_end()
        );
    }

    #[test]
    fn corrupt_blocks_are_reported_not_rewritten() {
        let d = tempdir().unwrap();
        let broken = format!("{MD_BEGIN} v1 -->\nno end marker\n");
        fs::write(agents_md_path(d.path()), &broken).unwrap();
        let r = setup(
            d.path(),
            &CodexOptions {
                mcp_config: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.actions[0].action, "skip");
        assert_eq!(
            fs::read_to_string(agents_md_path(d.path())).unwrap(),
            broken
        );
        assert_eq!(status(d.path()).unwrap().agents_md, "corrupt");
        let rep = doctor(d.path()).unwrap();
        assert!(!rep.ok);
    }

    #[test]
    fn setup_never_writes_global_codex_home() {
        let d = tempdir().unwrap();
        let home = tempdir().unwrap();
        std::env::set_var("CODEX_HOME", home.path());
        setup(d.path(), &CodexOptions::default()).unwrap();
        remove(d.path(), false).unwrap();
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
        std::env::remove_var("CODEX_HOME");
    }

    /// Minimal check that the result still looks like TOML tables/keys (no stray markers breaking it).
    mod toml_like {
        pub struct Probe;
        impl std::str::FromStr for Probe {
            type Err = String;
            fn from_str(s: &str) -> Result<Self, String> {
                for l in s.lines() {
                    let l = l.trim();
                    if l.is_empty() || l.starts_with('#') || l.starts_with('[') || l.contains('=') {
                        continue;
                    }
                    return Err(format!("unexpected line: {l}"));
                }
                Ok(Probe)
            }
        }
    }
}
