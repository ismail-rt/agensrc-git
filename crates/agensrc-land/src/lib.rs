//! Evidence gates, semantic merge-check, blast radius, and land.

use agensrc_core::{
    content_id_json, load_policy, Evidence, IntentStatus, MergeCheckResult, Store,
};
use agensrc_git::GitRepo;
use agensrc_graph::{blast_radius, is_contract_path};
use agensrc_lease::LeaseService;
use agensrc_session::{IntentService, SessionService};
use anyhow::{bail, Result};
use chrono::Utc;
use serde::Serialize;
use std::process::Command;

#[derive(Debug, Serialize)]
pub struct LandResult {
    pub commit: String,
    pub intent_id: String,
    pub session_id: String,
    pub blast_radius_summary: String,
}

pub struct EvidenceService;

impl EvidenceService {
    pub fn run(store: &Store, intent_id: &str, command: &str) -> Result<Evidence> {
        let output = Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(&store.repo)
            .output()?;
        let summary = {
            let mut s = String::from_utf8_lossy(&output.stdout).to_string();
            s.push_str(&String::from_utf8_lossy(&output.stderr));
            if s.len() > 2000 {
                s.truncate(2000);
                s.push_str("…");
            }
            s
        };
        let exit_code = output.status.code().unwrap_or(-1);
        let mut ev = Evidence {
            id: String::new(),
            intent_id: intent_id.to_string(),
            command: command.to_string(),
            exit_code,
            passed: output.status.success(),
            summary,
            at: Utc::now(),
        };
        ev.id = content_id_json(&ev)?;
        store.put_evidence(&ev)?;
        Ok(ev)
    }

    pub fn run_policy_gates(store: &Store, intent_id: &str) -> Result<Vec<Evidence>> {
        let policy = load_policy(&store.repo);
        let mut out = Vec::new();
        for cmd in &policy.evidence_commands {
            out.push(Self::run(store, intent_id, cmd)?);
        }
        Ok(out)
    }
}

pub struct MergeCheckService;

impl MergeCheckService {
    pub fn check(
        store: &Store,
        git: &GitRepo,
        ours: Option<&str>,
        theirs: Option<&str>,
        our_paths: Option<Vec<String>>,
    ) -> Result<MergeCheckResult> {
        Self::check_for_agent(store, git, ours, theirs, our_paths, None)
    }

    pub fn check_for_agent(
        store: &Store,
        git: &GitRepo,
        ours: Option<&str>,
        theirs: Option<&str>,
        our_paths: Option<Vec<String>>,
        self_agent: Option<&str>,
    ) -> Result<MergeCheckResult> {
        let head = git.head_oid().unwrap_or_else(|_| "HEAD".into());
        let ours = ours.unwrap_or(&head);
        let paths = match our_paths {
            Some(p) => p,
            None => git.diff_name_only_head().unwrap_or_default(),
        };

        let (textual_clean, _raw) = if let Some(theirs) = theirs {
            git.merge_tree_clean(ours, theirs)?
        } else {
            // working tree vs HEAD: treat as clean if git can diff
            (true, String::new())
        };

        let mut overlapping_paths = Vec::new();
        let mut overlapping_entities = Vec::new();
        let mut contract_hits = Vec::new();
        let mut semantic_risks = Vec::new();

        // compare against other agents' active leases only
        for lease in store.active_leases()? {
            if self_agent.is_some_and(|a| a == lease.agent_id) {
                continue;
            }
            for p in &paths {
                for lp in &lease.paths {
                    if p == lp || p.starts_with(&(lp.clone() + "/")) || lp.starts_with(&(p.clone() + "/"))
                    {
                        if !overlapping_paths.contains(p) {
                            overlapping_paths.push(p.clone());
                        }
                        semantic_risks.push(format!(
                            "path {p} overlaps active lease {} ({})",
                            lease.id, lease.agent_id
                        ));
                    }
                }
            }
            for e in store.all_entity_ids_for_paths(&paths)? {
                if lease.symbols.contains(&e) && !overlapping_entities.contains(&e) {
                    overlapping_entities.push(e.clone());
                    semantic_risks.push(format!("entity {e} leased by {}", lease.agent_id));
                }
            }
        }

        for p in &paths {
            if is_contract_path(p) {
                contract_hits.push(p.clone());
                semantic_risks.push(format!(
                    "contract/shared file changed: {p} (coordinate carefully)"
                ));
            }
        }

        // if theirs provided, also diff paths
        if let Some(theirs) = theirs {
            if let Ok(their_paths) = git.diff_paths_between(ours, theirs) {
                for p in &paths {
                    if their_paths.contains(p) && !overlapping_paths.contains(p) {
                        overlapping_paths.push(p.clone());
                        semantic_risks.push(format!("both sides touch {p}"));
                    }
                }
            }
        }

        let paths_empty = overlapping_paths.is_empty();
        let ok = textual_clean
            && overlapping_entities.is_empty()
            && paths_empty;
        // contract hits alone are warnings, not hard fail unless also overlapping
        Ok(MergeCheckResult {
            textual_clean,
            semantic_risks,
            overlapping_entities,
            overlapping_paths,
            contract_hits,
            ok,
        })
    }
}

