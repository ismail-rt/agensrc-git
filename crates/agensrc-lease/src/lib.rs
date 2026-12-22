//! Path/symbol leases and multi-agent claim / serialize / commute.
//!
//! Leases live in the shared coordination store (`agensrc_core::Store::coord_tx`), so agents in
//! different git worktrees of the same repository on one machine see each other. Claiming is a
//! single `BEGIN IMMEDIATE` transaction: concurrent claimers cannot both win an overlapping lease.

mod coordination;

pub use coordination::*;

use agensrc_core::{content_id, AgentRecord, Lease, LeaseMode, Store};
use anyhow::{bail, Result};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;

pub const DEFAULT_HEARTBEAT_TIMEOUT_SECS: u64 = 900;

#[derive(Debug, Clone, Serialize)]
pub struct ClaimResult {
    pub lease: Lease,
    pub status: String,
    /// Stale/orphaned leases released because `reclaim_stale` was requested.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reclaimed: Vec<String>,
    /// Non-blocking notes (hot merge-conflict resources, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SerializeResult {
    pub can_proceed: bool,
    pub wait_for: Option<String>,
    pub conflict: Option<LeaseConflict>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HotResource {
    pub path: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LeaseConflict {
    pub other_lease_id: String,
    pub other_agent_id: String,
    pub other_intent_id: String,
    pub overlapping_paths: Vec<String>,
    pub overlapping_symbols: Vec<String>,
    #[serde(default)]
    pub other_worktree_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_branch: Option<String>,
    pub other_mode: String,
    pub other_expires_at: DateTime<Utc>,
    /// active | stale | orphaned (see [`holder_status`])
    pub holder_status: String,
    /// Overlapping files that are poor merge candidates (project files, lockfiles, generated files).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hot_resources: Vec<HotResource>,
    pub suggestion: String,
}

/// Error carrying the structured conflict so callers can `downcast_ref` and print JSON.
#[derive(Debug, Clone)]
pub struct LeaseConflictError {
    pub conflict: LeaseConflict,
    pub serialize: bool,
}

impl std::fmt::Display for LeaseConflictError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let c = &self.conflict;
        if self.serialize {
            write!(
                f,
                "serialize: wait_for={} agent={}",
                c.other_lease_id, c.other_agent_id
            )
        } else {
            write!(
                f,
                "lease conflict with agent {} intent {} lease {}: paths {:?} symbols {:?} (holder {}, worktree {})",
                c.other_agent_id,
                c.other_intent_id,
                c.other_lease_id,
                c.overlapping_paths,
                c.overlapping_symbols,
                c.holder_status,
                c.other_worktree_path.as_deref().unwrap_or(&c.other_worktree_id),
            )
        }
    }
}

impl std::error::Error for LeaseConflictError {}

#[derive(Debug, Clone, Serialize)]
pub struct CommuteResult {
    pub commute: bool,
    pub overlapping_paths: Vec<String>,
    pub overlapping_symbols: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub enum WaitPolicy {
    Fail,
    Serialize,
}

/// Full claim request. [`LeaseService::claim`] is the backward-compatible shorthand.
#[derive(Debug, Clone)]
pub struct ClaimRequest {
    pub agent_id: String,
    pub intent_id: String,
    pub paths: Vec<String>,
    pub symbols: Vec<String>,
    pub ttl_secs: u64,
    pub wait_policy: WaitPolicy,
    pub mode: LeaseMode,
    /// Override the inferred resource kind (`path`, `symbol`, `schema`, `feature`, ...).
    pub resource_kind: Option<String>,
    /// Release conflicting leases first, but only if **all** of them are stale or orphaned.
    pub reclaim_stale: bool,
    pub heartbeat_timeout_secs: u64,
}

impl ClaimRequest {
    pub fn new(agent: &str, intent: &str, paths: Vec<String>, symbols: Vec<String>) -> Self {
        Self {
            agent_id: agent.into(),
            intent_id: intent.into(),
            paths,
            symbols,
            ttl_secs: 3600,
            wait_policy: WaitPolicy::Fail,
            mode: LeaseMode::ExclusiveWrite,
            resource_kind: None,
            reclaim_stale: false,
            heartbeat_timeout_secs: DEFAULT_HEARTBEAT_TIMEOUT_SECS,
        }
    }
}

pub struct LeaseService;

impl LeaseService {
    pub fn claim(
        store: &Store,
        agent_id: &str,
        intent_id: &str,
        paths: Vec<String>,
        symbols: Vec<String>,
        ttl_secs: u64,
        wait_policy: WaitPolicy,
    ) -> Result<ClaimResult> {
        let mut req = ClaimRequest::new(agent_id, intent_id, paths, symbols);
        req.ttl_secs = ttl_secs;
        req.wait_policy = wait_policy;
        Self::claim_with(store, req)
    }

