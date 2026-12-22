//! Worktree and agent views over the shared coordination store.
//!
//! Everything here is **single-machine** coordination: it reads the SQLite store in the git common
//! dir plus `git worktree list` / `git status`. It never edits, removes or resets files; the only
//! thing `cleanup` deletes is coordination rows.

use crate::{classify_resource, holder_status_with, path_overlaps, DEFAULT_HEARTBEAT_TIMEOUT_SECS};
use agensrc_core::{load_policy, AgentRecord, GitContext, Lease, LeaseMode, Store, WorktreeRecord};
use anyhow::{Context, Result};
use chrono::Utc;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeInfo {
    pub worktree_id: String,
    pub path: String,
    pub kind: String,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub current: bool,
    pub registered: bool,
    pub exists: bool,
    pub locked: bool,
    pub prunable: Option<String>,
    pub has_agensrc: bool,
    /// `off` | `hooks_installed` | `hooks_missing` | `not_initialized`
    pub enforcement: String,
    pub leases: usize,
    pub agents: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeConflict {
    /// `lease_overlap` (two worktrees hold overlapping exclusive leases),
    /// `dirty_overlap` (the same file is modified in two worktrees),
    /// `lease_vs_dirty` (a file is modified in one worktree while another holds an exclusive lease).
    pub kind: String,
    pub worktrees: Vec<String>,
    pub paths: Vec<String>,
    pub detail: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hot_resources: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeStatus {
    pub current: WorktreeInfo,
    pub coord_db: String,
    pub shared: bool,
    pub my_leases: Vec<Lease>,
    pub other_leases: Vec<Lease>,
    pub conflicts: Vec<WorktreeConflict>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentInfo {
    #[serde(flatten)]
    pub record: AgentRecord,
    pub worktree_path: Option<String>,
    pub leases: usize,
    /// active | stale | orphaned
    pub health: String,
    pub heartbeat_age_secs: i64,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct CleanupReport {
    pub dry_run: bool,
    pub expired_leases_removed: usize,
    pub worktrees_forgotten: Vec<String>,
    pub leases_released: Vec<String>,
    pub agents_removed: usize,
    /// Present but silent holders; released only with `include_stale`.
    pub stale_leases: Vec<String>,
    pub notes: Vec<String>,
}

fn ctx(store: &Store) -> Result<&GitContext> {
    store
        .git_context()
        .context("not inside a git worktree (git discovery failed)")
}

fn enforcement_of(path: &Path) -> (bool, String) {
    let dir = path.join(".agensrc");
    if !dir.join("policy.toml").exists() && !dir.join("index.db").exists() {
        return (false, "not_initialized".into());
    }
    let policy = load_policy(path);
    if !policy.block_bare_git_commit && !policy.require_agensrc_land {
        return (true, "off".into());
    }
    if dir.join("hooks").join("commit-msg").exists() {
        (true, "hooks_installed".into())
    } else {
        (true, "hooks_missing".into())
    }
}

fn record_for(c: &GitContext) -> WorktreeRecord {
    let now = Utc::now();
    WorktreeRecord {
        worktree_id: c.worktree_id(),
        path: c.worktree_root.to_string_lossy().into(),
        branch: c.branch(),
        head: c.head(),
        kind: if c.is_linked { "linked" } else { "main" }.into(),
        registered_at: now,
        last_seen: now,
    }
}

/// Record the current worktree (idempotent). With `bootstrap`, a linked worktree that has no
/// `.agensrc/policy.toml` yet inherits the main worktree's policy file (never overwrites).
pub fn register_current(store: &Store, bootstrap: bool) -> Result<(WorktreeRecord, Vec<String>)> {
    let c = ctx(store)?;
    let rec = record_for(c);
    store.upsert_worktree(&rec)?;
    let mut notes = Vec::new();
    if bootstrap && c.is_linked {
        let mine = c.worktree_root.join(".agensrc").join("policy.toml");
        if !mine.exists() {
            if let Ok(wts) = c.list_worktrees() {
                if let Some(main) = wts.first() {
                    let src = main.path.join(".agensrc").join("policy.toml");
                    if src.exists() {
                        std::fs::create_dir_all(c.worktree_root.join(".agensrc"))?;
                        std::fs::copy(&src, &mine)?;
                        notes.push(format!("copied policy from {}", src.display()));
                    }
                }
            }
        }
    }
    Ok((rec, notes))
}

pub fn list_worktrees(store: &Store) -> Result<Vec<WorktreeInfo>> {
    let c = ctx(store)?;
    let entries = c.list_worktrees()?;
    let records = store.list_worktree_records()?;
    let leases = store.active_leases()?;
    let agents = store.list_agents()?;
    let my_id = c.worktree_id();
    let mut out: Vec<WorktreeInfo> = Vec::new();
    let mut seen: Vec<String> = Vec::new();

    for (i, e) in entries.iter().enumerate() {
        let id = GitContext::worktree_id_for(&e.path);
        let exists = e.path.exists();
        let (has_agensrc, enforcement) = if exists {
            enforcement_of(&e.path)
        } else {
            (false, "not_initialized".into())
        };
        let registered = records
            .iter()
            .any(|r| r.worktree_id == id || Path::new(&r.path) == e.path);
        seen.push(id.clone());
        out.push(WorktreeInfo {
            leases: leases.iter().filter(|l| l.worktree_id == id).count(),
            agents: agents.iter().filter(|a| a.worktree_id == id).count(),
            worktree_id: id.clone(),
            path: e.path.to_string_lossy().into(),
            kind: if i == 0 { "main" } else { "linked" }.into(),
            branch: e.branch.clone(),
            head: e.head.clone(),
            current: id == my_id,
            registered,
            exists,
            locked: e.locked,
            prunable: e.prunable.clone(),
            has_agensrc,
            enforcement,
        });
    }
    // registered but no longer known to git
    for r in &records {
        if seen.contains(&r.worktree_id) {
            continue;
        }
        out.push(WorktreeInfo {
            worktree_id: r.worktree_id.clone(),
            path: r.path.clone(),
            kind: r.kind.clone(),
            branch: r.branch.clone(),
            head: r.head.clone(),
            current: false,
            registered: true,
            exists: Path::new(&r.path).exists(),
            locked: false,
            prunable: Some("registered in agensrc but unknown to `git worktree list`".into()),
            has_agensrc: false,
            enforcement: "not_initialized".into(),
            leases: leases
                .iter()
                .filter(|l| l.worktree_id == r.worktree_id)
                .count(),
            agents: agents
                .iter()
                .filter(|a| a.worktree_id == r.worktree_id)
                .count(),
        });
    }
    Ok(out)
}

/// Cross-worktree conflicts: overlapping exclusive leases and overlapping uncommitted edits.
pub fn worktree_conflicts(store: &Store) -> Result<Vec<WorktreeConflict>> {
    let wts: Vec<WorktreeInfo> = list_worktrees(store)?
        .into_iter()
        .filter(|w| w.exists)
        .collect();
    let leases = store.active_leases()?;
    let mut out = Vec::new();

    // lease vs lease across worktrees
    for (i, a) in leases.iter().enumerate() {
        for b in leases.iter().skip(i + 1) {
            if a.worktree_id == b.worktree_id {
                continue;
            }
            if a.mode == LeaseMode::SharedRead && b.mode == LeaseMode::SharedRead {
                continue;
            }
            let paths = overlapping(&a.paths, &b.paths);
            if !paths.is_empty() {
                out.push(WorktreeConflict {
                    kind: "lease_overlap".into(),
                    worktrees: vec![a.worktree_id.clone(), b.worktree_id.clone()],
                    detail: format!(
                        "leases {} ({}) and {} ({}) overlap",
                        short(&a.id),
                        a.agent_id,
                        short(&b.id),
                        b.agent_id
                    ),
                    hot_resources: hot(&paths),
                    paths,
                });
            }
        }
    }

    // dirty files per worktree
    let mut dirty: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for w in &wts {
        if let Ok(p) = GitContext::changed_paths(Path::new(&w.path)) {
            dirty.insert(w.worktree_id.clone(), p);
        }
    }
    let ids: Vec<&String> = dirty.keys().collect();
    for (i, a) in ids.iter().enumerate() {
        for b in ids.iter().skip(i + 1) {
            let pa = &dirty[*a];
            let pb = &dirty[*b];
            let paths: Vec<String> = pa.iter().filter(|p| pb.contains(p)).cloned().collect();
            if !paths.is_empty() {
                out.push(WorktreeConflict {
                    kind: "dirty_overlap".into(),
                    worktrees: vec![(*a).clone(), (*b).clone()],
                    detail:
                        "the same files are modified in both worktrees (not necessarily leased)"
                            .into(),
                    hot_resources: hot(&paths),
                    paths,
                });
            }
        }
    }
    // dirty in one worktree, exclusively leased by another
    for (wid, paths) in &dirty {
        for l in &leases {
            if l.worktree_id == *wid || l.mode != LeaseMode::ExclusiveWrite {
                continue;
            }
            let hit: Vec<String> = paths
                .iter()
                .filter(|p| l.paths.iter().any(|lp| path_overlaps(lp, p)))
                .cloned()
                .collect();
            if !hit.is_empty() {
                out.push(WorktreeConflict {
                    kind: "lease_vs_dirty".into(),
                    worktrees: vec![wid.clone(), l.worktree_id.clone()],
                    detail: format!(
                        "worktree {wid} edits files leased by {} ({}) in {}",
                        l.agent_id,
                        short(&l.id),
                        l.worktree_id
                    ),
                    hot_resources: hot(&hit),
                    paths: hit,
                });
            }
        }
    }
    Ok(out)
}

pub fn worktree_status(store: &Store) -> Result<WorktreeStatus> {
    let c = ctx(store)?;
    register_current(store, false)?;
    let me = c.worktree_id();
    let all = list_worktrees(store)?;
    let current = all
        .into_iter()
        .find(|w| w.current)
        .context("current worktree missing from listing")?;
    let leases = store.active_leases()?;
    let (mine, others): (Vec<_>, Vec<_>) = leases
        .into_iter()
        .partition(|l| l.worktree_id == me || l.worktree_id.is_empty());
    let cs: Vec<WorktreeConflict> = worktree_conflicts(store)?
        .into_iter()
        .filter(|x| x.worktrees.contains(&me))
        .collect();
    let mut warnings = Vec::new();
    if current.enforcement == "hooks_missing" {
        warnings.push(
            "policy requires land but this worktree has no .agensrc/hooks: run `agensrc hooks install` (core.hooksPath is relative, so each worktree needs its own hooks dir)".into(),
        );
    }
    if current.kind == "linked" && !current.has_agensrc {
        warnings.push(
            "linked worktree has no .agensrc policy: run `agensrc worktree register --bootstrap`"
                .into(),
        );
    }
    Ok(WorktreeStatus {
        shared: c.is_linked || all_linked_exist(store),
        coord_db: store.coord_db_path().to_string_lossy().into(),
        current,
        my_leases: mine,
        other_leases: others,
        conflicts: cs,
        warnings,
    })
}

fn all_linked_exist(store: &Store) -> bool {
    store
        .git_context()
        .and_then(|c| c.list_worktrees().ok())
        .map(|w| w.len() > 1)
        .unwrap_or(false)
}

pub fn agents(store: &Store, timeout_secs: u64) -> Result<Vec<AgentInfo>> {
    let records = store.list_worktree_records()?;
    let leases = store.active_leases()?;
    let now = Utc::now();
    let mut out = Vec::new();
    for a in store.list_agents()? {
        let wt = records.iter().find(|r| r.worktree_id == a.worktree_id);
        let age = (now - a.last_heartbeat).num_seconds();
        let orphaned = wt.map(|r| !Path::new(&r.path).exists()).unwrap_or(false);
        let health = if a.status == "ended" {
            "ended"
        } else if orphaned {
            "orphaned"
        } else if age > timeout_secs as i64 {
            "stale"
        } else {
            "active"
        };
        out.push(AgentInfo {
            leases: leases
                .iter()
                .filter(|l| l.agent_id == a.agent_id && l.worktree_id == a.worktree_id)
                .count(),
            worktree_path: wt.map(|r| r.path.clone()),
            health: health.into(),
            heartbeat_age_secs: age,
            record: a,
        });
    }
    Ok(out)
}

/// Remove dead coordination state. Dry run unless `apply`.
///
/// Removes: expired leases; registry/agent/lease rows of worktrees whose directory is gone.
/// With `include_stale`, also leases whose holder stopped heart-beating. Never touches files and
/// never runs `git worktree remove|prune`.
pub fn cleanup(store: &Store, apply: bool, include_stale: bool) -> Result<CleanupReport> {
    let mut rep = CleanupReport {
        dry_run: !apply,
        ..Default::default()
    };
    let timeout = match load_policy(&store.repo).heartbeat_timeout_secs {
        0 => DEFAULT_HEARTBEAT_TIMEOUT_SECS,
        n => n,
    };
    let now = Utc::now();
    let records = store.list_worktree_records()?;

    let missing: Vec<&WorktreeRecord> = records
        .iter()
        .filter(|r| !Path::new(&r.path).exists())
        .collect();
    for r in &missing {
        rep.worktrees_forgotten.push(r.worktree_id.clone());
        rep.notes.push(format!(
            "worktree {} ({}) no longer exists",
            r.worktree_id, r.path
        ));
    }

    let leases = store.active_leases()?;
    for l in &leases {
        let st = holder_status_with(l, now, timeout, &records);
        match st {
            "orphaned" => rep.leases_released.push(l.id.clone()),
            "stale" => {
                if include_stale {
                    rep.leases_released.push(l.id.clone());
                } else {
                    rep.stale_leases.push(l.id.clone());
                }
            }
            _ => {}
        }
    }
    rep.agents_removed = store
        .list_agents()?
        .iter()
        .filter(|a| missing.iter().any(|r| r.worktree_id == a.worktree_id))
        .count();

    if apply {
        rep.expired_leases_removed = store.purge_expired_leases()?;
        for r in &missing {
            store.forget_worktree(&r.worktree_id)?;
        }
        for id in &rep.leases_released {
            store.delete_lease(id)?;
        }
    } else {
        // dry run: count what a purge would remove without deleting
        rep.expired_leases_removed = store.count_expired_leases()?;
    }
    if !rep.stale_leases.is_empty() {
        rep.notes.push(format!(
            "{} stale lease(s) kept (holder present but silent); rerun with --include-stale to release",
            rep.stale_leases.len()
        ));
    }
    Ok(rep)
}

fn overlapping(a: &[String], b: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for x in a {
        for y in b {
            if path_overlaps(x, y) && !out.contains(x) {
                out.push(x.clone());
            }
        }
    }
    out
}

fn hot(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter_map(|p| classify_resource(p).map(|k| format!("{p} ({k})")))
        .collect()
}

fn short(id: &str) -> &str {
    &id[..8.min(id.len())]
}
