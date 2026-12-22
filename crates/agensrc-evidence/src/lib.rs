//! Evidence providers (Xcode, Gradle) that bind build/test/lint results to a source snapshot.
//!
//! Honesty rules, enforced by [`status`] and tested:
//! - only `build_passed`, `tests_passed`, `analysis_clean`, `lint_passed` count as a pass;
//! - `unavailable` (missing toolchain/device), `skipped`, `no_tests_run` and `stale` are
//!   **not verification**; the CLI exits 3 for them;
//! - evidence is tied to a [`SnapshotRef`]; if the tree changes afterwards it reads as `stale`.

pub mod config;
pub mod gradle;
pub mod junit;
pub mod redact;
pub mod runner;
pub mod snapshot;
pub mod xcode;

use agensrc_core::{content_id_json, Evidence, SnapshotRef, Store};
use anyhow::{bail, Result};
use chrono::Utc;
use config::EvidenceConfig;
use runner::{CommandRunner, SystemRunner};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub mod status {
    pub const BUILD_PASSED: &str = "build_passed";
    pub const BUILD_FAILED: &str = "build_failed";
    pub const TESTS_PASSED: &str = "tests_passed";
    pub const TESTS_FAILED: &str = "tests_failed";
    pub const ANALYSIS_CLEAN: &str = "analysis_clean";
    pub const ANALYSIS_ISSUES: &str = "analysis_issues";
    pub const LINT_PASSED: &str = "lint_passed";
    pub const LINT_FAILED: &str = "lint_failed";
    /// Tests were requested but none executed. Never a pass.
    pub const NO_TESTS_RUN: &str = "no_tests_run";
    /// The toolchain/device/runtime needed is missing. Never a pass.
    pub const UNAVAILABLE: &str = "unavailable";
    pub const SKIPPED: &str = "skipped";
    pub const TIMED_OUT: &str = "timed_out";
    pub const ERROR: &str = "error";
    /// The source tree changed after (or during) the run.
    pub const STALE: &str = "stale";
    /// The run finished but the report needed to verify it was missing. Never a pass.
    pub const INCOMPLETE: &str = "incomplete";

    pub fn is_pass(s: &str) -> bool {
        matches!(
            s,
            BUILD_PASSED | TESTS_PASSED | ANALYSIS_CLEAN | LINT_PASSED
        )
    }

    /// CLI exit class: 0 pass, 1 failed, 3 not verified.
    pub fn exit_code(s: &str) -> i32 {
        if is_pass(s) {
            0
        } else if matches!(s, UNAVAILABLE | SKIPPED | NO_TESTS_RUN | STALE | INCOMPLETE) {
            3
        } else {
            1
        }
    }
}

/// Inputs shared by providers.
pub struct Ctx<'a> {
    pub repo: &'a Path,
    pub runner: &'a dyn CommandRunner,
    pub run_id: String,
    pub cache: PathBuf,
    /// Tests only: pretend to be macOS so scripted Xcode runs work on any host.
    pub assume_macos: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ProviderResult {
    pub status: String,
    pub summary: String,
    pub details: Value,
    pub command: String,
    pub exit_code: i32,
    pub duration_ms: u64,
    pub artifacts: Vec<String>,
    /// Full (unredacted) output; redacted before it is written anywhere.
    pub log: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Xcode,
    Gradle,
}