    pub fn claim_with(store: &Store, req: ClaimRequest) -> Result<ClaimResult> {
        if req.paths.is_empty() && req.symbols.is_empty() {
            bail!("claim needs at least one --path or --symbol");
        }
        let wt = store.worktree_id();
        let branch = store.git_context().and_then(|g| g.branch());
        // make sure this worktree is in the registry so holders can be judged (orphaned/stale)
        let _ = register_current(store, false);
        let records = store.list_worktree_records()?;
        let goal = store.get_intent(&req.intent_id).ok().flatten().map(|i| i.goal);
        let now = Utc::now();

        let resource_kind = req.resource_kind.clone().unwrap_or_else(|| {
            infer_resource_kind(&req.paths, &req.symbols)
        });
        let mut warnings = Vec::new();
        for p in &req.paths {
            if let Some(kind) = classify_resource(p) {
                if req.mode == LeaseMode::ExclusiveWrite {
                    warnings.push(format!(
                        "{p} is a {kind} file: merges of it are rarely mechanical, keep the lease short"
                    ));
                }
            }
        }

        let result = store.coord_tx(|tx| {
            let active = tx.active_leases()?;
            let blockers: Vec<&Lease> = active
                .iter()
                .filter(|o| blocks(&wt, &req.agent_id, req.mode, &req.paths, &req.symbols, o))
                .collect();

            let mut reclaimed = Vec::new();
            if !blockers.is_empty() {
                let statuses: Vec<&'static str> = blockers
                    .iter()
                    .map(|l| {
                        holder_status_with(l, now, req.heartbeat_timeout_secs, &records)
                    })
                    .collect();
                if req.reclaim_stale && statuses.iter().all(|s| *s != "active") {
                    for l in &blockers {
                        tx.delete_lease(&l.id)?;
                        reclaimed.push(l.id.clone());
                    }
                } else {
                    let other = blockers[0];
                    let c = build_conflict(
                        &req.paths,
                        &req.symbols,
                        other,
                        statuses[0],
                        &records,
                    );
                    return Err(anyhow::Error::new(LeaseConflictError {
                        conflict: c,
                        serialize: matches!(req.wait_policy, WaitPolicy::Serialize),
                    }));
                }
            }

            let mut lease = Lease {
                id: String::new(),
                agent_id: req.agent_id.clone(),
                intent_id: req.intent_id.clone(),
                paths: req.paths.clone(),
                symbols: req.symbols.clone(),
                created_at: now,
                expires_at: now + Duration::seconds(req.ttl_secs as i64),
                worktree_id: wt.clone(),
                mode: req.mode,
                resource_kind: resource_kind.clone(),
                heartbeat_at: Some(now),
                branch: branch.clone(),
            };
            lease.id = content_id(
                format!(
                    "{}:{}:{}:{:?}:{}",
                    lease.agent_id,
                    lease.intent_id,
                    lease.worktree_id,
                    lease.paths,
                    now.timestamp_nanos_opt().unwrap_or(0)
                )
                .as_bytes(),
            );
            tx.put_lease(&lease)?;
            tx.upsert_agent(&AgentRecord {
                agent_id: req.agent_id.clone(),
                worktree_id: wt.clone(),
                intent_id: Some(req.intent_id.clone()),
                goal: goal.clone(),
                pid: Some(std::process::id()),
                host: None,
                started_at: now,
                last_heartbeat: now,
                status: "active".into(),
            })?;
            Ok((lease, reclaimed))
        });

        match result {
            Ok((lease, reclaimed)) => Ok(ClaimResult {
                lease,
                status: if reclaimed.is_empty() {
                    "acquired".into()
                } else {
                    "acquired_after_reclaim".into()
                },
                reclaimed,
                warnings,
            }),
            Err(e) => Err(e),
        }
    }

