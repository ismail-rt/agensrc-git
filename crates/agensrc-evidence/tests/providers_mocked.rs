//! MOCKED provider tests.
//!
//! Every test here drives the Xcode/Gradle providers through `ScriptedRunner`: no real
//! `xcodebuild` or `gradle` runs. They verify agensrc's *interpretation* of tool output (status
//! classification, honesty rules, freshness, redaction), not that any real toolchain works.
//! Real-toolchain coverage lives in `crates/agensrc/tests/evidence_cli.rs` and is gated on the
//! toolchain being installed.

use agensrc_core::Store;
use agensrc_evidence::runner::{CommandPlan, Outcome, ScriptedRunner};
use agensrc_evidence::status;
use agensrc_evidence::{run_with, Provider, RunOptions};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

fn git(dir: &Path, args: &[&str]) {
    assert!(Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
}

fn repo(files: &[(&str, &str)]) -> (tempfile::TempDir, Store) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    git(p, &["init", "-q", "-b", "main"]);
    git(p, &["config", "user.email", "t@t"]);
    git(p, &["config", "user.name", "t"]);
    std::fs::write(p.join(".gitignore"), "build/\n.build/\n").unwrap();
    for (f, c) in files {
        let path = p.join(f);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, c).unwrap();
    }
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "i"]);
    let store = Store::init(p).unwrap();
    (d, store)
}

fn opts() -> RunOptions {
    RunOptions {
        record: false,
        ..Default::default()
    }
}

fn ok(stdout: &str) -> Outcome {
    Outcome {
        exit_code: Some(0),
        stdout: stdout.into(),
        ..Default::default()
    }
}

fn exit(code: i32, stdout: &str) -> Outcome {
    Outcome {
        exit_code: Some(code),
        stdout: stdout.into(),
        ..Default::default()
    }
}

fn missing() -> Outcome {
    Outcome {
        spawn_error: Some("No such file or directory".into()),
        ..Default::default()
    }
}

fn junit(cases: &[(&str, bool)]) -> String {
    let mut s = String::from("<?xml version=\"1.0\"?><testsuite name=\"s\">");
    for (n, pass) in cases {
        if *pass {
            s += &format!("<testcase name=\"{n}\" classname=\"com.x.T\" time=\"0.1\"/>");
        } else {
            s += &format!("<testcase name=\"{n}\" classname=\"com.x.T\"><failure message=\"expected 1 but was 2\">trace</failure></testcase>");
        }
    }
    s + "</testsuite>"
}

const ANDROID_LIB: &[(&str, &str)] = &[
    ("settings.gradle.kts", "include(\":app\")\n"),
    ("gradlew", "#!/bin/sh\n"),
    (
        "build.gradle.kts",
        "plugins { id(\"com.android.application\") }\n",
    ),
];

fn write_report(root: &Path, xml: &str) {
    let dir = root.join("app/build/test-results/testDebugUnitTest");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("TEST-com.x.T.xml"), xml).unwrap();
}

// ---------------------------------------------------------------- Gradle

#[test]
fn mocked_gradle_unavailable_without_gradle_or_wrapper() {
    let (d, store) = repo(&[
        ("settings.gradle.kts", "include(\":app\")\n"),
        ("build.gradle.kts", "plugins {}\n"),
    ]);
    let _ = d;
    let r = ScriptedRunner::new(|_| missing());
    let ev = run_with(&store, &r, Provider::Gradle, "test", &opts()).unwrap();
    assert_eq!(ev.status.as_deref(), Some(status::UNAVAILABLE));
    assert!(!ev.passed);
    assert_eq!(status::exit_code(ev.status.as_deref().unwrap()), 3);
}

#[test]
fn mocked_gradle_no_project_is_unavailable() {
    let (_d, store) = repo(&[("README.md", "x\n")]);
    let r = ScriptedRunner::new(|_| missing());
    let ev = run_with(&store, &r, Provider::Gradle, "build", &opts()).unwrap();
    assert_eq!(ev.status.as_deref(), Some(status::UNAVAILABLE));
}

#[test]
fn mocked_gradle_tests_pass_only_with_fresh_reports() {
    let (d, store) = repo(ANDROID_LIB);
    let root = d.path().to_path_buf();
    let r = ScriptedRunner::new(move |plan: &CommandPlan| {
        if plan.program.ends_with("gradlew") {
            write_report(&root, &junit(&[("a", true), ("b", true)]));
            return ok("BUILD SUCCESSFUL in 3s\n");
        }
        missing()
    });
    let ev = run_with(&store, &r, Provider::Gradle, "test", &opts()).unwrap();
    assert_eq!(
        ev.status.as_deref(),
        Some(status::TESTS_PASSED),
        "{}",
        ev.summary
    );
    assert!(ev.passed);
    assert!(ev.snapshot.is_some());
    let log = r.log.lock().unwrap().join("\n");
    assert!(
        log.contains("testDebugUnitTest"),
        "android default task: {log}"
    );
}

