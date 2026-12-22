//! Xcode evidence provider: `xcodebuild` build / test / analyze, parsed from `.xcresult`.
//!
//! Unsupported situations (not macOS, no Xcode, no simulator, no scheme) are **never** reported
//! as success: they yield `unavailable` or `error` with a reason.

use crate::config::EvidenceConfig;
use crate::runner::{run_ok, CommandPlan};
use crate::{status, Ctx, ProviderResult};
use anyhow::{bail, Result};
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use walkdir::WalkDir;

#[derive(Debug, Clone, Default)]
pub struct XcodeOverrides {
    pub workspace: Option<String>,
    pub project: Option<String>,
    pub scheme: Option<String>,
    pub destination: Option<String>,
    pub configuration: Option<String>,
    pub timeout_secs: Option<u64>,
    pub extra_args: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Container {
    /// workspace | project | package
    pub kind: String,
    /// Path relative to the repo root (for `package`: the directory with Package.swift)
    pub path: String,
}

const SKIP_DIRS: &[&str] = &[
    ".git",
    "Pods",
    "Carthage",
    "node_modules",
    ".build",
    "build",
    "DerivedData",
    ".agensrc",
    ".gradle",
    "SourcePackages",
];

/// Find buildable containers under `repo` (depth <= 4), best first.
pub fn discover_containers(repo: &Path) -> Vec<Container> {
    let mut workspaces = Vec::new();
    let mut projects = Vec::new();
    let mut packages = Vec::new();
    for e in WalkDir::new(repo)
        .max_depth(4)
        .into_iter()
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            !(e.file_type().is_dir() && SKIP_DIRS.contains(&n.as_ref()))
        })
        .flatten()
    {
        let name = e.file_name().to_string_lossy().to_string();
        let rel = e.path().strip_prefix(repo).unwrap_or(e.path());
        let rels = rel.to_string_lossy().to_string();
        if name.ends_with(".xcworkspace") && !rels.contains(".xcodeproj/") {
            workspaces.push(Container {
                kind: "workspace".into(),
                path: rels,
            });
        } else if name.ends_with(".xcodeproj") {
            projects.push(Container {
                kind: "project".into(),
                path: rels,
            });
        } else if name == "Package.swift" {
            let dir = rel
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            packages.push(Container {
                kind: "package".into(),
                path: dir,
            });
        }
    }
    // a workspace normally wraps the sibling project; prefer it
    workspaces.extend(projects);
    workspaces.extend(packages);
    workspaces
}

fn pick_container(repo: &Path, cfg: &EvidenceConfig, o: &XcodeOverrides) -> Result<Container> {
    if let Some(w) = o.workspace.clone().or_else(|| cfg.xcode.workspace.clone()) {
        return Ok(Container {
            kind: "workspace".into(),
            path: w,
        });
    }
    if let Some(p) = o.project.clone().or_else(|| cfg.xcode.project.clone()) {
        return Ok(Container {
            kind: "project".into(),
            path: p,
        });
    }
    let found = discover_containers(repo);
    // keep only the best kind present; several of the same kind is ambiguous
    let Some(first) = found.first() else {
        bail!("no .xcworkspace, .xcodeproj or Package.swift found (set [xcode] in .agensrc/evidence.toml)");
    };
    let same: Vec<&Container> = found.iter().filter(|c| c.kind == first.kind).collect();
    if same.len() > 1 {
        bail!(
            "ambiguous: {} candidate {}s ({}); pass --{} or set [xcode] in .agensrc/evidence.toml",
            same.len(),
            first.kind,
            same.iter()
                .map(|c| c.path.clone())
                .collect::<Vec<_>>()
                .join(", "),
            if first.kind == "workspace" {
                "workspace"
            } else {
                "project"
            }
        );
    }
    Ok(first.clone())
}

fn container_args(c: &Container) -> Vec<String> {
    match c.kind.as_str() {
        "workspace" => vec!["-workspace".into(), c.path.clone()],
        "project" => vec!["-project".into(), c.path.clone()],
        _ => vec![],
    }
}

fn container_cwd(repo: &Path, c: &Container) -> PathBuf {
    if c.kind == "package" {
        repo.join(&c.path)
    } else {
        repo.to_path_buf()
    }
}