    pub fn release(store: &Store, lease_id: &str) -> Result<()> {
        store.delete_lease(lease_id)?;
        Ok(())
    }

    /// Release the leases that belong to an intent **in this worktree**.
    pub fn release_for_intent(store: &Store, intent_id: &str) -> Result<usize> {
        let wt = store.worktree_id();
        let mut n = 0;
        for l in store.active_leases()? {
            if l.intent_id == intent_id && (l.worktree_id.is_empty() || l.worktree_id == wt) {
                store.delete_lease(&l.id)?;
                n += 1;
            }
        }
        Ok(n)
    }

    pub fn serialize_check(
        store: &Store,
        agent_id: &str,
        paths: &[String],
        symbols: &[String],
    ) -> Result<SerializeResult> {
        let wt = store.worktree_id();
        let records = store.list_worktree_records()?;
        let now = Utc::now();
        for other in store.active_leases()? {
            if blocks(&wt, agent_id, LeaseMode::ExclusiveWrite, paths, symbols, &other) {
                let status = holder_status_with(&other, now, DEFAULT_HEARTBEAT_TIMEOUT_SECS, &records);
                let c = build_conflict(paths, symbols, &other, status, &records);
                return Ok(SerializeResult {
                    can_proceed: false,
                    wait_for: Some(c.other_lease_id.clone()),
                    conflict: Some(c),
                });
            }
        }
        Ok(SerializeResult {
            can_proceed: true,
            wait_for: None,
            conflict: None,
        })
    }

    pub fn commute_check(
        paths_a: &[String],
        symbols_a: &[String],
        paths_b: &[String],
        symbols_b: &[String],
    ) -> CommuteResult {
        let overlapping_paths = overlap(paths_a, paths_b);
        let overlapping_symbols = overlap(symbols_a, symbols_b);
        CommuteResult {
            commute: overlapping_paths.is_empty() && overlapping_symbols.is_empty(),
            overlapping_paths,
            overlapping_symbols,
        }
    }

    /// Commute check expanded through graph reachability.
    pub fn commute_check_expanded(
        paths_a: &[String],
        symbols_a: &[String],
        paths_b: &[String],
        symbols_b: &[String],
        expanded_a: &[String],
        expanded_b: &[String],
    ) -> CommuteResult {
        let mut pa = paths_a.to_vec();
        pa.extend(expanded_a.iter().cloned());
        let mut pb = paths_b.to_vec();
        pb.extend(expanded_b.iter().cloned());
        Self::commute_check(&pa, symbols_a, &pb, symbols_b)
    }

    pub fn path_covered_by_leases(path: &str, leases: &[&Lease]) -> bool {
        leases.iter().any(|l| {
            l.mode == LeaseMode::ExclusiveWrite
                && l.paths
                    .iter()
                    .any(|lp| path_overlaps(lp, path) || path_overlaps(path, lp))
        })
    }

