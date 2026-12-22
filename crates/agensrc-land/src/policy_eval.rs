//! Evaluation of the opt-in policy layer: profile defaults, `[[impact]]` rules and the parity gate.
//!
//! Nothing here runs unless the repository's `policy.toml` opts in (a `profile`, `[[impact]]`
//! rules, or `parity`). The legacy policy keys keep their meaning.

use agensrc_core::{load_policy, Evidence, Store};
use agensrc_evidence::{snapshot, status};
use agensrc_parity::{Manifest, Matcher};
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct PolicyFinding {
    /// impact_rule | parity
    pub source: String,
    pub rule: Option<String>,
    /// block | warn
    pub severity: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PolicyEvaluation {
    pub profile: Option<String>,
    pub changed_paths: Vec<String>,
    pub findings: Vec<PolicyFinding>,
    pub blocked: bool,
    /// Problems with the policy file itself and checks that could not run.
    pub notes: Vec<String>,
}

/// Why an evidence requirement `provider:kind` is (not) met for the current tree.
fn requirement_state(req: &str, evidence: &[Evidence], now: &str) -> Result<(), String> {
    let (prov, kind) = req.split_once(':').unwrap_or((req, ""));
    let matching: Vec<&Evidence> = evidence
        .iter()
        .filter(|e| e.provider.as_deref() == Some(prov) && e.kind.as_deref() == Some(kind))
        .collect();
    if matching.is_empty() {
        return Err(format!(
            "no `{req}` evidence recorded for this intent (run `agensrc evidence {prov} {kind}`)"
        ));
    }
    let mut newest: Vec<&&Evidence> = matching.iter().collect();
    newest.sort_by_key(|e| std::cmp::Reverse(e.at));
    let mut reasons = Vec::new();
    for e in newest {
        let st = e.status.as_deref().unwrap_or("");
        let fresh = e.snapshot.as_ref().is_some_and(|s| s.id == now);
        match (status::is_pass(st), fresh) {
            (true, true) => return Ok(()),
            (true, false) => reasons
                .push("a passing run exists but the source changed since (stale)".to_string()),
            (false, _) => reasons.push(format!("latest run was `{st}`")),
        }
    }
    Err(format!(
        "`{req}` is not satisfied: {}",
        reasons.first().cloned().unwrap_or_default()
    ))
}

pub fn evaluate(
    store: &Store,
    intent_id: Option<&str>,
    paths: &[String],
) -> Result<PolicyEvaluation> {
    let policy = load_policy(&store.repo);
    let mut findings = Vec::new();
    let mut notes = policy.policy_warnings.clone();

    if !policy.impact_rules.is_empty() {
        let evidence = match intent_id {
            Some(i) => store.evidence_for_intent(i)?,
            None => {
                notes.push("no intent given: impact rules are evaluated with no evidence".into());
                vec![]
            }
        };
        let now = snapshot::compute(&store.repo)?.id;
        for rule in &policy.impact_rules {
            let matcher = Matcher::new(&rule.paths)?;
            let hits: Vec<&String> = paths.iter().filter(|p| matcher.matches(p)).collect();
            if hits.is_empty() {
                continue;
            }
            let severity = policy.rule_severity(rule);
            for req in &rule.require_evidence {
                if let Err(why) = requirement_state(req, &evidence, &now) {
                    findings.push(PolicyFinding {
                        source: "impact_rule".into(),
                        rule: Some(rule.name.clone()),
                        severity: severity.clone(),
                        message: format!(
                            "rule `{}` ({} changed file(s), e.g. {}): {why}{}",
                            rule.name,
                            hits.len(),
                            hits[0],
                            rule.message
                                .as_ref()
                                .map(|m| format!(" - {m}"))
                                .unwrap_or_default()
                        ),
                    });
                }
            }
        }
    }

    if policy.parity != "off" {
        match Manifest::load(&store.repo) {
            Err(e) => {
                let missing = !store.repo.join(agensrc_parity::MANIFEST_PATH).exists();
                if missing {
                    // Release (`strict`) cannot claim parity without a manifest. Other modes warn.
                    let sev = if policy.parity == "strict" { "block" } else { "warn" };
                    findings.push(PolicyFinding {
                        source: "parity".into(),
                        rule: None,
                        severity: sev.into(),
                        message: "parity is enabled but .agensrc/features.yaml does not exist".into(),
                    });
                } else {
                    findings.push(PolicyFinding {
                        source: "parity".into(),
                        rule: None,
                        severity: if policy.parity == "warn" {
                            "warn"
                        } else {
                            "block"
                        }
                        .into(),
                        message: format!("feature manifest unreadable: {e:#}"),
                    });
                }
            }
            Ok(m) => {
                let files = agensrc_parity::list_files(&store.repo);
                let indexed = store.entity_count().unwrap_or(0) > 0;
                let lookup = |s: &str| {
                    store
                        .find_entities_by_name(s)
                        .map(|v| !v.is_empty())
                        .unwrap_or(false)
                };
                let lookup_ref = if indexed {
                    Some(&lookup as &dyn Fn(&str) -> bool)
                } else {
                    None
                };
                let r = agensrc_parity::status(&m, &files, lookup_ref, None)?;
                for i in &r.issues {
                    let sev = match (i.severity.as_str(), policy.parity.as_str()) {
                        ("error", "block" | "strict") => "block",
                        ("warning", "strict") => "block",
                        _ => "warn",
                    };
                    findings.push(PolicyFinding {
                        source: "parity".into(),
                        rule: Some(i.code.clone()),
                        severity: sev.into(),
                        message: i.message.clone(),
                    });
                }
            }
        }
    }

    let blocked = findings.iter().any(|f| f.severity == "block");
    Ok(PolicyEvaluation {
        profile: policy.profile,
        changed_paths: paths.to_vec(),
        findings,
        blocked,
        notes,
    })
}

impl PolicyEvaluation {
    pub fn render(&self) -> String {
        let mut s = format!(
            "profile: {}\nchanged paths: {}\n",
            self.profile
                .clone()
                .unwrap_or_else(|| "(none: legacy behaviour)".into()),
            self.changed_paths.len()
        );
        for f in &self.findings {
            s.push_str(&format!("  [{}] {}: {}\n", f.severity, f.source, f.message));
        }
        if self.findings.is_empty() {
            s.push_str("  no findings\n");
        }
        for n in &self.notes {
            s.push_str(&format!("  note: {n}\n"));
        }
        s.push_str(if self.blocked {
            "result: BLOCKED\n"
        } else {
            "result: ok\n"
        });
        s
    }
}