#[test]
fn mocked_gradle_success_without_reports_is_not_a_pass() {
    let (_d, store) = repo(ANDROID_LIB);
    let r = ScriptedRunner::new(|plan| {
        if plan.program.ends_with("gradlew") {
            ok("BUILD SUCCESSFUL\n> Task :app:testDebugUnitTest UP-TO-DATE\n")
        } else {
            missing()
        }
    });
    let ev = run_with(&store, &r, Provider::Gradle, "test", &opts()).unwrap();
    assert_eq!(ev.status.as_deref(), Some(status::NO_TESTS_RUN));
    assert!(!ev.passed);
    assert_eq!(status::exit_code(status::NO_TESTS_RUN), 3);
}

#[test]
fn mocked_gradle_stale_reports_from_an_earlier_run_are_ignored() {
    let (d, store) = repo(ANDROID_LIB);
    // an old, passing report already on disk
    write_report(d.path(), &junit(&[("a", true)]));
    let f = d
        .path()
        .join("app/build/test-results/testDebugUnitTest/TEST-com.x.T.xml");
    let old = SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(&f)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let r = ScriptedRunner::new(|plan| {
        if plan.program.ends_with("gradlew") {
            ok("BUILD SUCCESSFUL\n")
        } else {
            missing()
        }
    });
    let ev = run_with(&store, &r, Provider::Gradle, "test", &opts()).unwrap();
    assert_eq!(
        ev.status.as_deref(),
        Some(status::NO_TESTS_RUN),
        "{}",
        ev.summary
    );
}

#[test]
fn mocked_gradle_failing_tests_are_reported_with_names() {
    let (d, store) = repo(ANDROID_LIB);
    let root = d.path().to_path_buf();
    let r = ScriptedRunner::new(move |plan| {
        if plan.program.ends_with("gradlew") {
            write_report(&root, &junit(&[("good", true), ("bad", false)]));
            return exit(
                1,
                "FAILURE: Build failed with an exception.\nBUILD FAILED in 2s\n",
            );
        }
        missing()
    });
    let ev = run_with(&store, &r, Provider::Gradle, "test", &opts()).unwrap();
    assert_eq!(ev.status.as_deref(), Some(status::TESTS_FAILED));
    assert!(ev.summary.contains("bad"), "{}", ev.summary);
    assert_eq!(status::exit_code(status::TESTS_FAILED), 1);
}

#[test]
fn mocked_gradle_build_failure() {
    let (_d, store) = repo(ANDROID_LIB);
    let r = ScriptedRunner::new(|plan| {
        if plan.program.ends_with("gradlew") {
            exit(1, "> Task :app:compileDebugKotlin FAILED\ne: file:///x/A.kt:3:1 Unresolved reference: foo\nBUILD FAILED in 1s\n")
        } else {
            missing()
        }
    });
    let ev = run_with(&store, &r, Provider::Gradle, "build", &opts()).unwrap();
    assert_eq!(ev.status.as_deref(), Some(status::BUILD_FAILED));
    assert!(ev.summary.contains("compileDebugKotlin"), "{}", ev.summary);
}

#[test]
fn mocked_gradle_connected_tests_need_a_device() {
    let (_d, store) = repo(ANDROID_LIB);
    // adb exists but lists no devices
    let r = ScriptedRunner::new(|plan| match plan.program.as_str() {
        "adb" => ok("List of devices attached\n\n"),
        p if p.ends_with("gradlew") => panic!("gradle must not run without a device"),
        _ => missing(),
    });
    let ev = run_with(&store, &r, Provider::Gradle, "connected-test", &opts()).unwrap();
    assert_eq!(ev.status.as_deref(), Some(status::UNAVAILABLE));
    assert!(ev.summary.contains("device"), "{}", ev.summary);
}

#[test]
fn mocked_gradle_source_edit_during_run_makes_result_stale() {
    let (d, store) = repo(ANDROID_LIB);
    let root = d.path().to_path_buf();
    let r = ScriptedRunner::new(move |plan| {
        if plan.program.ends_with("gradlew") {
            write_report(&root, &junit(&[("a", true)]));
            std::fs::write(root.join("Late.kt"), "class Late\n").unwrap();
            return ok("BUILD SUCCESSFUL\n");
        }
        missing()
    });
    let ev = run_with(&store, &r, Provider::Gradle, "test", &opts()).unwrap();
    assert_eq!(ev.status.as_deref(), Some(status::STALE), "{}", ev.summary);
    assert!(!ev.passed);
}

