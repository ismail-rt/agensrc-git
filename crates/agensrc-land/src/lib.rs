//! Evidence gates, semantic merge-check, blast radius, and land.

use agensrc_core::{
    content_id_json, load_policy, Evidence, IntentStatus, MergeCheckResult, Store,
};
use agensrc_git::GitRepo;
use agensrc_graph::{
    blast_radius, diff_api, diff_contract, diff_signatures, extract_file_diag,
    has_structured_facts, is_contract_path, is_lockfile, language_for,
};
use agensrc_lease::LeaseService;
use agensrc_session::{IntentService, SessionService};

pub mod policy_eval;
pub use policy_eval::{PolicyEvaluation, PolicyFinding};
use anyhow::{bail, Result};
use chrono::Utc;
use serde::Serialize;
use std::fs;
use std::process::Command;

#[derive(Debug, Serialize)]
pub struct LandResult {
    pub commit: String,
    pub intent_id: String,
    pub session_id: String,
    pub blast_radius_summary: String,
    /// Non-blocking policy findings (impact rules and parity set to `warn`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub policy_warnings: Vec<String>,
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
                s.push('…');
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
            provider: None,
            kind: None,
            status: None,
            snapshot: None,
            details: None,
            artifacts: vec![],
            duration_ms: None,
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
        let ours_rev = ours.unwrap_or(&head);
        let paths: Vec<String> = match our_paths {
            Some(p) => p.into_iter().filter(|x| !is_meta_path(x)).collect(),
            None => git
                .diff_name_only_head()
                .unwrap_or_default()
                .into_iter()
                .filter(|x| !is_meta_path(x))
                .collect(),
        };

        let target = match theirs {
            Some(t) => t.to_string(),
            None => git.resolve_target().unwrap_or_else(|_| head.clone()),
        };

        let (textual_clean, _raw) = if theirs.is_some() {
            git.merge_tree_clean(ours_rev, &target)?
        } else {
            // Land path: always check HEAD vs target (3-way)
            git.merge_check_workdir_vs_target(&target)?
        };

        let mut overlapping_paths: Vec<String> = Vec::new();
        let mut overlapping_entities: Vec<String> = Vec::new();
        let mut contract_hits: Vec<String> = Vec::new();
        let mut semantic_risks: Vec<String> = Vec::new();
        let mut breaking_symbols: Vec<String> = Vec::new();
        let mut api_changes: Vec<agensrc_core::ApiChange> = Vec::new();
        let mut analysis_notes: Vec<String> = Vec::new();
        let mut schema_reports: Vec<agensrc_core::SchemaReport> = Vec::new();
        let mut schema_block = false;
        let policy = load_policy(&store.repo);

