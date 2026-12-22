//! Session recovery: find work that an interrupted agent (crash, closed terminal, context limit)
//! left behind, and resume or abandon it safely.
//!
//! Recovery only touches agensrc state (intents, sessions, leases). It never edits, resets or
//! deletes working-tree files, and never auto-claims paths that someone else now holds.

use crate::SessionService;
use agensrc_core::{
    EventKind, GitContext, Intent, IntentStatus, Lease, LeaseMode, Session, SessionEvent, Store,
};
use agensrc_lease::{
    holder_status_with, path_overlaps, ClaimRequest, LeaseConflictError, LeaseService,
    DEFAULT_HEARTBEAT_TIMEOUT_SECS,
};
use anyhow::{bail, Result};
use chrono::Utc;
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct LeaseView {
    pub id: String,
    pub paths: Vec<String>,
    pub symbols: Vec<String>,
    pub mode: String,
    /// active | stale | orphaned | expired
    pub state: String,
    pub expires_at: chrono::DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecoverItem {
    pub intent_id: String,
    pub goal: String,
    pub agent_id: String,
    pub intent_status: IntentStatus,
    pub session_id: Option<String>,
    pub session_ended: bool,
    pub harness: Option<String>,
    pub branch: Option<String>,
    pub age_secs: i64,
    pub last_event: Option<SessionEvent>,
    pub files_touched: Vec<String>,
    pub leases: Vec<LeaseView>,
    /// Modified files in the working tree that no active exclusive lease of this intent covers.
    pub uncovered_dirty_paths: Vec<String>,
    pub head_moved: bool,
    /// `resumable` | `leases_expired` | `stale_holder` | `no_leases`
    pub state: String,
    pub suggested: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct RebuildReport {
    pub sessions_imported: usize,
    pub intents_synthesized: usize,
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecoverReport {
    pub worktree_id: String,
    pub head: Option<String>,
    pub items: Vec<RecoverItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebuilt: Option<RebuildReport>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResumeResult {
    pub intent_id: String,
    pub session_id: String,
    pub new_session: bool,
    pub leases_refreshed: usize,
    pub reclaimed: Vec<String>,
    /// Paths that could not be re-claimed because another agent now holds them.
    pub conflicts: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AbandonResult {
    pub intent_id: String,
    pub sessions_ended: usize,
    pub leases_released: usize,
    pub note: &'static str,
}

fn lease_view(
    l: &Lease,
    now: chrono::DateTime<Utc>,
    timeout: u64,
    records: &[agensrc_core::WorktreeRecord],
) -> LeaseView {
    let state = if l.expires_at <= now {
        "expired"
    } else {
        holder_status_with(l, now, timeout, records)
    };
    LeaseView {
        id: l.id.clone(),
        paths: l.paths.clone(),
        symbols: l.symbols.clone(),
        mode: l.mode.as_str().into(),
        state: state.into(),
        expires_at: l.expires_at,
    }
}

/// Report interrupted work in this worktree. `agent` narrows to one agent id;
/// `include_closed` also lists achieved/abandoned intents.
pub fn scan(store: &Store, agent: Option<&str>, include_closed: bool) -> Result<RecoverReport> {
    let now = Utc::now();
    let timeout = match agensrc_core::load_policy(&store.repo).heartbeat_timeout_secs {
        0 => DEFAULT_HEARTBEAT_TIMEOUT_SECS,
        n => n,
    };
    let records = store.list_worktree_records()?;
    let head = store.git_context().and_then(|g| g.head());
    let dirty = GitContext::changed_paths(&store.repo).unwrap_or_default();

    let mut intents = store.list_intents()?;
    intents.sort_by_key(|i| std::cmp::Reverse(i.updated_at));
    let mut sessions = store.list_sessions()?;
    sessions.sort_by_key(|s| s.started_at);

    let mut items = Vec::new();
    for i in intents {
        if !include_closed && i.status != IntentStatus::Open {
            continue;
        }
        if agent.is_some_and(|a| a != i.agent_id) {
            continue;
        }
        let latest: Option<&Session> = sessions.iter().rev().find(|s| s.intent_id == i.id);
        let leases = store.leases_for_intent(&i.id)?;
        let views: Vec<LeaseView> = leases
            .iter()
            .map(|l| lease_view(l, now, timeout, &records))
            .collect();
        let live: Vec<&Lease> = leases
            .iter()
            .filter(|l| l.expires_at > now && l.mode == LeaseMode::ExclusiveWrite)
            .collect();
        let uncovered: Vec<String> = dirty
            .iter()
            .filter(|p| {
                !live
                    .iter()
                    .any(|l| l.paths.iter().any(|lp| path_overlaps(lp, p)))
            })
            .cloned()
            .collect();
        let state = if leases.is_empty() {
            "no_leases"
        } else if views.iter().all(|v| v.state == "expired") {
            "leases_expired"
        } else if views
            .iter()
            .filter(|v| v.state != "expired")
            .all(|v| v.state != "active")
        {
            "stale_holder"
        } else {
            "resumable"
        };
        let mut suggested = Vec::new();
        let a = &i.agent_id;
        match state {
            "resumable" => suggested.push(format!(
                "agensrc session recover --resume {} --agent {a}   # refresh heartbeat, continue",
                i.id
            )),
            "leases_expired" | "stale_holder" => suggested.push(format!(
                "agensrc session recover --resume {} --agent {a} --reclaim   # re-claim the same paths if still free",
                i.id
            )),
            _ => suggested.push(format!(
                "agensrc claim --agent {a} --intent {} --path <paths you are editing>",
                i.id
            )),
        }
        if !uncovered.is_empty() {
            suggested.push(format!(
                "uncommitted edits outside your leases: {}",
                uncovered.join(", ")
            ));
        }
        if i.status == IntentStatus::Open {
            suggested.push(
                "agensrc merge-check && agensrc land ...   # when the work is finished".into(),
            );
            suggested.push(format!(
                "agensrc session recover --abandon {}   # drop the intent and release leases (files stay)",
                i.id
            ));
        }
        items.push(RecoverItem {
            intent_id: i.id.clone(),
            goal: i.goal.clone(),
            agent_id: i.agent_id.clone(),
            intent_status: i.status,
            session_id: latest.map(|s| s.id.clone()),
            session_ended: latest.map(|s| s.ended_at.is_some()).unwrap_or(true),
            harness: latest.and_then(|s| s.harness.clone()),
            branch: latest.and_then(|s| s.branch.clone()),
            age_secs: (now - i.updated_at).num_seconds(),
            last_event: latest.and_then(|s| s.events.last().cloned()),
            files_touched: latest.map(|s| s.files_touched.clone()).unwrap_or_default(),
            leases: views,
            uncovered_dirty_paths: uncovered,
            head_moved: latest
                .and_then(|s| s.base_head.clone())
                .zip(head.clone())
                .is_some_and(|(a, b)| a != b),
            state: state.into(),
            suggested,
        });
    }
    Ok(RecoverReport {
        worktree_id: store.worktree_id(),
        head,
        items,
        rebuilt: None,
    })
}

/// Re-import sessions from the `.agensrc/sessions/*.json` mirror when `index.db` was lost or
/// recreated. An intent is synthesized (status `open`) when only its session survived.
pub fn rebuild_from_files(store: &Store) -> Result<RebuildReport> {
    let mut rep = RebuildReport::default();
    let dir = store.sessions_dir();
    if !dir.exists() {
        return Ok(rep);
    }
    for entry in std::fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                rep.skipped.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        let session: Session = match serde_json::from_str(&text) {
            Ok(s) => s,
            Err(e) => {
                rep.skipped.push(format!("{}: {e}", file_name(&path)));
                continue;
            }
        };
        if store.get_session(&session.id)?.is_some() {
            continue;
        }
        if store.get_intent(&session.intent_id)?.is_none() {
            let now = Utc::now();
            let intent = Intent {
                id: session.intent_id.clone(),
                goal: session.goal_summary.clone(),
                status: IntentStatus::Open,
                acceptance: vec![],
                constraints: vec![],
                created_at: session.started_at,
                updated_at: now,
                session_ids: vec![session.id.clone()],
                agent_id: session.agent_id.clone(),
            };
            store.put_intent(&intent)?;
            rep.intents_synthesized += 1;
        } else if let Some(mut i) = store.get_intent(&session.intent_id)? {
            if !i.session_ids.contains(&session.id) {
                i.session_ids.push(session.id.clone());
                store.put_intent(&i)?;
            }
        }
        store.put_session(&session)?;
        rep.sessions_imported += 1;
    }
    Ok(rep)
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into())
        .unwrap_or_default()
}

/// Continue an interrupted intent: open a continuation session if needed, refresh heartbeats, and
/// optionally re-claim expired leases (only paths that are still free).
pub fn resume(
    store: &Store,
    intent_id: &str,
    agent_override: Option<&str>,
    extend_secs: u64,
    reclaim: bool,
    harness: Option<String>,
) -> Result<ResumeResult> {
    let mut intent = store
        .get_intent(intent_id)?
        .ok_or_else(|| anyhow::anyhow!("intent not found: {intent_id}"))?;
    if intent.status != IntentStatus::Open {
        bail!(
            "intent {} is {:?}; only open intents can be resumed",
            intent_id,
            intent.status
        );
    }
    let agent = agent_override.unwrap_or(&intent.agent_id).to_string();
    let mut sessions: Vec<Session> = store
        .list_sessions()?
        .into_iter()
        .filter(|s| s.intent_id == intent.id)
        .collect();
    sessions.sort_by_key(|s| s.started_at);
    let latest = sessions.last().cloned();
    let now = Utc::now();

    let (session_id, new_session) = match latest {
        Some(s) if s.ended_at.is_none() => {
            SessionService::event(
                store,
                &s.id,
                EventKind::Note,
                "recovered: session resumed",
                None,
            )?;
            (s.id, false)
        }
        prev => {
            let mut ns = Session {
                id: String::new(),
                intent_id: intent.id.clone(),
                agent_id: agent.clone(),
                model: prev.as_ref().and_then(|p| p.model.clone()),
                provider: prev.as_ref().and_then(|p| p.provider.clone()),
                goal_summary: intent.goal.clone(),
                events: vec![SessionEvent {
                    kind: EventKind::Note,
                    at: now,
                    detail: "recovered: continuation session after interruption".into(),
                    path: None,
                }],
                files_touched: prev
                    .as_ref()
                    .map(|p| p.files_touched.clone())
                    .unwrap_or_default(),
                tokens_in: None,
                tokens_out: None,
                cost_usd: None,
                started_at: now,
                ended_at: None,
                harness: harness
                    .or_else(|| prev.as_ref().and_then(|p| p.harness.clone()))
                    .or_else(|| {
                        std::env::var("AGENSRC_HARNESS")
                            .ok()
                            .filter(|s| !s.is_empty())
                    }),
                worktree_id: Some(store.worktree_id()),
                branch: store.git_context().and_then(|g| g.branch()),
                base_head: store.git_context().and_then(|g| g.head()),
                resumes: prev.map(|p| p.id),
            };
            ns.id = agensrc_core::content_id_json(&ns)?;
            store.put_session(&ns)?;
            intent.session_ids.push(ns.id.clone());
            intent.updated_at = now;
            store.put_intent(&intent)?;
            (ns.id, true)
        }
    };

    let refreshed = store.heartbeat(&agent, Some(&intent.id), Some(extend_secs))?;

    let mut reclaimed = Vec::new();
    let mut conflicts = Vec::new();
    if reclaim {
        for l in store.leases_for_intent(&intent.id)? {
            if l.expires_at > now {
                continue;
            }
            let mut req = ClaimRequest::new(&agent, &intent.id, l.paths.clone(), l.symbols.clone());
            req.ttl_secs = extend_secs;
            req.mode = l.mode;
            req.resource_kind = Some(l.resource_kind.clone());
            match LeaseService::claim_with(store, req) {
                Ok(r) => {
                    store.delete_lease(&l.id)?; // replace the expired row
                    reclaimed.push(r.lease.id);
                }
                Err(e) => {
                    if let Some(c) = e.downcast_ref::<LeaseConflictError>() {
                        conflicts.push(format!(
                            "{} held by {} ({})",
                            l.paths.join(","),
                            c.conflict.other_agent_id,
                            c.conflict.holder_status
                        ));
                    } else {
                        return Err(e);
                    }
                }
            }
        }
    }
    Ok(ResumeResult {
        intent_id: intent.id,
        session_id,
        new_session,
        leases_refreshed: refreshed,
        reclaimed,
        conflicts,
    })
}

/// Give up an interrupted intent. Ends its open sessions and releases its leases; files stay.
pub fn abandon(store: &Store, intent_id: &str) -> Result<AbandonResult> {
    let intent = store
        .get_intent(intent_id)?
        .ok_or_else(|| anyhow::anyhow!("intent not found: {intent_id}"))?;
    let mut ended = 0;
    for s in store.list_sessions()? {
        if s.intent_id == intent.id && s.ended_at.is_none() {
            SessionService::event(
                store,
                &s.id,
                EventKind::Note,
                "abandoned during recovery",
                None,
            )?;
            SessionService::end(store, &s.id)?;
            ended += 1;
        }
    }
    let mut released = 0;
    for l in store.leases_for_intent(&intent.id)? {
        store.delete_lease(&l.id)?;
        released += 1;
    }
    crate::IntentService::set_status(store, &intent.id, IntentStatus::Abandoned)?;
    Ok(AbandonResult {
        intent_id: intent.id,
        sessions_ended: ended,
        leases_released: released,
        note: "working-tree files were not modified",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IntentService;
    use tempfile::tempdir;

    fn repo() -> (tempfile::TempDir, Store) {
        let dir = tempdir().unwrap();
        for a in [
            vec!["init", "-q"],
            vec!["config", "user.email", "t@t"],
            vec!["config", "user.name", "t"],
        ] {
            std::process::Command::new("git")
                .args(a)
                .current_dir(dir.path())
                .status()
                .unwrap();
        }
        std::fs::write(dir.path().join("a.rs"), "fn a(){}\n").unwrap();
        std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        std::process::Command::new("git")
            .args(["commit", "-qm", "i"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        let store = Store::init(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn scan_finds_interrupted_work_and_resume_continues_it() {
        let (dir, store) = repo();
        let b =
            IntentService::begin(&store, "fix a", "codex-1", vec![], vec![], None, None).unwrap();
        LeaseService::claim(
            &store,
            "codex-1",
            &b.intent.id,
            vec!["a.rs".into()],
            vec![],
            3600,
            agensrc_lease::WaitPolicy::Fail,
        )
        .unwrap();
        SessionService::event(
            &store,
            &b.session.id,
            EventKind::Edit,
            "edit",
            Some("a.rs".into()),
        )
        .unwrap();
        std::fs::write(dir.path().join("a.rs"), "fn a(){1}\nfn extra(){}\n").unwrap();
        std::fs::write(dir.path().join("loose.rs"), "x\n").unwrap();
        SessionService::end(&store, &b.session.id).unwrap(); // simulate an agent that died / was closed

        let rep = scan(&store, None, false).unwrap();
        assert_eq!(rep.items.len(), 1);
        let it = &rep.items[0];
        assert_eq!(it.state, "resumable");
        assert!(it.session_ended);
        assert_eq!(it.files_touched, vec!["a.rs"]);
        assert_eq!(it.uncovered_dirty_paths, vec!["loose.rs"]);

        let r = resume(&store, &b.intent.id, None, 600, false, Some("codex".into())).unwrap();
        assert!(r.new_session);
        assert_eq!(r.leases_refreshed, 1);
        let s = SessionService::get(&store, &r.session_id).unwrap();
        assert_eq!(s.resumes.as_deref(), Some(b.session.id.as_str()));
        assert_eq!(s.harness.as_deref(), Some("codex"));
        let i = IntentService::get(&store, &b.intent.id).unwrap();
        assert_eq!(i.session_ids.len(), 2);
    }

    #[test]
    fn resume_reclaims_expired_leases_unless_taken() {
        let (_d, store) = repo();
        let b = IntentService::begin(&store, "g", "codex-1", vec![], vec![], None, None).unwrap();
        let r = LeaseService::claim(
            &store,
            "codex-1",
            &b.intent.id,
            vec!["a.rs".into()],
            vec![],
            3600,
            agensrc_lease::WaitPolicy::Fail,
        )
        .unwrap();
        let mut l = store.get_lease(&r.lease.id).unwrap().unwrap();
        l.expires_at = Utc::now() - chrono::Duration::seconds(10);
        store.put_lease(&l).unwrap();
        assert_eq!(
            scan(&store, None, false).unwrap().items[0].state,
            "leases_expired"
        );

        // somebody else grabs the path meanwhile
        LeaseService::claim(
            &store,
            "other",
            "io",
            vec!["a.rs".into()],
            vec![],
            3600,
            agensrc_lease::WaitPolicy::Fail,
        )
        .unwrap();
        let res = resume(&store, &b.intent.id, None, 600, true, None).unwrap();
        assert!(res.reclaimed.is_empty());
        assert_eq!(res.conflicts.len(), 1);
        assert!(res.conflicts[0].contains("other"));
    }

    #[test]
    fn abandon_releases_leases_and_keeps_files() {
        let (dir, store) = repo();
        let b = IntentService::begin(&store, "g", "codex-1", vec![], vec![], None, None).unwrap();
        LeaseService::claim(
            &store,
            "codex-1",
            &b.intent.id,
            vec!["a.rs".into()],
            vec![],
            3600,
            agensrc_lease::WaitPolicy::Fail,
        )
        .unwrap();
        std::fs::write(dir.path().join("a.rs"), "changed\n").unwrap();
        let r = abandon(&store, &b.intent.id).unwrap();
        assert_eq!(r.leases_released, 1);
        assert_eq!(r.sessions_ended, 1);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.rs")).unwrap(),
            "changed\n"
        );
        assert!(scan(&store, None, false).unwrap().items.is_empty());
        assert!(resume(&store, &b.intent.id, None, 60, false, None).is_err());
    }

    #[test]
    fn rebuild_from_session_files_after_index_loss() {
        let (dir, store) = repo();
        let b = IntentService::begin(
            &store,
            "important goal",
            "codex-1",
            vec![],
            vec![],
            None,
            None,
        )
        .unwrap();
        drop(store);
        std::fs::remove_file(dir.path().join(".agensrc/index.db")).unwrap();
        let store = Store::init(dir.path()).unwrap();
        assert!(store.get_intent(&b.intent.id).unwrap().is_none());
        let rep = rebuild_from_files(&store).unwrap();
        assert_eq!(rep.sessions_imported, 1);
        assert_eq!(rep.intents_synthesized, 1);
        let i = store.get_intent(&b.intent.id).unwrap().unwrap();
        assert_eq!(i.goal, "important goal");
        assert_eq!(scan(&store, None, false).unwrap().items.len(), 1);
        // idempotent
        assert_eq!(rebuild_from_files(&store).unwrap().sessions_imported, 0);
    }
}