#[test]
fn mocked_gradle_output_secrets_are_redacted_before_storage() {
    let (d, store) = repo(ANDROID_LIB);
    let r = ScriptedRunner::new(|plan| {
        if plan.program.ends_with("gradlew") {
            exit(
                1,
                "storePassword=hunter2hunter2\nBUILD FAILED\ntoken: ghp_abcdefghijklmnopqrstuvwxyz0123456789\n> Task :app:assembleDebug FAILED\n",
            )
        } else {
            missing()
        }
    });
    let ev = run_with(&store, &r, Provider::Gradle, "build", &opts()).unwrap();
    let blob = serde_json::to_string(&ev).unwrap();
    assert!(!blob.contains("hunter2hunter2"));
    assert!(!blob.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"));
    for a in &ev.artifacts {
        let t = std::fs::read_to_string(d.path().join(a)).unwrap();
        assert!(!t.contains("hunter2hunter2"), "{a}");
        assert!(!t.contains("ghp_abcdefghijklmnop"), "{a}");
    }
}

#[test]
fn mocked_gradle_lint_errors_fail() {
    let (d, store) = repo(ANDROID_LIB);
    let root = d.path().to_path_buf();
    let r = ScriptedRunner::new(move |plan| {
        if plan.program.ends_with("gradlew") {
            let dir = root.join("app/build/reports");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("lint-results-debug.xml"),
                "<issues format=\"6\"><issue id=\"MissingPermission\" severity=\"Error\" message=\"Missing permission\"><location file=\"A.kt\" line=\"1\"/></issue></issues>",
            )
            .unwrap();
            return exit(1, "BUILD FAILED\n");
        }
        missing()
    });
    let ev = run_with(&store, &r, Provider::Gradle, "lint", &opts()).unwrap();
    assert_eq!(
        ev.status.as_deref(),
        Some(status::LINT_FAILED),
        "{}",
        ev.summary
    );
}

#[test]
fn mocked_gradle_lint_without_xml_is_not_a_pass() {
    let (_d, store) = repo(ANDROID_LIB);
    let r = ScriptedRunner::new(move |plan| {
        if plan.program.ends_with("gradlew") {
            return exit(0, "BUILD SUCCESSFUL\n");
        }
        missing()
    });
    let ev = run_with(&store, &r, Provider::Gradle, "lint", &opts()).unwrap();
    assert_eq!(
        ev.status.as_deref(),
        Some(status::INCOMPLETE),
        "{}",
        ev.summary
    );
    assert_eq!(status::exit_code(ev.status.as_deref().unwrap()), 3);
}

// ---------------------------------------------------------------- Xcode

const SPM: &[(&str, &str)] = &[(
    "Package.swift",
    "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"G\")\n",
)];

fn xcode_script(
    test_summary: &'static str,
    build_summary: &'static str,
    run_exit: i32,
) -> ScriptedRunner {
    ScriptedRunner::new(move |plan: &CommandPlan| {
        let a = plan.args.join(" ");
        match plan.program.as_str() {
            "xcodebuild" if a == "-version" => ok("Xcode 99.0\nBuild version MOCK\n"),
            "xcodebuild" if a.starts_with("-list") => ok("{\"workspace\":{\"schemes\":[\"G\"]}}"),
            "xcodebuild" => {
                // create the result bundle directory the way xcodebuild would
                let i = plan
                    .args
                    .iter()
                    .position(|x| x == "-resultBundlePath")
                    .unwrap();
                std::fs::create_dir_all(&plan.args[i + 1]).unwrap();
                exit(run_exit, "** BUILD DONE **\n")
            }
            "xcrun" if a.contains("get test-results summary") => ok(test_summary),
            "xcrun" if a.contains("get build-results") => ok(build_summary),
            "xcrun" if a.contains("simctl") => ok("{\"devices\":{}}"),
            "xcode-select" => ok("/Applications/Xcode.app/Contents/Developer\n"),
            _ => missing(),
        }
    })
}

fn xo() -> RunOptions {
    let mut o = opts();
    o.assume_macos = true;
    o.xcode.destination = Some("platform=macOS".into());
    o
}

const BUILD_OK: &str = "{\"status\":\"succeeded\",\"errorCount\":0,\"warningCount\":2,\"analyzerWarningCount\":0,\"errors\":[]}";