    pub fn list(store: &Store) -> Result<Vec<Lease>> {
        store.active_leases()
    }
}

/// Does `other` block a new lease for (`agent`, `wt`, `mode`, paths, symbols)?
fn blocks(
    wt: &str,
    agent: &str,
    mode: LeaseMode,
    paths: &[String],
    symbols: &[String],
    other: &Lease,
) -> bool {
    // The same agent in the same worktree never conflicts with itself.
    // Legacy leases (empty worktree_id) are treated as belonging to the current worktree.
    let same_wt = other.worktree_id.is_empty() || other.worktree_id == wt;
    if other.agent_id == agent && same_wt {
        return false;
    }
    if mode == LeaseMode::SharedRead && other.mode == LeaseMode::SharedRead {
        return false;
    }
    !overlap(paths, &other.paths).is_empty() || !overlap(symbols, &other.symbols).is_empty()
}

fn build_conflict(
    paths: &[String],
    symbols: &[String],
    other: &Lease,
    status: &str,
    records: &[agensrc_core::WorktreeRecord],
) -> LeaseConflict {
    let overlapping_paths = overlap(paths, &other.paths);
    let overlapping_symbols = overlap(symbols, &other.symbols);
    let hot_resources: Vec<HotResource> = overlapping_paths
        .iter()
        .chain(other.paths.iter().filter(|p| paths.iter().any(|m| path_overlaps(m, p))))
        .filter_map(|p| {
            classify_resource(p).map(|k| HotResource {
                path: p.clone(),
                kind: k.to_string(),
            })
        })
        .fold(Vec::new(), |mut acc, h| {
            if !acc.iter().any(|x: &HotResource| x.path == h.path) {
                acc.push(h);
            }
            acc
        });
    let wt_path = records
        .iter()
        .find(|r| r.worktree_id == other.worktree_id)
        .map(|r| r.path.clone());
    let suggestion = match status {
        "orphaned" => "holder's worktree is gone: `agensrc worktree cleanup --apply` or claim with --reclaim-stale".to_string(),
        "stale" => "holder has not heart-beaten: ask it to heartbeat, or claim with --reclaim-stale".to_string(),
        _ if !hot_resources.is_empty() => {
            "overlap includes project/lock/generated files: serialize this work after the holder lands".to_string()
        }
        _ => "serialize: wait for the holder to land or release, or split the work onto disjoint paths".to_string(),
    };
    LeaseConflict {
        other_lease_id: other.id.clone(),
        other_agent_id: other.agent_id.clone(),
        other_intent_id: other.intent_id.clone(),
        overlapping_paths,
        overlapping_symbols,
        other_worktree_id: other.worktree_id.clone(),
        other_worktree_path: wt_path,
        other_branch: other.branch.clone(),
        other_mode: other.mode.as_str().into(),
        other_expires_at: other.expires_at,
        holder_status: status.into(),
        hot_resources,
        suggestion,
    }
}

/// Liveness of a lease holder: `active`, `stale` (no heartbeat within the timeout) or
/// `orphaned` (its worktree directory no longer exists).
pub fn holder_status(store: &Store, lease: &Lease, timeout_secs: u64) -> Result<&'static str> {
    let records = store.list_worktree_records()?;
    Ok(holder_status_with(lease, Utc::now(), timeout_secs, &records))
}

pub fn holder_status_with(
    lease: &Lease,
    now: DateTime<Utc>,
    timeout_secs: u64,
    records: &[agensrc_core::WorktreeRecord],
) -> &'static str {
    if let Some(r) = records.iter().find(|r| r.worktree_id == lease.worktree_id) {
        if !std::path::Path::new(&r.path).exists() {
            return "orphaned";
        }
    }
    let hb = lease.heartbeat_at.unwrap_or(lease.created_at);
    if (now - hb).num_seconds() > timeout_secs as i64 {
        "stale"
    } else {
        "active"
    }
}

/// Files whose concurrent edits are rarely mergeable by hand.
pub fn classify_resource(path: &str) -> Option<&'static str> {
    let p = path.trim_end_matches('/');
    let name = p.rsplit('/').next().unwrap_or(p);
    if p.ends_with("project.pbxproj")
        || p.contains(".xcodeproj/")
        || p.contains(".xcworkspace/")
        || name.ends_with(".xcscheme")
    {
        return Some("generated_project");
    }
    match name {
        "Package.resolved" | "Podfile.lock" | "Cartfile.resolved" | "gradle.lockfile"
        | "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" | "Cargo.lock" | "composer.lock" => {
            Some("lockfile")
        }
        "libs.versions.toml" | "gradle.properties" | "settings.gradle" | "settings.gradle.kts" => {
            Some("build_config")
        }
        _ => {
            if p.ends_with("/features.yaml") || p == ".agensrc/features.yaml" {
                Some("feature_manifest")
            } else if p.ends_with(".schema.json") || p.contains("/schemas/") {
                Some("schema")
            } else {
                None
            }
        }
    }
}

