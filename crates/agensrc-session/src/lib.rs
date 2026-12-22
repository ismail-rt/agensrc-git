//! Intent lifecycle and session provenance graph.

use agensrc_core::{
    content_id_json, EventKind, Intent, IntentStatus, Session, SessionEvent, Store,
};
use anyhow::{bail, Result};
use chrono::Utc;

pub mod recover;

#[derive(Debug, Clone, Default)]
pub struct BeginOptions {
    pub acceptance: Vec<String>,
    pub constraints: Vec<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    /// `codex`, `cursor`, ... Falls back to `$AGENSRC_HARNESS`.
    pub harness: Option<String>,
}

pub struct BeginResult {
    pub intent: Intent,
    pub session: Session,
}

pub struct IntentService;

impl IntentService {
    pub fn begin(
        store: &Store,
        goal: &str,
        agent_id: &str,
        acceptance: Vec<String>,
        constraints: Vec<String>,
        model: Option<String>,
        provider: Option<String>,
    ) -> Result<BeginResult> {
        Self::begin_with(
            store,
            goal,
            agent_id,
            BeginOptions {
                acceptance,
                constraints,
                model,
                provider,
                harness: None,
            },
        )
    }

    pub fn begin_with(
        store: &Store,
        goal: &str,
        agent_id: &str,
        opts: BeginOptions,
    ) -> Result<BeginResult> {
        let BeginOptions {
            acceptance,
            constraints,
            model,
            provider,
            harness,
        } = opts;
        let harness = harness.or_else(|| {
            std::env::var("AGENSRC_HARNESS")
                .ok()
                .filter(|s| !s.is_empty())
        });
        let now = Utc::now();
        let mut intent = Intent {
            id: String::new(),
            goal: goal.to_string(),
            status: IntentStatus::Open,
            acceptance,
            constraints,
            created_at: now,
            updated_at: now,
            session_ids: vec![],
            agent_id: agent_id.to_string(),
        };
        intent.id = content_id_json(&intent)?;

        let mut session = Session {
            id: String::new(),
            intent_id: intent.id.clone(),
            agent_id: agent_id.to_string(),
            model,
            provider,
            goal_summary: goal.to_string(),
            events: vec![SessionEvent {
                kind: EventKind::Note,
                at: now,
                detail: "session started".into(),
                path: None,
            }],
            files_touched: vec![],
            tokens_in: None,
            tokens_out: None,
            cost_usd: None,
            started_at: now,
            ended_at: None,
            harness,
            worktree_id: Some(store.worktree_id()),
            branch: store.git_context().and_then(|g| g.branch()),
            base_head: store.git_context().and_then(|g| g.head()),
            resumes: None,
        };
        session.id = content_id_json(&session)?;
        intent.session_ids.push(session.id.clone());

        store.put_intent(&intent)?;
        store.put_session(&session)?;
        Ok(BeginResult { intent, session })
    }

    pub fn set_status(store: &Store, intent_id: &str, status: IntentStatus) -> Result<Intent> {
        let mut intent = store
            .get_intent(intent_id)?
            .ok_or_else(|| anyhow::anyhow!("intent not found: {intent_id}"))?;
        intent.status = status;
        intent.updated_at = Utc::now();
        store.put_intent(&intent)?;
        Ok(intent)
    }

    pub fn get(store: &Store, intent_id: &str) -> Result<Intent> {
        store
            .get_intent(intent_id)?
            .ok_or_else(|| anyhow::anyhow!("intent not found: {intent_id}"))
    }

    pub fn list(store: &Store) -> Result<Vec<Intent>> {
        store.list_intents()
    }
}

pub struct SessionService;

impl SessionService {
    pub fn event(
        store: &Store,
        session_id: &str,
        kind: EventKind,
        detail: &str,
        path: Option<String>,
    ) -> Result<Session> {
        let mut session = store
            .get_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("session not found: {session_id}"))?;
        if session.ended_at.is_some() {
            bail!("session already ended");
        }
        session.events.push(SessionEvent {
            kind,
            at: Utc::now(),
            detail: detail.to_string(),
            path: path.clone(),
        });
        if let Some(p) = path {
            if !session.files_touched.contains(&p) {
                session.files_touched.push(p);
            }
        }
        store.put_session(&session)?;
        Ok(session)
    }

    pub fn end(store: &Store, session_id: &str) -> Result<Session> {
        let mut session = store
            .get_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("session not found: {session_id}"))?;
        session.ended_at = Some(Utc::now());
        session.events.push(SessionEvent {
            kind: EventKind::Note,
            at: Utc::now(),
            detail: "session ended".into(),
            path: None,
        });
        store.put_session(&session)?;
        Ok(session)
    }

    pub fn set_usage(
        store: &Store,
        session_id: &str,
        tokens_in: Option<u64>,
        tokens_out: Option<u64>,
        cost_usd: Option<f64>,
    ) -> Result<Session> {
        let mut session = store
            .get_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("session not found: {session_id}"))?;
        session.tokens_in = tokens_in.or(session.tokens_in);
        session.tokens_out = tokens_out.or(session.tokens_out);
        session.cost_usd = cost_usd.or(session.cost_usd);
        store.put_session(&session)?;
        Ok(session)
    }

    pub fn get(store: &Store, session_id: &str) -> Result<Session> {
        store
            .get_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("session not found: {session_id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn begin_and_event() {
        let dir = tempdir().unwrap();
        std::process::Command::new("git")
            .args(["init"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        let store = Store::init(dir.path()).unwrap();
        let b = IntentService::begin(
            &store,
            "fix bug",
            "agent-1",
            vec!["tests pass".into()],
            vec![],
            Some("test-model".into()),
            None,
        )
        .unwrap();
        SessionService::event(
            &store,
            &b.session.id,
            EventKind::Edit,
            "edited file",
            Some("src/a.rs".into()),
        )
        .unwrap();
        let s = SessionService::get(&store, &b.session.id).unwrap();
        assert_eq!(s.files_touched.len(), 1);
    }
}