fn simulators(ctx: &Ctx) -> Vec<(String, String, String)> {
    // (udid, name, runtime) of available iPhone/iPad simulators, newest runtime first
    let Ok(out) = run_ok(
        ctx.runner,
        "xcrun",
        &["simctl", "list", "devices", "available", "--json"],
        ctx.repo,
    ) else {
        return vec![];
    };
    let Ok(v) = serde_json::from_str::<Value>(&out) else {
        return vec![];
    };
    let mut rows = Vec::new();
    if let Some(map) = v["devices"].as_object() {
        for (rt, devs) in map {
            for d in devs.as_array().into_iter().flatten() {
                if d["isAvailable"].as_bool().unwrap_or(false) {
                    rows.push((
                        d["udid"].as_str().unwrap_or("").to_string(),
                        d["name"].as_str().unwrap_or("").to_string(),
                        rt.clone(),
                    ));
                }
            }
        }
    }
    rows.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.cmp(&b.1)));
    rows
}

#[derive(Debug, Clone, Serialize)]
pub struct XcodeStatus {
    pub available: bool,
    pub reason: Option<String>,
    pub xcode_version: Option<String>,
    pub developer_dir: Option<String>,
    pub simulators_available: usize,
    pub containers: Vec<Container>,
    pub configured_scheme: Option<String>,
}

pub fn status_of(ctx: &Ctx, cfg: &EvidenceConfig) -> XcodeStatus {
    let mut st = XcodeStatus {
        available: false,
        reason: None,
        xcode_version: None,
        developer_dir: None,
        simulators_available: 0,
        containers: discover_containers(ctx.repo),
        configured_scheme: cfg.xcode.scheme.clone(),
    };
    if !cfg!(target_os = "macos") && !ctx.assume_macos {
        st.reason = Some("Xcode evidence requires macOS".into());
        return st;
    }
    match run_ok(ctx.runner, "xcodebuild", &["-version"], ctx.repo) {
        Ok(v) => {
            st.available = true;
            st.xcode_version = Some(v.lines().take(2).collect::<Vec<_>>().join(" / "));
        }
        Err(e) => {
            st.reason = Some(format!("xcodebuild not usable: {e}"));
            return st;
        }
    }
    st.developer_dir = run_ok(ctx.runner, "xcode-select", &["-p"], ctx.repo)
        .ok()
        .map(|s| s.trim().to_string());
    st.simulators_available = simulators(ctx).len();
    st
}

fn unavailable(msg: impl Into<String>, extra: Value) -> ProviderResult {
    let m = msg.into();
    ProviderResult {
        status: status::UNAVAILABLE.into(),
        summary: m.clone(),
        details: json!({"reason": m, "info": extra}),
        ..Default::default()
    }
}

fn errored(msg: impl Into<String>) -> ProviderResult {
    let m = msg.into();
    ProviderResult {
        status: status::ERROR.into(),
        summary: m.clone(),
        details: json!({"reason": m}),
        ..Default::default()
    }
}

fn resolve_scheme(
    ctx: &Ctx,
    c: &Container,
    cfg: &EvidenceConfig,
    o: &XcodeOverrides,
) -> Result<String> {
    if let Some(s) = o.scheme.clone().or_else(|| cfg.xcode.scheme.clone()) {
        return Ok(s);
    }
    let mut args: Vec<String> = vec!["-list".into(), "-json".into()];
    args.extend(container_args(c));
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = run_ok(ctx.runner, "xcodebuild", &a, &container_cwd(ctx.repo, c))?;
    let v: Value = serde_json::from_str(out.trim())?;
    let schemes: Vec<String> = ["workspace", "project"]
        .iter()
        .flat_map(|k| v[k]["schemes"].as_array().cloned().unwrap_or_default())
        .filter_map(|s| s.as_str().map(str::to_string))
        .collect();
    // Swift packages expose both `Name` and `Name-Package`; the latter builds everything
    let plain: Vec<&String> = schemes
        .iter()
        .filter(|s| !s.ends_with("-Package"))
        .collect();
    match (schemes.len(), plain.len()) {
        (0, _) => bail!("no schemes found in {}", c.path),
        (1, _) => Ok(schemes[0].clone()),
        (_, 1) => Ok(plain[0].clone()),
        _ => bail!(
            "multiple schemes ({}); pass --scheme or set [xcode].scheme",
            schemes.join(", ")
        ),
    }
}