fn infer_resource_kind(paths: &[String], symbols: &[String]) -> String {
    if paths.is_empty() && !symbols.is_empty() {
        return "symbol".into();
    }
    let mut kinds = paths.iter().map(|p| classify_resource(p));
    if let Some(Some(first)) = kinds.next() {
        if kinds.all(|k| k == Some(first)) {
            return first.into();
        }
    }
    "path".into()
}

pub fn path_overlaps(a: &str, b: &str) -> bool {
    let a = a.trim_end_matches('/');
    let b = b.trim_end_matches('/');
    a == b
        || a.starts_with(&(b.to_string() + "/"))
        || b.starts_with(&(a.to_string() + "/"))
        || globish_match(a, b)
        || globish_match(b, a)
}

fn globish_match(pattern: &str, path: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix("/**") {
        return path == prefix || path.starts_with(&(prefix.to_string() + "/"));
    }
    if let Some(prefix) = pattern.strip_suffix("/*") {
        if let Some(rest) = path.strip_prefix(&(prefix.to_string() + "/")) {
            return !rest.contains('/');
        }
    }
    if pattern.ends_with('*') {
        let prefix = pattern.trim_end_matches('*');
        return path.starts_with(prefix);
    }
    false
}

fn overlap(a: &[String], b: &[String]) -> Vec<String> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn git_init(dir: &std::path::Path) {
        for args in [
            vec!["init", "-q"],
            vec!["config", "core.hooksPath", "/dev/null"],
            vec!["config", "user.email", "t@t"],
            vec!["config", "user.name", "t"],
        ] {
            std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap();
        }
    }

    #[test]
    fn commute_disjoint() {
        let r = LeaseService::commute_check(&["a.rs".into()], &[], &["b.rs".into()], &[]);
        assert!(r.commute);
    }

    #[test]
    fn glob_bidirectional() {
        assert!(path_overlaps("src/**", "src/lib.rs"));
        assert!(path_overlaps("src/lib.rs", "src/**"));
    }

    #[test]
    fn claim_conflict() {
        let dir = tempdir().unwrap();
        git_init(dir.path());
        let store = Store::init(dir.path()).unwrap();
        LeaseService::claim(
            &store,
            "agent-a",
            "i1",
            vec!["src/lib.rs".into()],
            vec![],
            3600,
            WaitPolicy::Fail,
        )
        .unwrap();
        let err = LeaseService::claim(
            &store,
            "agent-b",
            "i2",
            vec!["src/lib.rs".into()],
            vec![],
            3600,
            WaitPolicy::Fail,
        )
        .unwrap_err();
        assert!(err.to_string().contains("lease conflict"));
        let c = err.downcast_ref::<LeaseConflictError>().unwrap();
        assert_eq!(c.conflict.other_agent_id, "agent-a");
        assert_eq!(c.conflict.holder_status, "active");
    }

    #[test]
    fn glob_lease_conflict() {
        let dir = tempdir().unwrap();
        git_init(dir.path());
        let store = Store::init(dir.path()).unwrap();
        LeaseService::claim(
            &store,
            "agent-a",
            "i1",
            vec!["src/**".into()],
            vec![],
            3600,
            WaitPolicy::Fail,
        )
        .unwrap();
        let err = LeaseService::claim(
            &store,
            "agent-b",
            "i2",
            vec!["src/lib.rs".into()],
            vec![],
            3600,
            WaitPolicy::Fail,
        );
        assert!(err.is_err());
    }

    #[test]
    fn shared_read_is_compatible_but_not_with_write() {
        let dir = tempdir().unwrap();
        git_init(dir.path());
        let store = Store::init(dir.path()).unwrap();
        let mut a = ClaimRequest::new("a", "i1", vec!["src/x.rs".into()], vec![]);
        a.mode = LeaseMode::SharedRead;
        LeaseService::claim_with(&store, a).unwrap();
        let mut b = ClaimRequest::new("b", "i2", vec!["src/x.rs".into()], vec![]);
        b.mode = LeaseMode::SharedRead;
        LeaseService::claim_with(&store, b).unwrap();
        let w = ClaimRequest::new("c", "i3", vec!["src/x.rs".into()], vec![]);
        assert!(LeaseService::claim_with(&store, w).is_err());
    }

    #[test]
    fn hot_resource_is_reported() {
        let dir = tempdir().unwrap();
        git_init(dir.path());
        let store = Store::init(dir.path()).unwrap();
        LeaseService::claim(
            &store,
            "a",
            "i1",
            vec!["App.xcodeproj/project.pbxproj".into()],
            vec![],
            60,
            WaitPolicy::Fail,
        )
        .unwrap();
        let err = LeaseService::claim(
            &store,
            "b",
            "i2",
            vec!["App.xcodeproj/project.pbxproj".into()],
            vec![],
            60,
            WaitPolicy::Fail,
        )
        .unwrap_err();
        let c = err.downcast_ref::<LeaseConflictError>().unwrap();
        assert_eq!(c.conflict.hot_resources[0].kind, "generated_project");
    }

    #[test]
    fn concurrent_claims_have_one_winner() {
        let dir = tempdir().unwrap();
        git_init(dir.path());
        Store::init(dir.path()).unwrap();
        let root = dir.path().to_path_buf();
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let root = root.clone();
                std::thread::spawn(move || {
                    let store = Store::open(&root).unwrap();
                    LeaseService::claim(
                        &store,
                        &format!("agent-{i}"),
                        &format!("intent-{i}"),
                        vec!["src/hot.rs".into()],
                        vec![],
                        60,
                        WaitPolicy::Fail,
                    )
                    .is_ok()
                })
            })
            .collect();
        let wins = handles.into_iter().map(|h| h.join().unwrap()).filter(|w| *w).count();
        assert_eq!(wins, 1, "exactly one claimer may win an overlapping exclusive lease");
        let store = Store::open(&root).unwrap();
        assert_eq!(store.active_leases().unwrap().len(), 1);
    }

    #[test]
    fn reclaim_stale_only_when_all_holders_dead() {
        let dir = tempdir().unwrap();
        git_init(dir.path());
        let store = Store::init(dir.path()).unwrap();
        let r = LeaseService::claim(&store, "a", "i1", vec!["x.rs".into()], vec![], 3600, WaitPolicy::Fail).unwrap();
        // age the heartbeat past the timeout
        let mut l = store.get_lease(&r.lease.id).unwrap().unwrap();
        l.heartbeat_at = Some(Utc::now() - Duration::seconds(5000));
        store.put_lease(&l).unwrap();
        // without --reclaim-stale the stale holder still blocks and is reported as stale
        let err = LeaseService::claim(&store, "b", "i2", vec!["x.rs".into()], vec![], 60, WaitPolicy::Fail).unwrap_err();
        assert_eq!(err.downcast_ref::<LeaseConflictError>().unwrap().conflict.holder_status, "stale");
        let mut req = ClaimRequest::new("b", "i2", vec!["x.rs".into()], vec![]);
        req.reclaim_stale = true;
        let ok = LeaseService::claim_with(&store, req).unwrap();
        assert_eq!(ok.reclaimed, vec![r.lease.id.clone()]);
        // an active holder is never reclaimed
        let mut req = ClaimRequest::new("c", "i3", vec!["x.rs".into()], vec![]);
        req.reclaim_stale = true;
        assert!(LeaseService::claim_with(&store, req).is_err());
    }

    #[test]
    fn classify_resources() {
        assert_eq!(classify_resource("a/B.xcodeproj/project.pbxproj"), Some("generated_project"));
        assert_eq!(classify_resource("Package.resolved"), Some("lockfile"));
        assert_eq!(classify_resource("gradle/libs.versions.toml"), Some("build_config"));
        assert_eq!(classify_resource("src/main.rs"), None);
    }
}
