//! Path/symbol leases and multi-agent claim / serialize / commute.

use agensrc_core::{content_id, Lease, Store};
use anyhow::{bail, Result};
use chrono::{Duration, Utc};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ClaimResult {
    pub lease: Lease,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SerializeResult {
    pub can_proceed: bool,
    pub wait_for: Option<String>,
    pub conflict: Option<LeaseConflict>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LeaseConflict {
    pub other_lease_id: String,
    pub other_agent_id: String,
    pub other_intent_id: String,
    pub overlapping_paths: Vec<String>,
    pub overlapping_symbols: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommuteResult {
    pub commute: bool,
    pub overlapping_paths: Vec<String>,
    pub overlapping_symbols: Vec<String>,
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
        if let Some(conflict) = find_conflict(store, agent_id, &paths, &symbols)? {
            match wait_policy {
                WaitPolicy::Fail => {
                    bail!(
                        "lease conflict with agent {} intent {} lease {}: paths {:?} symbols {:?}",
                        conflict.other_agent_id,
                        conflict.other_intent_id,
                        conflict.other_lease_id,
                        conflict.overlapping_paths,
                        conflict.overlapping_symbols
                    );
                }
                WaitPolicy::Serialize => {
                    bail!(
                        "serialize: wait_for={} agent={}",
                        conflict.other_lease_id,
                        conflict.other_agent_id
                    );
                }
            }
        }
        let now = Utc::now();
        let mut lease = Lease {
            id: String::new(),
            agent_id: agent_id.to_string(),
            intent_id: intent_id.to_string(),
            paths,
            symbols,
            created_at: now,
            expires_at: now + Duration::seconds(ttl_secs as i64),
        };
        let id = content_id(
            format!(
                "{}:{}:{:?}:{}",
                lease.agent_id,
                lease.intent_id,
                lease.paths,
                now.timestamp_nanos_opt().unwrap_or(0)
            )
            .as_bytes(),
        );
        lease.id = id;
        store.put_lease(&lease)?;
        Ok(ClaimResult {
            lease,
            status: "acquired".into(),
        })
    }

    pub fn release(store: &Store, lease_id: &str) -> Result<()> {
        store.delete_lease(lease_id)?;
        Ok(())
    }

    pub fn release_for_intent(store: &Store, intent_id: &str) -> Result<usize> {
        let mut n = 0;
        for l in store.active_leases()? {
            if l.intent_id == intent_id {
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
        if let Some(conflict) = find_conflict(store, agent_id, paths, symbols)? {
            return Ok(SerializeResult {
                can_proceed: false,
                wait_for: Some(conflict.other_lease_id.clone()),
                conflict: Some(conflict),
            });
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
            l.paths.iter().any(|lp| path_overlaps(lp, path) || path_overlaps(path, lp))
        })
    }

    pub fn list(store: &Store) -> Result<Vec<Lease>> {
        store.active_leases()
    }
}

#[derive(Debug, Clone, Copy)]
pub enum WaitPolicy {
    Fail,
    Serialize,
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

fn find_conflict(
    store: &Store,
    agent_id: &str,
    paths: &[String],
    symbols: &[String],
) -> Result<Option<LeaseConflict>> {
    for other in store.active_leases()? {
        if other.agent_id == agent_id {
            continue;
        }
        let overlapping_paths = overlap(paths, &other.paths);
        let overlapping_symbols = overlap(symbols, &other.symbols);
        if !overlapping_paths.is_empty() || !overlapping_symbols.is_empty() {
            return Ok(Some(LeaseConflict {
                other_lease_id: other.id,
                other_agent_id: other.agent_id,
                other_intent_id: other.intent_id,
                overlapping_paths,
                overlapping_symbols,
            }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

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
        std::process::Command::new("git")
            .args(["init"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        std::process::Command::new("git")
            .args(["config", "core.hooksPath", "/dev/null"])
            .current_dir(dir.path())
            .status()
            .unwrap();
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
        );
        assert!(err.is_err());
    }

    #[test]
    fn glob_lease_conflict() {
        let dir = tempdir().unwrap();
        std::process::Command::new("git")
            .args(["init"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        std::process::Command::new("git")
            .args(["config", "core.hooksPath", "/dev/null"])
            .current_dir(dir.path())
            .status()
            .unwrap();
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
}