#[test]
fn mocked_xcode_unavailable_when_xcodebuild_missing() {
    let (_d, store) = repo(SPM);
    let r = ScriptedRunner::new(|_| missing());
    let mut o = xo();
    o.assume_macos = true;
    let ev = run_with(&store, &r, Provider::Xcode, "build", &o).unwrap();
    assert_eq!(ev.status.as_deref(), Some(status::UNAVAILABLE));
    assert_eq!(status::exit_code(ev.status.as_deref().unwrap()), 3);
}

#[test]
fn mocked_xcode_tests_pass() {
    let (_d, store) = repo(SPM);
    let r = xcode_script(
        "{\"result\":\"Passed\",\"passedTests\":4,\"failedTests\":0,\"skippedTests\":0,\"totalTestCount\":4,\"testFailures\":[]}",
        BUILD_OK,
        0,
    );
    let ev = run_with(&store, &r, Provider::Xcode, "test", &xo()).unwrap();
    assert_eq!(
        ev.status.as_deref(),
        Some(status::TESTS_PASSED),
        "{}",
        ev.summary
    );
    assert!(ev.passed);
}

#[test]
fn mocked_xcode_failing_test_is_named() {
    let (_d, store) = repo(SPM);
    let r = xcode_script(
        "{\"result\":\"Failed\",\"passedTests\":1,\"failedTests\":1,\"totalTestCount\":2,\"testFailures\":[{\"testIdentifierString\":\"GTests/testBad()\",\"failureText\":\"boom\"}]}",
        BUILD_OK,
        65,
    );
    let ev = run_with(&store, &r, Provider::Xcode, "test", &xo()).unwrap();
    assert_eq!(ev.status.as_deref(), Some(status::TESTS_FAILED));
    assert!(ev.summary.contains("GTests/testBad()"), "{}", ev.summary);
}

#[test]
fn mocked_xcode_zero_tests_is_not_a_pass() {
    let (_d, store) = repo(SPM);
    let r = xcode_script(
        "{\"result\":\"Passed\",\"passedTests\":0,\"failedTests\":0,\"skippedTests\":0,\"totalTestCount\":0,\"testFailures\":[]}",
        BUILD_OK,
        0,
    );
    let ev = run_with(&store, &r, Provider::Xcode, "test", &xo()).unwrap();
    assert_eq!(ev.status.as_deref(), Some(status::NO_TESTS_RUN));
    assert!(!ev.passed);
}

#[test]
fn mocked_xcode_build_errors_fail_with_messages() {
    let (_d, store) = repo(SPM);
    let r = xcode_script(
        "{}",
        "{\"status\":\"failed\",\"errorCount\":1,\"warningCount\":0,\"analyzerWarningCount\":0,\"errors\":[{\"message\":\"cannot find 'x' in scope\",\"issueType\":\"Swift Compiler Error\",\"sourceURL\":\"file:///p/A.swift#StartingLineNumber=4\"}]}",
        65,
    );
    let ev = run_with(&store, &r, Provider::Xcode, "build", &xo()).unwrap();
    assert_eq!(ev.status.as_deref(), Some(status::BUILD_FAILED));
    assert!(ev.summary.contains("cannot find 'x'"), "{}", ev.summary);
}

#[test]
fn mocked_xcode_missing_destination_is_unavailable_not_failed() {
    let (_d, store) = repo(SPM);
    let r = ScriptedRunner::new(|plan| {
        let a = plan.args.join(" ");
        match plan.program.as_str() {
            "xcodebuild" if a == "-version" => ok("Xcode 99.0\n"),
            "xcodebuild" if a.starts_with("-list") => ok("{\"workspace\":{\"schemes\":[\"G\"]}}"),
            "xcodebuild" => exit(70, "xcodebuild: error: Unable to find a destination matching the provided destination specifier\n"),
            _ => missing(),
        }
    });
    let ev = run_with(&store, &r, Provider::Xcode, "test", &xo()).unwrap();
    assert_eq!(
        ev.status.as_deref(),
        Some(status::UNAVAILABLE),
        "{}",
        ev.summary
    );
}

#[test]
fn mocked_xcode_never_signs() {
    let (_d, store) = repo(SPM);
    let r = xcode_script(
        "{\"result\":\"Passed\",\"passedTests\":1,\"failedTests\":0,\"totalTestCount\":1,\"testFailures\":[]}",
        BUILD_OK,
        0,
    );
    let ev = run_with(&store, &r, Provider::Xcode, "test", &xo()).unwrap();
    assert!(
        ev.command.contains("CODE_SIGNING_ALLOWED=NO"),
        "{}",
        ev.command
    );
}
