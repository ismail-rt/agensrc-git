//! Gradle evidence provider (Android and JVM): build / test / lint / connected-test.
//!
//! Results are read from the reports Gradle writes (JUnit XML, Android lint XML), accepting only
//! files modified during this run, plus the process exit code. Missing toolchains (no Gradle, no
//! JDK, no adb, no device) are `unavailable`, never success.

use crate::config::EvidenceConfig;
use crate::junit;
use crate::runner::{run_ok, CommandPlan};
use crate::{status, Ctx, ProviderResult};
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use walkdir::WalkDir;

#[derive(Debug, Clone, Default)]
pub struct GradleOverrides {
    pub project_dir: Option<String>,
    pub task: Option<String>,
    pub timeout_secs: Option<u64>,
    pub extra_args: Vec<String>,
}

const SKIP: &[&str] = &[
    ".git",
    "node_modules",
    ".gradle",
    "build",
    ".build",
    "Pods",
    "DerivedData",
    ".agensrc",
];

fn is_gradle_root(dir: &Path) -> bool {
    [
        "settings.gradle",
        "settings.gradle.kts",
        "build.gradle",
        "build.gradle.kts",
    ]
    .iter()
    .any(|f| dir.join(f).exists())
}

/// Locate the Gradle root (a directory with settings/build script), root first, depth <= 3.
pub fn discover_roots(repo: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for e in WalkDir::new(repo)
        .max_depth(3)
        .into_iter()
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            !(e.file_type().is_dir() && SKIP.contains(&n.as_ref()))
        })
        .flatten()
    {
        if e.file_type().is_dir() && is_gradle_root(e.path()) {
            // a subproject directory of an already found root is not a root
            if roots
                .iter()
                .any(|r: &PathBuf| e.path().starts_with(r) && e.path() != r.as_path())
            {
                continue;
            }
            roots.push(e.path().to_path_buf());
        }
    }
    roots
}

pub fn is_android(root: &Path) -> bool {
    for e in WalkDir::new(root)
        .max_depth(3)
        .into_iter()
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            !(e.file_type().is_dir() && SKIP.contains(&n.as_ref()))
        })
        .flatten()
    {
        let n = e.file_name().to_string_lossy();
        if e.file_type().is_file()
            && (n == "build.gradle" || n == "build.gradle.kts" || n == "libs.versions.toml")
        {
            if let Ok(t) = std::fs::read_to_string(e.path()) {
                if t.contains("com.android.")
                    || t.contains("android {")
                    || t.contains("com.android.tools.build")
                {
                    return true;
                }
            }
        }
    }
    false
}

#[derive(Debug, Clone, Serialize)]
pub struct GradleStatus {
    pub available: bool,
    pub reason: Option<String>,
    pub launcher: Option<String>,
    pub roots: Vec<String>,
    pub android: bool,
    pub java: Option<String>,
    pub android_home: Option<String>,
    pub adb: Option<String>,
    pub connected_devices: Vec<String>,
}

fn find_launcher(root: &Path, ctx: &Ctx) -> Option<(String, bool)> {
    let wrapper = root.join("gradlew");
    if wrapper.exists() {
        return Some((wrapper.to_string_lossy().to_string(), true));
    }
    if run_ok(ctx.runner, "gradle", &["--version"], root).is_ok() {
        return Some(("gradle".into(), false));
    }
    None
}

fn android_home() -> Option<String> {
    std::env::var("ANDROID_HOME")
        .ok()
        .or_else(|| std::env::var("ANDROID_SDK_ROOT").ok())
        .filter(|s| !s.is_empty())
}

fn find_adb(ctx: &Ctx) -> Option<String> {
    if let Some(h) = android_home() {
        let p = Path::new(&h).join("platform-tools").join("adb");
        if p.exists() {
            return Some(p.to_string_lossy().to_string());
        }
    }
    run_ok(ctx.runner, "adb", &["version"], ctx.repo)
        .ok()
        .map(|_| "adb".to_string())
}