pub struct LandService;

impl LandService {
    pub fn land(
        store: &Store,
        git: &GitRepo,
        intent_id: &str,
        session_id: &str,
        subject: Option<&str>,
        skip_evidence: bool,
        force: bool,
    ) -> Result<LandResult> {
        let mut intent = IntentService::get(store, intent_id)?;
        let session = SessionService::get(store, session_id)?;
        if session.intent_id != intent.id {
            bail!("session does not belong to intent");
        }

        let paths = git.diff_name_only_head()?;
        if paths.is_empty() {
            bail!("nothing to land (no changed paths)");
        }

        // lease coverage: agent's leases should cover paths, or no foreign leases
        let leases = store.active_leases()?;
        let mine: Vec<_> = leases
            .iter()
            .filter(|l| l.agent_id == intent.agent_id && l.intent_id == intent_id)
            .collect();
        if !mine.is_empty() {
            for p in &paths {
                let covered = mine.iter().any(|l| {
                    l.paths.iter().any(|lp| {
                        p == lp || p.starts_with(&(lp.clone() + "/")) || lp.ends_with("/**")
                    })
                });
                if !covered {
                    // soft warn via risk — still allow if force
                    if !force {
                        // allow if no conflict with others
                    }
                }
            }
        }

        let check = MergeCheckService::check_for_agent(
            store,
            git,
            None,
            None,
            Some(paths.clone()),
            Some(intent.agent_id.as_str()),
        )?;
        if !check.ok && !force {
            bail!(
                "merge-check failed: {:?}. Use --force to override.",
                check.semantic_risks
            );
        }

        if !skip_evidence {
            let policy = load_policy(&store.repo);
            if !policy.evidence_commands.is_empty() {
                let evs = EvidenceService::run_policy_gates(store, intent_id)?;
                if evs.iter().any(|e| !e.passed) && !force {
                    bail!("evidence gates failed");
                }
            }
        }

        let radius = blast_radius(store, &paths)?;
        let evidence = store.evidence_for_intent(intent_id)?;
        let evidence_summary = if evidence.is_empty() {
            "none".to_string()
        } else {
            evidence
                .iter()
                .map(|e| {
                    format!(
                        "{} ({})",
                        e.command,
                        if e.passed { "pass" } else { "fail" }
                    )
                })
                .collect::<Vec<_>>()
                .join("; ")
        };

        IntentService::set_status(store, intent_id, IntentStatus::Achieved)?;
        intent = IntentService::get(store, intent_id)?;

        let subject = subject.unwrap_or(&intent.goal);
        let blast = format!(
            "{} entities / {} packages",
            radius.entity_count,
            radius.packages.len()
        );
        let lease_paths: Vec<_> = mine.iter().flat_map(|l| l.paths.clone()).collect();
        let lease_str = if lease_paths.is_empty() {
            paths.join(", ")
        } else {
            lease_paths.join(", ")
        };

        let trailers = [
            ("Intent", intent.goal.as_str()),
            ("Status", "achieved"),
            ("Session", session_id),
            ("Evidence", evidence_summary.as_str()),
            ("Blast-Radius", blast.as_str()),
            ("Leases", lease_str.as_str()),
            ("Agents", intent.agent_id.as_str()),
        ];

        let commit = git.commit_with_trailers(subject, &trailers, &paths)?;
        let note = serde_json::json!({
            "intent_id": intent_id,
            "session_id": session_id,
            "blast_radius": radius,
            "evidence": evidence,
        });
        let _ = git.add_note(&commit, &note.to_string());

        LeaseService::release_for_intent(store, intent_id)?;
        SessionService::end(store, session_id)?;

        Ok(LandResult {
            commit,
            intent_id: intent_id.to_string(),
            session_id: session_id.to_string(),
            blast_radius_summary: blast,
        })
    }
}

/// Suggest repair after conflict.
#[derive(Debug, Serialize)]
pub struct RepairAdvice {
    pub overlapping_paths: Vec<String>,
    pub overlapping_entities: Vec<String>,
    pub suggestion: String,
}

pub fn repair_advice(result: &MergeCheckResult) -> RepairAdvice {
    RepairAdvice {
        overlapping_paths: result.overlapping_paths.clone(),
        overlapping_entities: result.overlapping_entities.clone(),
        suggestion: if result.textual_clean {
            "Textual merge clean but semantic risk remains. Serialize on overlapping entities, rebase onto latest main, re-run evidence.".into()
        } else {
            "Textual conflict. Rebase/merge target, resolve markers, re-claim leases, re-run merge-check.".into()
        },
    }
}