impl Provider {
    pub fn as_str(&self) -> &'static str {
        match self {
            Provider::Xcode => "xcode",
            Provider::Gradle => "gradle",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    /// Intent to attach to. `None` + `record` resolves to the latest open intent.
    pub intent_id: Option<String>,
    /// Persist the evidence record (default true in the CLI).
    pub record: bool,
    pub xcode: xcode::XcodeOverrides,
    pub gradle: gradle::GradleOverrides,
    pub assume_macos: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvidenceView {
    #[serde(flatten)]
    pub evidence: Evidence,
    /// `fresh` (same snapshot as now), `stale`, or `unknown` (no snapshot recorded).
    pub freshness: String,
    /// True only for a pass status that is also fresh.
    pub verified: bool,
}

fn resolve_intent(store: &Store, id: Option<String>) -> Result<String> {
    if let Some(i) = id {
        return Ok(i);
    }
    let mut open: Vec<_> = store
        .list_intents()?
        .into_iter()
        .filter(|i| i.status == agensrc_core::IntentStatus::Open)
        .collect();
    open.sort_by_key(|i| std::cmp::Reverse(i.updated_at));
    match open.first() {
        Some(i) => Ok(i.id.clone()),
        None => bail!(
            "no --intent given and no open intent to attach to (use --no-record for an ad-hoc run)"
        ),
    }
}

/// Run one provider action against the working tree and (optionally) record the evidence.
pub fn run(store: &Store, provider: Provider, kind: &str, opts: &RunOptions) -> Result<Evidence> {
    run_with(store, &SystemRunner, provider, kind, opts)
}

pub fn run_with(
    store: &Store,
    runner: &dyn CommandRunner,
    provider: Provider,
    kind: &str,
    opts: &RunOptions,
) -> Result<Evidence> {
    let repo = store.repo.as_path();
    let cfg = EvidenceConfig::load(repo)?;
    let intent_id = if opts.record {
        resolve_intent(store, opts.intent_id.clone())?
    } else {
        opts.intent_id.clone().unwrap_or_else(|| "adhoc".into())
    };
    let run_id = format!(
        "{}-{}",
        provider.as_str(),
        Utc::now().format("%Y%m%dT%H%M%S%3f")
    );
    let cache = repo.join(".agensrc").join("cache").join("evidence");
    std::fs::create_dir_all(&cache)?;
    let ctx = Ctx {
        repo,
        runner,
        run_id: run_id.clone(),
        cache: cache.clone(),
        assume_macos: opts.assume_macos,
    };

    let before = snapshot::compute(repo)?;
    let mut res = match provider {
        Provider::Xcode => xcode::run(&ctx, &cfg, &opts.xcode, kind),
        Provider::Gradle => gradle::run(&ctx, &cfg, &opts.gradle, kind),
    };
    let after = snapshot::compute(repo)?;
    let changed_during_run = after.id != before.id;
    let mut details = if res.details.is_null() {
        json!({})
    } else {
        res.details.clone()
    };
    if changed_during_run && status::is_pass(&res.status) {
        details["status_before_stale"] = json!(res.status);
        details["snapshot_changed_during_run"] = json!(true);
        res.status = status::STALE.into();
        res.summary = format!(
            "source changed while the run was in progress; result not bound to a snapshot ({})",
            res.summary
        );
    }
    details["snapshot_after"] = json!(after.id);

    // Redacted full log kept locally (never committed: .agensrc/cache is local state)
    let mut artifacts = res.artifacts.clone();
    if !res.log.trim().is_empty() {
        let log_path = cache.join(format!("{run_id}.log"));
        std::fs::write(&log_path, redact::redact(&res.log))?;
        artifacts.push(
            log_path
                .strip_prefix(repo)
                .unwrap_or(&log_path)
                .to_string_lossy()
                .to_string(),
        );
    }
    let mut summary = redact::redact(&res.summary);
    if summary.len() > 2000 {
        summary.truncate(2000);
        summary.push('…');
    }
    let details = redact_value(details);

    let mut ev = Evidence {
        id: String::new(),
        intent_id,
        command: redact::redact(if res.command.is_empty() {
            &run_id
        } else {
            &res.command
        }),
        exit_code: res.exit_code,
        passed: status::is_pass(&res.status),
        summary,
        at: Utc::now(),
        provider: Some(provider.as_str().into()),
        kind: Some(kind.into()),
        status: Some(res.status.clone()),
        snapshot: Some(before),
        details: Some(details),
        artifacts,
        duration_ms: Some(res.duration_ms),
    };
    ev.id = content_id_json(&ev)?;
    if opts.record {
        store.put_evidence(&ev)?;
    }
    Ok(ev)
}

fn redact_value(v: Value) -> Value {
    match v {
        Value::String(s) => Value::String(redact::redact(&s)),
        Value::Array(a) => Value::Array(a.into_iter().map(redact_value).collect()),
        Value::Object(m) => {
            Value::Object(m.into_iter().map(|(k, v)| (k, redact_value(v))).collect())
        }
        other => other,
    }
}

/// Evidence for an intent with freshness computed against the current working tree.
pub fn list(store: &Store, intent_id: &str) -> Result<Vec<EvidenceView>> {
    let now = snapshot::compute(&store.repo)?;
    let mut rows: Vec<Evidence> = store.evidence_for_intent(intent_id)?;
    rows.sort_by_key(|e| e.at);
    Ok(rows.into_iter().map(|e| view(e, &now)).collect())
}

pub fn view(e: Evidence, now: &SnapshotRef) -> EvidenceView {
    let freshness = match &e.snapshot {
        None => "unknown",
        Some(s) if s.id == now.id => "fresh",
        Some(_) => "stale",
    };
    let verified = e.status.as_deref().is_some_and(status::is_pass) && freshness == "fresh";
    EvidenceView {
        freshness: freshness.into(),
        verified,
        evidence: e,
    }
}

pub fn xcode_status(store: &Store, runner: &dyn CommandRunner) -> Result<xcode::XcodeStatus> {
    let cfg = EvidenceConfig::load(&store.repo)?;
    let ctx = Ctx {
        repo: &store.repo,
        runner,
        run_id: "status".into(),
        cache: store.repo.join(".agensrc/cache/evidence"),
        assume_macos: false,
    };
    Ok(xcode::status_of(&ctx, &cfg))
}

pub fn gradle_status(store: &Store, runner: &dyn CommandRunner) -> Result<gradle::GradleStatus> {
    let cfg = EvidenceConfig::load(&store.repo)?;
    let ctx = Ctx {
        repo: &store.repo,
        runner,
        run_id: "status".into(),
        cache: store.repo.join(".agensrc/cache/evidence"),
        assume_macos: false,
    };
    Ok(gradle::status_of(&ctx, &cfg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_four_statuses_pass() {
        for s in [
            "build_passed",
            "tests_passed",
            "analysis_clean",
            "lint_passed",
        ] {
            assert!(status::is_pass(s) && status::exit_code(s) == 0);
        }
        for s in [
            "build_failed",
            "tests_failed",
            "analysis_issues",
            "lint_failed",
            "no_tests_run",
            "unavailable",
            "skipped",
            "timed_out",
            "error",
            "stale",
            "incomplete",
            "nonsense",
        ] {
            assert!(!status::is_pass(s), "{s}");
        }
        assert_eq!(status::exit_code("unavailable"), 3);
        assert_eq!(status::exit_code("no_tests_run"), 3);
        assert_eq!(status::exit_code("skipped"), 3);
        assert_eq!(status::exit_code("incomplete"), 3);
        assert_eq!(status::exit_code("build_failed"), 1);
    }
}