fn devices(ctx: &Ctx, adb: &str) -> Vec<String> {
    run_ok(ctx.runner, adb, &["devices"], ctx.repo)
        .map(|o| {
            o.lines()
                .skip(1)
                .filter_map(|l| {
                    let mut it = l.split_whitespace();
                    match (it.next(), it.next()) {
                        (Some(id), Some("device")) => Some(id.to_string()),
                        _ => None,
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn status_of(ctx: &Ctx, cfg: &EvidenceConfig) -> GradleStatus {
    let roots = discover_roots(ctx.repo);
    let root = cfg
        .gradle
        .project_dir
        .as_ref()
        .map(|d| ctx.repo.join(d))
        .or_else(|| roots.first().cloned())
        .unwrap_or_else(|| ctx.repo.to_path_buf());
    let launcher = find_launcher(&root, ctx);
    let java = run_ok(ctx.runner, "java", &["-version"], ctx.repo).ok();
    let adb = find_adb(ctx);
    let devs = adb.as_ref().map(|a| devices(ctx, a)).unwrap_or_default();
    let reason = if roots.is_empty() && cfg.gradle.project_dir.is_none() {
        Some("no Gradle project (settings.gradle[.kts] / build.gradle[.kts]) found".to_string())
    } else if launcher.is_none() {
        Some("neither ./gradlew nor `gradle` on PATH".to_string())
    } else {
        None
    };
    GradleStatus {
        available: reason.is_none(),
        reason,
        launcher: launcher.map(|(l, w)| format!("{l}{}", if w { " (wrapper)" } else { "" })),
        roots: roots
            .iter()
            .map(|r| {
                r.strip_prefix(ctx.repo)
                    .unwrap_or(r)
                    .to_string_lossy()
                    .to_string()
            })
            .collect(),
        android: is_android(&root),
        java: java.map(|s| s.lines().next().unwrap_or("").to_string()),
        android_home: android_home(),
        adb,
        connected_devices: devs,
    }
}

fn unavailable(msg: impl Into<String>, info: Value) -> ProviderResult {
    let m = msg.into();
    ProviderResult {
        status: status::UNAVAILABLE.into(),
        summary: m.clone(),
        details: json!({"reason": m, "info": info}),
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

pub fn run(ctx: &Ctx, cfg: &EvidenceConfig, o: &GradleOverrides, kind: &str) -> ProviderResult {
    let roots = discover_roots(ctx.repo);
    let root = match o
        .project_dir
        .clone()
        .or_else(|| cfg.gradle.project_dir.clone())
    {
        Some(d) => ctx.repo.join(d),
        None => match roots.as_slice() {
            [] => return unavailable("no Gradle project found in the repository", json!({})),
            [r] => r.clone(),
            many => {
                // prefer the repo root when it is itself a Gradle root
                if let Some(r) = many.iter().find(|r| r.as_path() == ctx.repo) {
                    r.clone()
                } else {
                    return errored(format!(
                        "ambiguous: several Gradle roots ({}); pass --project-dir or set [gradle].project_dir",
                        many.iter().map(|r| r.strip_prefix(ctx.repo).unwrap_or(r).display().to_string()).collect::<Vec<_>>().join(", ")
                    ));
                }
            }
        },
    };
    if !root.exists() || !is_gradle_root(&root) {
        return errored(format!(
            "{} is not a Gradle project directory",
            root.display()
        ));
    }
    let Some((launcher, wrapper)) = find_launcher(&root, ctx) else {
        return unavailable(
            "Gradle is not available: no ./gradlew in the project and no `gradle` on PATH",
            json!({"searched": [root.join("gradlew").display().to_string(), "gradle (PATH)"]}),
        );
    };
    let android = is_android(&root);

    // connected tests need adb and at least one attached device/emulator
    let mut env_info = json!({});
    if kind == "connected-test" {
        let Some(adb) = find_adb(ctx) else {
            return unavailable(
                "adb not found (set ANDROID_HOME or add platform-tools to PATH)",
                json!({}),
            );
        };
        let devs = devices(ctx, &adb);
        if devs.is_empty() {
            return unavailable(
                "no Android device or emulator is attached (`adb devices` is empty)",
                json!({"adb": adb}),
            );
        }
        env_info = json!({"adb": adb, "devices": devs});
    }

    let task = o
        .task
        .clone()
        .or_else(|| match kind {
            "build" => cfg.gradle.build_task.clone(),
            "test" => cfg.gradle.test_task.clone(),
            "lint" => cfg.gradle.lint_task.clone(),
            "connected-test" => cfg.gradle.connected_task.clone(),
            _ => None,
        })
        .unwrap_or_else(|| default_task(kind, android).to_string());
    if !matches!(kind, "build" | "test" | "lint" | "connected-test") {
        return errored(format!("unknown gradle evidence kind: {kind}"));
    }

    let mut args = vec!["--console=plain".to_string()];
    if matches!(kind, "test" | "lint" | "connected-test") {
        args.push("--continue".into()); // run every module so the report is complete
    }
    args.extend(cfg.gradle.extra_args.iter().cloned());
    args.extend(o.extra_args.iter().cloned());
    args.extend(task.split_whitespace().map(str::to_string));
    let plan = CommandPlan {
        program: launcher.clone(),
        args,
        cwd: root.clone(),
        env: vec![],
        timeout: Duration::from_secs(o.timeout_secs.or(cfg.gradle.timeout_secs).unwrap_or(1800)),
    };
    let started = std::time::SystemTime::now() - Duration::from_secs(1);
    let outcome = ctx.runner.run(&plan);
    let combined = format!("{}\n{}", outcome.stdout, outcome.stderr);
    let mut r = ProviderResult {
        command: plan.display(),
        exit_code: outcome.exit_code.unwrap_or(-1),
        duration_ms: outcome.duration_ms,
        log: combined.clone(),
        ..Default::default()
    };
    let mut details = json!({
        "gradle_root": root.strip_prefix(ctx.repo).unwrap_or(&root).to_string_lossy(),
        "launcher": if wrapper { "wrapper" } else { "gradle on PATH" },
        "task": task, "android": android, "env_withheld": outcome.env_removed, "environment": env_info,
    });
    if let Some(e) = &outcome.spawn_error {
        r.status = status::UNAVAILABLE.into();
        r.summary = format!("could not start Gradle: {e}");
        r.details = details;
        return r;
    }
    if outcome.timed_out {
        r.status = status::TIMED_OUT.into();
        r.summary = format!("gradle {task} timed out after {}s", plan.timeout.as_secs());
        r.details = details;
        return r;
    }
    for needle in [
        "Unable to locate a Java Runtime",
        "JAVA_HOME is not set and no 'java' command",
        "SDK location not found",
        "No Java runtime present",
    ] {
        if combined.contains(needle) {
            r.status = status::UNAVAILABLE.into();
            r.summary = format!("toolchain missing: {needle}");
            details["reason"] = json!(needle);
            r.details = details;
            return r;
        }
    }

    let failed_tasks: Vec<String> = Regex::new(r"> Task (\S+) FAILED")
        .unwrap()
        .captures_iter(&combined)
        .map(|c| c[1].to_string())
        .collect();
    let kt_errors: Vec<String> = combined
        .lines()
        .filter(|l| l.starts_with("e: ") || l.contains(": error:"))
        .take(10)
        .map(|l| l.trim().to_string())
        .collect();
    let wrong = what_went_wrong(&combined);
    details["failed_tasks"] = json!(failed_tasks);
    details["compiler_errors"] = json!(kt_errors);
    if let Some(w) = &wrong {
        details["what_went_wrong"] = json!(w);
    }
    let ok = outcome.exit_code == Some(0) && !combined.contains("BUILD FAILED");

    match kind {
        "build" => {
            if ok {
                r.status = status::BUILD_PASSED.into();
                r.summary = format!("gradle {task} succeeded");
            } else {
                r.status = status::BUILD_FAILED.into();
                r.summary = format!(
                    "gradle {task} failed: {}",
                    failure_text(&failed_tasks, &kt_errors, &wrong)
                );
            }
        }
        "test" | "connected-test" => {
            let (roots_for_reports, markers): (Vec<PathBuf>, &[&str]) = if kind == "test" {
                (vec![root.clone()], &["build/test-results/"])
            } else {
                (
                    vec![root.clone()],
                    &[
                        "androidTest-results/connected",
                        "build/outputs/androidTest-results",
                    ],
                )
            };
            let sum = junit::collect(&roots_for_reports, markers, started);
            details["tests"] = serde_json::to_value(&sum).unwrap();
            if sum.files == 0 {
                if ok {
                    r.status = status::NO_TESTS_RUN.into();
                    r.summary = format!("gradle {task} succeeded but produced no fresh test reports (nothing ran, or the task is up to date); not counted as a pass");
                } else {
                    r.status = status::BUILD_FAILED.into();
                    r.summary = format!(
                        "tests did not run: {}",
                        failure_text(&failed_tasks, &kt_errors, &wrong)
                    );
                }
            } else if sum.failures + sum.errors > 0 {
                r.status = status::TESTS_FAILED.into();
                r.summary = format!(
                    "{} of {} tests failed: {}",
                    sum.failures + sum.errors,
                    sum.tests,
                    sum.failed_cases
                        .iter()
                        .take(5)
                        .map(|c| format!("{}.{}", c.class, c.name))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            } else if sum.tests == 0 || sum.tests == sum.skipped {
                r.status = status::NO_TESTS_RUN.into();
                r.summary = format!("{} test(s), all skipped; not counted as a pass", sum.tests);
            } else if !ok {
                r.status = status::ERROR.into();
                r.summary = "test reports are clean but Gradle exited non-zero".into();
            } else {
                r.status = status::TESTS_PASSED.into();
                r.summary = format!(
                    "{} tests passed ({} skipped)",
                    sum.tests - sum.skipped,
                    sum.skipped
                );
            }
        }
        _ => {
            let sum = junit::collect_lint(&root, started);
            details["lint"] = serde_json::to_value(&sum).unwrap();
            if sum.fatal + sum.errors > 0 {
                r.status = status::LINT_FAILED.into();
                r.summary = format!(
                    "lint: {} error(s), {} warning(s): {}",
                    sum.fatal + sum.errors,
                    sum.warnings,
                    sum.top_errors
                        .iter()
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("; ")
                );
            } else if !ok {
                r.status = status::LINT_FAILED.into();
                r.summary = format!(
                    "gradle {task} failed: {}",
                    failure_text(&failed_tasks, &kt_errors, &wrong)
                );
            } else if sum.files == 0 {
                r.status = status::INCOMPLETE.into();
                r.summary = format!("gradle {task} exited 0 but no lint XML report was found; lint is not verified");
                details["lint"]["verdict_source"] = json!("missing_report");
            } else {
                r.status = status::LINT_PASSED.into();
                r.summary = format!("lint clean of errors ({} warning(s))", sum.warnings);
            }
        }
    }
    r.details = details;
    r
}

pub fn default_task(kind: &str, android: bool) -> &'static str {
    match (kind, android) {
        ("build", true) => "assembleDebug",
        ("build", false) => "assemble",
        ("test", true) => "testDebugUnitTest",
        ("test", false) => "test",
        ("lint", true) => "lintDebug",
        ("lint", false) => "check",
        ("connected-test", _) => "connectedDebugAndroidTest",
        _ => "build",
    }
}

fn what_went_wrong(log: &str) -> Option<String> {
    let i = log.find("* What went wrong:")?;
    let rest = &log[i + "* What went wrong:".len()..];
    let text: Vec<&str> = rest
        .lines()
        .skip(1)
        .take_while(|l| !l.starts_with("* "))
        .take(4)
        .collect();
    let t = text.join(" ").trim().to_string();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

fn failure_text(tasks: &[String], errs: &[String], wrong: &Option<String>) -> String {
    let mut parts = Vec::new();
    if !tasks.is_empty() {
        parts.push(format!("failed task(s) {}", tasks.join(", ")));
    }
    if let Some(e) = errs.first() {
        parts.push(e.clone());
    }
    if let Some(w) = wrong {
        parts.push(w.chars().take(200).collect());
    }
    if parts.is_empty() {
        "see log".into()
    } else {
        parts.join(" — ")
    }
}