fn resolve_destination(
    ctx: &Ctx,
    cfg: &EvidenceConfig,
    o: &XcodeOverrides,
    kind: &str,
) -> Result<(String, Value), Box<ProviderResult>> {
    if let Some(d) = o
        .destination
        .clone()
        .or_else(|| cfg.xcode.destination.clone())
    {
        if d.contains("Simulator")
            && kind != "build"
            && !d.contains("generic/")
            && simulators(ctx).is_empty()
        {
            return Err(Box::new(unavailable(
                "no iOS simulator is installed/available on this machine",
                json!({"destination": d}),
            )));
        }
        return Ok((d.clone(), json!({"destination": d, "source": "config"})));
    }
    if kind == "build" || kind == "analyze" {
        // compile without needing a booted/installed simulator runtime
        return Ok((
            "generic/platform=iOS Simulator".into(),
            json!({"destination": "generic/platform=iOS Simulator", "source": "default"}),
        ));
    }
    let sims = simulators(ctx);
    let Some((udid, name, rt)) = sims.into_iter().find(|(_, n, _)| n.contains("iPhone")) else {
        return Err(Box::new(unavailable(
            "no iPhone simulator available to run tests (pass --destination or install a simulator runtime)",
            json!({}),
        )));
    };
    let d = format!("platform=iOS Simulator,id={udid}");
    Ok((
        d.clone(),
        json!({"destination": d, "name": name, "runtime": rt, "source": "first available iPhone simulator"}),
    ))
}