        // Lease overlaps with other agents
        for lease in store.active_leases()? {
            // Own leases (same agent, same worktree) are never a risk; the same agent id in
            // another worktree is, and shared_read leases do not block edits.
            let mine = lease.worktree_id.is_empty() || lease.worktree_id == store.worktree_id();
            if self_agent.is_some_and(|a| a == lease.agent_id) && mine {
                continue;
            }
            if lease.mode == agensrc_core::LeaseMode::SharedRead {
                continue;
            }
            for p in &paths {
                for lp in &lease.paths {
                    if agensrc_lease::path_overlaps(p, lp) {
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

        // Signature + contract diffs vs merge-base / target
        let base = git.merge_base(ours_rev, &target).unwrap_or_else(|_| head.clone());
        for p in &paths {
            let base_blob = git.show_blob(&base, p)?.unwrap_or_default();
            let ours_blob = if let Ok(text) = fs::read_to_string(store.repo.join(p)) {
                text
            } else {
                git.show_blob(ours_rev, p)?.unwrap_or_default()
            };

            if let Some(lang) = language_for(p).filter(|l| has_structured_facts(l)) {
                // Swift / Kotlin: structured, syntax-level API diff with explicit limits.
                for c in diff_api(p, &base_blob, &ours_blob) {
                    if c.confidence == "inferred" {
                        semantic_risks.push(format!(
                            "{p}: {} `{}` (inferred, not compiler-verified): {}",
                            c.kind, c.symbol, c.detail
                        ));
                    } else if c.severity == "risk" {
                        semantic_risks.push(format!("{p}: {} `{}`: {}", c.kind, c.symbol, c.detail));
                    }
                    api_changes.push(c);
                }
                if !ours_blob.is_empty() {
                    for d in extract_file_diag(p, lang, &ours_blob).1 {
                        analysis_notes.push(format!("{p}:{} {}: {}", d.line, d.code, d.message));
                    }
                }
                let note = format!("{lang} analysis is syntax-level (tree-sitter): overloads, type inference, and call relationships are not compiler-verified; renames are inferred");
                if !analysis_notes.contains(&note) {
                    analysis_notes.push(note);
                }
            }

            if !base_blob.is_empty() || !ours_blob.is_empty() {
                for br in diff_signatures(p, &base_blob, &ours_blob) {
                    // Check if symbol still has callers elsewhere
                    let name = br
                        .split_whitespace()
                        .find(|w| *w != "removed" && *w != "signature" && *w != "changed")
                        .unwrap_or("")
                        .trim_end_matches(':')
                        .to_string();
                    // extract name more carefully
                    let sym = if let Some(rest) = br.split(": removed ").nth(1) {
                        rest.to_string()
                    } else if let Some(rest) = br.split(": signature changed ").nth(1) {
                        rest.split(':').next().unwrap_or(rest).to_string()
                    } else {
                        name
                    };
                    let callers = store.find_entities_by_name(&sym).ok().unwrap_or_default();
                    let external_caller = callers.iter().any(|c| c.path != *p)
                        || store
                            .find_entities_by_name(&sym)
                            .ok()
                            .unwrap_or_default()
                            .iter()
                            .any(|e| {
                                store
                                    .callers_of(&e.id)
                                    .ok()
                                    .unwrap_or_default()
                                    .iter()
                                    .any(|c| c.path != *p)
                            });
                    if external_caller || br.contains("removed") || br.contains("signature changed")
                    {
                        // Always record signature breaks; fail when external callers exist
                        breaking_symbols.push(br.clone());
                        if external_caller {
                            semantic_risks.push(format!("breaking change with external callers: {br}"));
                        } else {
                            semantic_risks.push(format!("breaking signature (no external caller found): {br}"));
                        }
                    }
                }
            }

            if policy.schema_compat != "off" && p.ends_with(".json") {
                use agensrc_graph::schema::{compare, looks_like_schema, Direction, Side};
                if looks_like_schema(p, &base_blob).or_else(|| looks_like_schema(p, &ours_blob)).is_some() {
                    let dir = Direction::parse(&policy.schema_direction).unwrap_or(Direction::Full);
                    let base_read = |q: &str| git.show_blob(&base, q).ok().flatten();
                    let ours_read = |q: &str| {
                        fs::read_to_string(store.repo.join(q))
                            .ok()
                            .or_else(|| git.show_blob(ours_rev, q).ok().flatten())
                    };
                    let mut r = compare(
                        Side { path: p, load: &base_read },
                        Side { path: p, load: &ours_read },
                        dir,
                        p,
                    );
                    r.base = Some(base.clone());
                    match r.outcome.as_str() {
                        "compatible" => {}
                        "breaking" => {
                            semantic_risks.push(format!("schema {p}: breaking change ({} direction)", r.direction));
                            if policy.schema_compat == "block" {
                                schema_block = true;
                            }
                        }
                        other => {
                            semantic_risks.push(format!(
                                "schema {p}: {other} (not verified compatible; run `agensrc schema compatibility --path {p}`)"
                            ));
                            // strict profiles (release) do not accept "could not verify" either
                            if policy.schema_compat == "block" && policy.schema_strict && other != "potentially_breaking" {
                                schema_block = true;
                            }
                        }
                    }
                    if !r.changes.is_empty() {
                        schema_reports.push(r);
                    }
                }
            }

            if is_contract_path(p) {
                if is_lockfile(p) {
                    let breaks = diff_contract(p, &base_blob, &ours_blob);
                    if breaks.is_empty() {
                        // lockfile touch alone is not a hard fail
                        continue;
                    }
                    for b in breaks {
                        contract_hits.push(p.clone());
                        semantic_risks.push(b.detail.clone());
                        breaking_symbols.push(b.detail);
                    }
                } else {
                    contract_hits.push(p.clone());
                    let breaks = diff_contract(p, &base_blob, &ours_blob);
                    if breaks.is_empty() {
                        semantic_risks.push(format!(
                            "contract/shared file changed: {p} (coordinate carefully)"
                        ));
                    } else {
                        for b in breaks {
                            semantic_risks.push(b.detail.clone());
                            breaking_symbols.push(b.detail);
                        }
                    }
                }
            }
        }

        // A schema whose `$ref` target changed must be re-checked even if the schema file itself did not.
        if policy.schema_compat != "off" {
            use agensrc_graph::schema::{compare, discover, local_ref_paths, Direction, Side};
            let dir = Direction::parse(&policy.schema_direction).unwrap_or(Direction::Full);
            let changed: std::collections::HashSet<&str> = paths.iter().map(String::as_str).collect();
            let base_read = |q: &str| git.show_blob(&base, q).ok().flatten();
            let ours_read = |q: &str| {
                fs::read_to_string(store.repo.join(q))
                    .ok()
                    .or_else(|| git.show_blob(ours_rev, q).ok().flatten())
            };
            for s in discover(&store.repo) {
                if changed.contains(s.path.as_str()) {
                    continue; // already compared in the per-path loop
                }
                let ours_text = ours_read(&s.path).unwrap_or_default();
                let refs = local_ref_paths(&s.path, &ours_text);
                let base_text = base_read(&s.path).unwrap_or_default();
                let base_refs = local_ref_paths(&s.path, &base_text);
                let hit = refs
                    .iter()
                    .chain(base_refs.iter())
                    .any(|r| changed.contains(r.as_str()));
                if !hit {
                    continue;
                }
                let mut r = compare(
                    Side {
                        path: &s.path,
                        load: &base_read,
                    },
                    Side {
                        path: &s.path,
                        load: &ours_read,
                    },
                    dir,
                    &s.path,
                );
                r.base = Some(base.clone());
                match r.outcome.as_str() {
                    "compatible" => {}
                    "breaking" => {
                        semantic_risks.push(format!(
                            "schema {}: breaking change ({} direction) after a referenced file changed",
                            s.path, r.direction
                        ));
                        if policy.schema_compat == "block" {
                            schema_block = true;
                        }
                    }
                    other => {
                        semantic_risks.push(format!(
                            "schema {}: {other} after a referenced file changed (not verified compatible)",
                            s.path
                        ));
                        if policy.schema_compat == "block"
                            && policy.schema_strict
                            && other != "potentially_breaking"
                        {
                            schema_block = true;
                        }
                    }
                }
                if !r.changes.is_empty() {
                    schema_reports.push(r);
                }
            }
        }

        // Path intersection with target branch changes
        if let Ok(their_paths) = git.diff_paths_between(&base, &target) {
            for p in &paths {
                if their_paths.contains(p) && !overlapping_paths.contains(p) {
                    overlapping_paths.push(p.clone());
                    semantic_risks.push(format!("both sides touch {p} (vs {target})"));
                }
            }
        }

        let hard_break = breaking_symbols.iter().any(|b| {
            semantic_risks
                .iter()
                .any(|r| r.contains("external callers") && r.contains(b.as_str()))
                || b.contains("proto field")
                || b.contains("OpenAPI")
                || b.contains("prisma field removed")
                || b.contains("major bump")
        });

        let ok = textual_clean
            && overlapping_entities.is_empty()
            && overlapping_paths.is_empty()
            && !hard_break
            && !schema_block;

        Ok(MergeCheckResult {
            textual_clean,
            semantic_risks,
            overlapping_entities,
            overlapping_paths,
            contract_hits,
            breaking_symbols,
            ok,
            api_changes,
            analysis_notes,
            schema_reports,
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
        let policy = load_policy(&store.repo);
        if force && policy.require_agensrc_land && !policy.allow_force {
            bail!("--force denied by policy (allow_force = false)");
        }
        if skip_evidence && policy.require_agensrc_land && !policy.allow_skip_evidence {
            bail!("--skip-evidence denied by policy (allow_skip_evidence = false)");
        }

        let mut intent = IntentService::get(store, intent_id)?;
        let session = SessionService::get(store, session_id)?;
        if session.intent_id != intent.id {
            bail!("session does not belong to intent");
        }

        let paths: Vec<String> = git
            .diff_name_only_head()?
            .into_iter()
            .filter(|p| !is_meta_path(p))
            .collect();
        if paths.is_empty() {
            bail!("nothing to land (no changed paths)");
        }

        let leases = store.active_leases()?;
        let wt = store.worktree_id();
        let mine: Vec<_> = leases
            .iter()
            .filter(|l| {
                l.agent_id == intent.agent_id
                    && l.intent_id == intent_id
                    && (l.worktree_id.is_empty() || l.worktree_id == wt)
            })
            .collect();

        if policy.require_agensrc_land {
            if mine.is_empty() {
                bail!("lease coverage required: claim paths before land");
            }
            for p in &paths {
                if !LeaseService::path_covered_by_leases(p, &mine) && !force {
                    bail!("path {p} not covered by agent leases");
                }
            }
        } else if !mine.is_empty() {
            for p in &paths {
                if !LeaseService::path_covered_by_leases(p, &mine) && !force {
                    bail!("path {p} not covered by agent leases");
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
                "merge-check failed: {:?}. Rebase/serialize or use --force if policy allows.",
                check.semantic_risks
            );
        }

        // Opt-in policy layer: impact rules (evidence requirements) and the parity gate.
        let mut policy_warnings: Vec<String> = Vec::new();
        {
            let eval = policy_eval::evaluate(store, Some(intent_id), &paths)?;
            let relevant: Vec<&PolicyFinding> = eval
                .findings
                .iter()
                // --skip-evidence (only when policy allows it) waives evidence requirements, not parity
                .filter(|f| !(skip_evidence && f.source == "impact_rule"))
                .collect();
            let blocking: Vec<String> = relevant.iter().filter(|f| f.severity == "block").map(|f| f.message.clone()).collect();
            if !blocking.is_empty() && !force {
                bail!(
                    "policy{} blocked land: {}",
                    eval.profile.as_ref().map(|p| format!(" (profile {p})")).unwrap_or_default(),
                    blocking.join(" | ")
                );
            }
            policy_warnings.extend(relevant.iter().filter(|f| f.severity == "warn").map(|f| f.message.clone()));
        }

        if !skip_evidence {
            if !policy.evidence_commands.is_empty() {
                let evs = EvidenceService::run_policy_gates(store, intent_id)?;
                if evs.iter().any(|e| !e.passed) && !force {
                    bail!("evidence gates failed");
                }
            } else if policy.require_agensrc_land {
                // no commands configured — still OK
            }
        }

        let radius = blast_radius(store, &paths)?;
        let evidence = store.evidence_for_intent(intent_id)?;
        let evidence_summary = if evidence.is_empty() {
            "none".to_string()
        } else {
            evidence
                .iter()
                .map(|e| match (&e.provider, &e.kind, &e.status) {
                    (Some(p), Some(k), Some(st)) => {
                        format!("{p}:{k}={st}:{}", &e.id[..8.min(e.id.len())])
                    }
                    _ => format!(
                        "{}:{}:{}",
                        e.command,
                        e.exit_code,
                        &e.id[..8.min(e.id.len())]
                    ),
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

        // Trailers: Intent = id (goal is subject)
        let trailers = [
            ("Intent", intent_id),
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
        git.add_note(&commit, &note.to_string())?;

        LeaseService::release_for_intent(store, intent_id)?;
        SessionService::end(store, session_id)?;

        Ok(LandResult {
            policy_warnings,
            commit,
            intent_id: intent_id.to_string(),
            session_id: session_id.to_string(),
            blast_radius_summary: blast,
        })
    }
}

fn is_meta_path(path: &str) -> bool {
    path.starts_with(".agensrc/")
        || path.starts_with(".cursor/")
        || path.starts_with(".claude/")
        || path == ".agensrc"
        || path == ".cursor"
        || path == ".claude"
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use agensrc_core::Store;
    use agensrc_lease::WaitPolicy;
    use tempfile::tempdir;

    fn init_repo() -> (tempfile::TempDir, Store, GitRepo) {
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
        Command::new("git")
            .args(["config", "core.hooksPath", "/dev/null"])
            .current_dir(path)
            .status()
            .unwrap();
        fs::write(path.join("a.txt"), "base\n").unwrap();
        Command::new("git")
            .args(["add", "."])
            .current_dir(path)
            .status()
            .unwrap();
        Command::new("git")
            .args(["commit", "-m", "init"])
            .current_dir(path)
            .status()
            .unwrap();
        // policy off for tests that need force/skip
        let store = Store::init(path).unwrap();
        fs::write(
            path.join(".agensrc/policy.toml"),
            "require_agensrc_land = true\nblock_bare_git_commit = false\nallow_force = false\nallow_skip_evidence = true\nlease_ttl_secs = 3600\n",
        )
        .unwrap();
        let git = GitRepo::open(path).unwrap();
        (dir, store, git)
    }

    #[test]
    fn land_requires_lease_when_policy_on() {
        let (_dir, store, git) = init_repo();
        let b = IntentService::begin(&store, "g", "agent", vec![], vec![], None, None).unwrap();
        fs::write(store.repo.join("a.txt"), "changed\n").unwrap();
        let err = LandService::land(&store, &git, &b.intent.id, &b.session.id, None, true, false);
        assert!(err.is_err());
        assert!(format!("{:#}", err.unwrap_err()).contains("lease"));
    }

    #[test]
    fn force_denied_by_policy() {
        let (_dir, store, git) = init_repo();
        let b = IntentService::begin(&store, "g", "agent", vec![], vec![], None, None).unwrap();
        LeaseService::claim(
            &store,
            "agent",
            &b.intent.id,
            vec!["a.txt".into()],
            vec![],
            3600,
            WaitPolicy::Fail,
        )
        .unwrap();
        fs::write(store.repo.join("a.txt"), "changed\n").unwrap();
        let err = LandService::land(&store, &git, &b.intent.id, &b.session.id, None, true, true);
        assert!(err.is_err());
        assert!(format!("{:#}", err.unwrap_err()).contains("force"));
    }

    fn commit_all(path: &std::path::Path, msg: &str) {
        Command::new("git").args(["add", "-A"]).current_dir(path).status().unwrap();
        Command::new("git").args(["commit", "-qm", msg]).current_dir(path).status().unwrap();
    }

    fn mobile_break_case(
        base_path: &str,
        base: &str,
        caller_path: &str,
        caller: &str,
        ours: &str,
        expect_kind: &str,
    ) {
        let (_dir, store, git) = init_repo();
        let root = store.repo.clone();
        fs::create_dir_all(root.join(base_path).parent().unwrap()).unwrap();
        fs::create_dir_all(root.join(caller_path).parent().unwrap()).unwrap();
        fs::write(root.join(base_path), base).unwrap();
        fs::write(root.join(caller_path), caller).unwrap();
        commit_all(&root, "base");
        agensrc_graph::GraphIndexer::map_repo(&store).unwrap();
        fs::write(root.join(base_path), ours).unwrap();
        let r = MergeCheckService::check(&store, &git, None, None, None).unwrap();
        assert!(r.textual_clean);
        assert!(!r.ok, "external callers + signature break must fail: {:?}", r.semantic_risks);
        assert!(
            r.api_changes.iter().any(|c| c.kind == expect_kind),
            "missing {expect_kind}: {:?}",
            r.api_changes
        );
        assert!(
            r.analysis_notes.iter().any(|n| n.contains("syntax-level")),
            "analysis limits must be reported: {:?}",
            r.analysis_notes
        );
    }

    #[test]
    fn swift_label_change_with_external_caller_fails_merge_check() {
        mobile_break_case(
            "Sources/Core/Pay.swift",
            "public func charge(amount: Int) -> Int { amount }\n",
            "Sources/App/Checkout.swift",
            "func checkout() -> Int { charge(amount: 10) }\n",
            "public func charge(value: Int) -> Int { value }\n",
            "label_changed",
        );
    }

    #[test]
    fn kotlin_nullability_change_with_external_caller_fails_merge_check() {
        mobile_break_case(
            "core/src/Pay.kt",
            "package pay\n\nfun chargeKt(amount: Int): Int = amount\n",
            "app/src/Checkout.kt",
            "package app\n\nfun checkoutKt(): Int {\n    return chargeKt(10)\n}\n",
            "package pay\n\nfun chargeKt(amount: Int): Int? = amount\n",
            "nullability_changed",
        );
    }

    #[test]
    fn rust_merge_check_json_keys_unchanged() {
        let (_dir, store, git) = init_repo();
        let r = MergeCheckService::check(&store, &git, None, None, None).unwrap();
        let v = serde_json::to_value(&r).unwrap();
        let mut keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            ["breaking_symbols", "contract_hits", "ok", "overlapping_entities", "overlapping_paths", "semantic_risks", "textual_clean"],
            "additive fields must be omitted when empty"
        );
    }
}