pub fn run(ctx: &Ctx, cfg: &EvidenceConfig, o: &XcodeOverrides, kind: &str) -> ProviderResult {
    if !cfg!(target_os = "macos") && !ctx.assume_macos {
        return unavailable(
            "Xcode evidence requires macOS",
            json!({"os": std::env::consts::OS}),
        );
    }
    if let Err(e) = run_ok(ctx.runner, "xcodebuild", &["-version"], ctx.repo) {
        return unavailable(format!("xcodebuild is not available: {e}"), json!({}));
    }
    let container = match pick_container(ctx.repo, cfg, o) {
        Ok(c) => c,
        Err(e) => return errored(e.to_string()),
    };
    let scheme = match resolve_scheme(ctx, &container, cfg, o) {
        Ok(s) => s,
        Err(e) => return errored(format!("cannot choose a scheme: {e}")),
    };
    let (destination, dest_info) = match resolve_destination(ctx, cfg, o, kind) {
        Ok(d) => d,
        Err(r) => return *r,
    };

    let xcresult = ctx.cache.join(format!("{}.xcresult", ctx.run_id));
    let _ = std::fs::remove_dir_all(&xcresult);
    let action = match kind {
        "build" => "build",
        "test" => "test",
        "analyze" => "analyze",
        other => return errored(format!("unknown xcode evidence kind: {other}")),
    };
    let mut args: Vec<String> = container_args(&container);
    args.extend([
        "-scheme".into(),
        scheme.clone(),
        "-destination".into(),
        destination.clone(),
    ]);
    if let Some(c) = o
        .configuration
        .clone()
        .or_else(|| cfg.xcode.configuration.clone())
    {
        args.extend(["-configuration".into(), c]);
    }
    args.extend([
        "-resultBundlePath".into(),
        xcresult.to_string_lossy().into(),
    ]);
    // never sign, never touch keychains or provisioning
    args.push("CODE_SIGNING_ALLOWED=NO".into());
    args.extend(cfg.xcode.extra_args.iter().cloned());
    args.extend(o.extra_args.iter().cloned());
    args.push(action.into());

    let plan = CommandPlan {
        program: "xcodebuild".into(),
        args,
        cwd: container_cwd(ctx.repo, &container),
        env: vec![],
        timeout: Duration::from_secs(o.timeout_secs.or(cfg.xcode.timeout_secs).unwrap_or(1800)),
    };
    let outcome = ctx.runner.run(&plan);
    let command = plan.display();

    if let Some(e) = &outcome.spawn_error {
        return unavailable(format!("could not start xcodebuild: {e}"), json!({}));
    }
    let combined = format!("{}\n{}", outcome.stdout, outcome.stderr);
    let mut details = json!({
        "container": container, "scheme": scheme, "destination": dest_info,
        "env_withheld": outcome.env_removed,
    });
    let mut artifacts = Vec::new();
    let has_bundle = xcresult.exists();
    if has_bundle {
        artifacts.push(
            xcresult
                .strip_prefix(ctx.repo)
                .unwrap_or(&xcresult)
                .to_string_lossy()
                .to_string(),
        );
    }

    let mut r = ProviderResult {
        command,
        exit_code: outcome.exit_code.unwrap_or(-1),
        duration_ms: outcome.duration_ms,
        log: combined.clone(),
        artifacts,
        ..Default::default()
    };

    if outcome.timed_out {
        r.status = status::TIMED_OUT.into();
        r.summary = format!(
            "xcodebuild {action} timed out after {}s",
            plan.timeout.as_secs()
        );
        r.details = details;
        return r;
    }

    // Preflight failures that are about the environment, not the code
    for (needle, why) in [
        (
            "Unable to find a destination matching",
            "the requested destination does not exist on this machine",
        ),
        (
            "xcode-select: error: tool 'xcodebuild' requires Xcode",
            "full Xcode is not selected (xcode-select)",
        ),
        (
            "You have not agreed to the Xcode license",
            "the Xcode license has not been accepted",
        ),
    ] {
        if combined.contains(needle) && !has_bundle {
            r.status = status::UNAVAILABLE.into();
            r.summary = format!("{why}: {}", first_line_with(&combined, needle));
            details["reason"] = json!(why);
            r.details = details;
            return r;
        }
    }

    let build = if has_bundle {
        xcresult_json(ctx, &["get", "build-results"], &xcresult)
    } else {
        None
    };
    let (b_errors, b_warnings, b_analyzer, b_status) = match &build {
        Some(b) => (
            b["errorCount"].as_u64().unwrap_or(0),
            b["warningCount"].as_u64().unwrap_or(0),
            b["analyzerWarningCount"].as_u64().unwrap_or(0),
            b["status"].as_str().unwrap_or("").to_string(),
        ),
        None => {
            let e = combined.lines().filter(|l| l.contains(": error:")).count() as u64;
            let w = combined
                .lines()
                .filter(|l| l.contains(": warning:"))
                .count() as u64;
            (e, w, 0, String::new())
        }
    };
    let build_issues: Vec<Value> = build
        .as_ref()
        .and_then(|b| b["errors"].as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .take(20)
        .map(|e| {
            json!({
                "message": e["message"],
                "type": e["issueType"],
                "location": e["sourceURL"].as_str().map(clean_location),
            })
        })
        .collect();
    details["build"] = json!({
        "errors": b_errors, "warnings": b_warnings, "analyzer_warnings": b_analyzer,
        "status": b_status, "issues": build_issues, "parsed_from": if build.is_some() { "xcresult" } else { "stdout" },
    });

    let compile_failed = b_errors > 0 || b_status == "failed";
    let exit_ok = outcome.exit_code == Some(0);

    match kind {
        "build" => {
            if exit_ok && b_errors == 0 {
                r.status = status::BUILD_PASSED.into();
                r.summary = format!("build succeeded ({b_warnings} warnings) for scheme {scheme}");
            } else {
                r.status = status::BUILD_FAILED.into();
                r.summary = format!(
                    "build failed: {b_errors} error(s): {}",
                    issue_summary(&build_issues, &combined)
                );
            }
        }
        "analyze" => {
            if (!exit_ok && b_errors > 0) || compile_failed {
                r.status = status::BUILD_FAILED.into();
                r.summary = format!(
                    "analysis could not run, build failed: {}",
                    issue_summary(&build_issues, &combined)
                );
            } else if b_analyzer > 0 {
                r.status = status::ANALYSIS_ISSUES.into();
                r.summary = format!("static analyzer reported {b_analyzer} issue(s)");
            } else if exit_ok && build.is_none() {
                r.status = status::INCOMPLETE.into();
                r.summary = "analyze exited 0 but no .xcresult was parsed; analyzer result is not verified".into();
            } else if exit_ok {
                r.status = status::ANALYSIS_CLEAN.into();
                r.summary = "static analyzer reported no issues".into();
            } else {
                r.status = status::ERROR.into();
                r.summary = format!(
                    "xcodebuild analyze exited {:?} without a result bundle",
                    outcome.exit_code
                );
            }
        }
        _ => {
            let summary = if has_bundle {
                xcresult_json(ctx, &["get", "test-results", "summary"], &xcresult)
            } else {
                None
            };
            match summary {
                Some(s) => {
                    let passed = s["passedTests"].as_u64().unwrap_or(0);
                    let failed = s["failedTests"].as_u64().unwrap_or(0);
                    let skipped = s["skippedTests"].as_u64().unwrap_or(0);
                    let total = s["totalTestCount"]
                        .as_u64()
                        .unwrap_or(passed + failed + skipped);
                    let failures: Vec<Value> = s["testFailures"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .take(30)
                        .map(|f| json!({"test": f["testIdentifierString"], "message": f["failureText"]}))
                        .collect();
                    details["tests"] = json!({
                        "total": total, "passed": passed, "failed": failed, "skipped": skipped,
                        "result": s["result"], "failures": failures,
                        "devices": s["devicesAndConfigurations"].as_array().map(|a| a.iter().map(|d| d["device"]["deviceName"].clone()).collect::<Vec<_>>()),
                    });
                    if failed > 0 {
                        r.status = status::TESTS_FAILED.into();
                        r.summary = format!(
                            "{failed} of {total} tests failed: {}",
                            failures
                                .iter()
                                .filter_map(|f| f["test"].as_str())
                                .take(5)
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                    } else if passed == 0 {
                        r.status = status::NO_TESTS_RUN.into();
                        r.summary =
                            format!("no tests ran ({skipped} skipped); not counted as a pass");
                    } else if !exit_ok {
                        r.status = status::ERROR.into();
                        r.summary = format!(
                            "tests reported passing but xcodebuild exited {:?}",
                            outcome.exit_code
                        );
                    } else {
                        r.status = status::TESTS_PASSED.into();
                        r.summary = format!("{passed} tests passed ({skipped} skipped)");
                    }
                }
                None => {
                    // No test summary: either the build failed before testing, or no bundle
                    if b_errors > 0 || !exit_ok {
                        r.status = status::BUILD_FAILED.into();
                        r.summary = format!(
                            "tests did not run, build failed: {}",
                            issue_summary(&build_issues, &combined)
                        );
                    } else {
                        r.status = status::NO_TESTS_RUN.into();
                        r.summary = "xcodebuild exited 0 but produced no test results".into();
                    }
                }
            }
        }
    }
    r.details = details;
    r
}

fn xcresult_json(ctx: &Ctx, sub: &[&str], path: &Path) -> Option<Value> {
    let mut args: Vec<&str> = vec!["xcresulttool"];
    args.extend_from_slice(sub);
    let p = path.to_string_lossy().to_string();
    args.extend(["--path", &p, "--compact"]);
    let out = run_ok(ctx.runner, "xcrun", &args, ctx.repo).ok()?;
    serde_json::from_str(out.trim()).ok()
}

fn clean_location(url: &str) -> String {
    let u = url.strip_prefix("file://").unwrap_or(url);
    let (path, frag) = u.split_once('#').unwrap_or((u, ""));
    let line = Regex::new(r"StartingLineNumber=(\d+)")
        .unwrap()
        .captures(frag)
        .map(|c| c[1].to_string());
    match line {
        Some(l) => format!("{path}:{l}"),
        None => path.to_string(),
    }
}

fn issue_summary(issues: &[Value], log: &str) -> String {
    let msgs: Vec<String> = issues
        .iter()
        .filter_map(|i| i["message"].as_str().map(str::to_string))
        .take(3)
        .collect();
    if !msgs.is_empty() {
        return msgs.join("; ");
    }
    log.lines()
        .filter(|l| l.contains(": error:"))
        .take(3)
        .map(|l| l.trim().to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

fn first_line_with(text: &str, needle: &str) -> String {
    text.lines()
        .find(|l| l.contains(needle))
        .unwrap_or("")
        .trim()
        .to_string()
}
