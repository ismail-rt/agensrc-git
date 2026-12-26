//! Provider evidence through the real CLI.
//!
//! * `xcode_*_real` tests run a real `xcodebuild` on a tiny Swift package (macOS destination, no
//!   signing). They are **environment-gated**: without Xcode they print `NOT VERIFIED` and return;
//!   a skipped run is not a verification of the Xcode provider.
//! * `gradle_*_real` tests run a real Gradle (JVM fixture, plus an Android library when the SDK
//!   is present). They are **environment-gated**: without Gradle they print `NOT VERIFIED` and
//!   return. Mocked Gradle behaviour stays in `agensrc-evidence`.
//! * The `*_unavailable` tests are real: they run the CLI with a PATH that has only git.

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

fn ag_env(dir: &Path, path: Option<&str>, args: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_agensrc"));
    c.arg("--json").args(args).current_dir(dir);
    if let Some(p) = path {
        c.env("PATH", p);
    }
    c.output().unwrap()
}

/// A PATH that contains `git` (snapshots need it) and nothing else: no xcodebuild, gradle or adb.
fn git_only_path() -> (tempfile::TempDir, String) {
    let out = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let git = String::from_utf8(out.stdout).unwrap().trim().to_string();
    let bin = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&git, bin.path().join("git")).unwrap();
    let p = bin.path().to_string_lossy().to_string();
    (bin, p)
}

fn ag(dir: &Path, args: &[&str]) -> Output {
    ag_env(dir, None, args)
}

fn ag_gradle(dir: &Path, args: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_agensrc"));
    c.arg("--json").args(args).current_dir(dir);
    apply_gradle_env(&mut c);
    c.output().unwrap()
}

/// Maven Central resolution can fail once on a fresh CI runner. Retry that class of miss.
fn ag_gradle_retry(dir: &Path, args: &[&str]) -> Output {
    let first = ag_gradle(dir, args);
    if first.status.code() == Some(0) {
        return first;
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    if text.contains("Could not resolve") {
        std::thread::sleep(std::time::Duration::from_secs(8));
        return ag_gradle(dir, args);
    }
    first
}

/// Prefer a JDK AGP 8.7 lint and Kotlin 2.0 can use (17–22).
/// Homebrew Gradle on this Mac otherwise launches JDK 27; GitHub `ubuntu-latest`
/// defaults to JDK 25. Both fail Android `lintDebug` with `IllegalArgumentException`
/// whose message is only the JDK version string.
fn apply_gradle_env(c: &mut Command) {
    if let Some(home) = preferred_gradle_java_home() {
        c.env("JAVA_HOME", home);
    }
    if let Ok(sdk) = std::env::var("ANDROID_HOME").or_else(|_| std::env::var("ANDROID_SDK_ROOT")) {
        if !sdk.is_empty() {
            c.env("ANDROID_HOME", &sdk);
            c.env("ANDROID_SDK_ROOT", sdk);
        }
    } else if Path::new("/opt/homebrew/share/android-commandlinetools/platforms").exists() {
        c.env(
            "ANDROID_HOME",
            "/opt/homebrew/share/android-commandlinetools",
        );
        c.env(
            "ANDROID_SDK_ROOT",
            "/opt/homebrew/share/android-commandlinetools",
        );
    }
}

fn java_major(java: &Path) -> Option<u32> {
    let out = Command::new(java).arg("-version").output().ok()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let start = text.find("version \"")? + "version \"".len();
    let ver = text[start..].split('"').next()?;
    let mut parts = ver.split('.');
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 {
        parts.next()?.parse().ok()
    } else {
        Some(first)
    }
}

fn java_home_if_compatible(home: &str) -> Option<String> {
    if home.is_empty() {
        return None;
    }
    let java = Path::new(home).join("bin/java");
    if !java.exists() {
        return None;
    }
    match java_major(&java) {
        Some(m) if (17..=22).contains(&m) => Some(home.to_string()),
        _ => None,
    }
}

fn preferred_gradle_java_home() -> Option<String> {
    if let Ok(home) = std::env::var("JAVA_HOME") {
        if let Some(ok) = java_home_if_compatible(&home) {
            return Some(ok);
        }
    }
    let mut candidates: Vec<String> = Vec::new();
    for key in ["JAVA_HOME_21_X64", "JAVA_HOME_17_X64", "JAVA_HOME_22_X64"] {
        if let Ok(v) = std::env::var(key) {
            candidates.push(v);
        }
    }
    candidates.extend(
        [
            "/Library/Java/JavaVirtualMachines/temurin-22.jdk/Contents/Home",
            "/Library/Java/JavaVirtualMachines/temurin-21.jdk/Contents/Home",
            "/Library/Java/JavaVirtualMachines/temurin-17.jdk/Contents/Home",
            "/usr/lib/jvm/temurin-21-jdk-amd64",
            "/usr/lib/jvm/temurin-17-jdk-amd64",
            "/usr/lib/jvm/java-21-openjdk-amd64",
            "/usr/lib/jvm/java-17-openjdk-amd64",
        ]
        .into_iter()
        .map(str::to_string),
    );
    for home in candidates {
        if let Some(ok) = java_home_if_compatible(&home) {
            return Some(ok);
        }
    }
    // Keep the caller's JAVA_HOME when no 17–22 JDK is installed.
    std::env::var("JAVA_HOME").ok().filter(|s| !s.is_empty())
}

fn gradle_present() -> bool {
    let mut c = Command::new("gradle");
    c.arg("--version");
    apply_gradle_env(&mut c);
    c.output().map(|o| o.status.success()).unwrap_or(false)
}

fn android_sdk_present() -> bool {
    let sdk = std::env::var("ANDROID_HOME")
        .or_else(|_| std::env::var("ANDROID_SDK_ROOT"))
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/opt/homebrew/share/android-commandlinetools".into());
    Path::new(&sdk).join("platforms").is_dir() && Path::new(&sdk).join("build-tools").is_dir()
}

macro_rules! need_gradle {
    () => {
        if !gradle_present() {
            eprintln!("NOT VERIFIED: Gradle is not available; real Gradle evidence test skipped");
            return;
        }
    };
}

fn json(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "not json ({e}): {}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    })
}

fn git(dir: &Path, args: &[&str]) {
    assert!(Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
}

fn fixture(files: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    git(p, &["init", "-q", "-b", "main"]);
    git(p, &["config", "user.email", "t@t"]);
    git(p, &["config", "user.name", "t"]);
    std::fs::write(p.join(".gitignore"), ".build/\nbuild/\n*.xcresult\n").unwrap();
    for (f, c) in files {
        let path = p.join(f);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, c).unwrap();
    }
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "i"]);
    assert!(ag(p, &["init"]).status.success());
    d
}

const PACKAGE: &str = r#"// swift-tools-version:5.9
import PackageDescription
let package = Package(
    name: "Greeter",
    platforms: [.macOS(.v13), .iOS(.v16)],
    products: [.library(name: "Greeter", targets: ["Greeter"])],
    targets: [
        .target(name: "Greeter"),
        .testTarget(name: "GreeterTests", dependencies: ["Greeter"]),
    ]
)
"#;
const SRC: &str = "public func greet(_ n: String) -> String { \"Hello, \\(n)\" }\n";
const TEST_OK: &str = "import XCTest\n@testable import Greeter\nfinal class GreeterTests: XCTestCase {\n  func testGreets() { XCTAssertEqual(greet(\"a\"), \"Hello, a\") }\n}\n";
const TEST_BAD: &str = "import XCTest\n@testable import Greeter\nfinal class GreeterTests: XCTestCase {\n  func testGreets() { XCTAssertEqual(greet(\"a\"), \"Bye, a\") }\n}\n";

fn swift_pkg(test: &str) -> tempfile::TempDir {
    fixture(&[
        ("Package.swift", PACKAGE),
        ("Sources/Greeter/Greeter.swift", SRC),
        ("Tests/GreeterTests/GreeterTests.swift", test),
    ])
}

fn xcode_present() -> bool {
    cfg!(target_os = "macos")
        && Command::new("xcodebuild")
            .arg("-version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
}

macro_rules! need_xcode {
    () => {
        if !xcode_present() {
            eprintln!("NOT VERIFIED: Xcode is not available; real Xcode evidence test skipped");
            return;
        }
    };
}

const MAC: &str = "platform=macOS";

#[test]
fn xcode_pass_stale_and_fail_real() {
    need_xcode!();
    let d = swift_pkg(TEST_OK);
    let p = d.path();
    git(p, &["add", "-A"]);
    // an intent to attach evidence to
    let b = ag(p, &["begin", "--goal", "g", "--agent", "a"]);
    assert!(b.status.success(), "{}", String::from_utf8_lossy(&b.stderr));
    let intent = json(&b)["intent_id"].as_str().unwrap().to_string();

    let o = ag(p, &["evidence", "xcode", "test", "--destination", MAC]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let ev = json(&o);
    assert_eq!(ev["status"], "tests_passed");
    assert_eq!(ev["details"]["tests"]["passed"], 1);

    // recorded + fresh
    let l = json(&ag(p, &["evidence", "list", "--intent", &intent]));
    assert_eq!(l[0]["freshness"], "fresh");
    assert_eq!(l[0]["verified"], true);

    // editing a source file makes it stale
    std::fs::write(
        p.join("Sources/Greeter/Greeter.swift"),
        format!("{SRC}// edit\n"),
    )
    .unwrap();
    let l = json(&ag(p, &["evidence", "list", "--intent", &intent]));
    assert_eq!(l[0]["freshness"], "stale");
    assert_eq!(l[0]["verified"], false);

    // a failing test -> exit 1 with the test named
    std::fs::write(p.join("Tests/GreeterTests/GreeterTests.swift"), TEST_BAD).unwrap();
    let o = ag(
        p,
        &[
            "evidence",
            "xcode",
            "test",
            "--destination",
            MAC,
            "--no-record",
        ],
    );
    assert_eq!(o.status.code(), Some(1));
    let ev = json(&o);
    assert_eq!(ev["status"], "tests_failed");
    assert!(
        ev["summary"].as_str().unwrap().contains("testGreets"),
        "{}",
        ev["summary"]
    );

    // a compile error -> build_failed, exit 1
    std::fs::write(
        p.join("Sources/Greeter/Greeter.swift"),
        "public func greet() -> String { notDefined }\n",
    )
    .unwrap();
    let o = ag(
        p,
        &[
            "evidence",
            "xcode",
            "build",
            "--destination",
            MAC,
            "--no-record",
        ],
    );
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(json(&o)["status"], "build_failed");
}

#[test]
fn xcode_status_real() {
    need_xcode!();
    let d = swift_pkg(TEST_OK);
    let o = ag(d.path(), &["evidence", "xcode", "status"]);
    assert!(o.status.success());
    let v = json(&o);
    assert_eq!(v["available"], true);
    assert_eq!(v["containers"][0]["kind"], "package");
}

#[test]
fn xcode_ios_simulator_test_real() {
    need_xcode!();
    let Some(dest) = first_iphone_simulator() else {
        eprintln!("NOT VERIFIED: no available iPhone simulator; iOS destination test skipped");
        return;
    };
    let d = swift_pkg(TEST_OK);
    let o = ag(
        d.path(),
        &[
            "evidence",
            "xcode",
            "test",
            "--no-record",
            "--destination",
            &dest,
        ],
    );
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(json(&o)["status"], "tests_passed");
}

fn first_iphone_simulator() -> Option<String> {
    let out = Command::new("xcrun")
        .args(["simctl", "list", "devices", "available"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("iPhone") && line.contains('(') {
            let name = line.split('(').next()?.trim();
            if !name.is_empty() {
                return Some(format!("platform=iOS Simulator,name={name}"));
            }
        }
    }
    None
}

#[test]
fn xcode_unavailable_exits_3_real() {
    // PATH without xcodebuild: none can be found. Genuinely "not verified", never a pass.
    let d = swift_pkg(TEST_OK);
    let (_bin, path) = git_only_path();
    let o = ag_env(
        d.path(),
        Some(&path),
        &["evidence", "xcode", "build", "--no-record"],
    );
    assert_eq!(
        o.status.code(),
        Some(3),
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(json(&o)["status"], "unavailable");
}

const JVM_SETTINGS: &str = "rootProject.name = 'greeter'\n";
const JVM_BUILD: &str = r#"
plugins { id 'java' }
repositories { mavenCentral() }
dependencies { testImplementation 'junit:junit:4.13.2' }
test { useJUnit() }
"#;
const JVM_SRC: &str = "package app;\npublic class Greeter {\n    public static String greet(String n) { return \"Hello, \" + n; }\n}\n";
const JVM_TEST_OK: &str = "package app;\nimport org.junit.Test;\nimport static org.junit.Assert.*;\npublic class GreeterTest {\n    @Test public void greets() { assertEquals(\"Hello, a\", Greeter.greet(\"a\")); }\n}\n";
const JVM_TEST_BAD: &str = "package app;\nimport org.junit.Test;\nimport static org.junit.Assert.*;\npublic class GreeterTest {\n    @Test public void greets() { assertEquals(\"Bye, a\", Greeter.greet(\"a\")); }\n}\n";

fn jvm_gradle(test: &str) -> tempfile::TempDir {
    fixture(&[
        ("settings.gradle", JVM_SETTINGS),
        ("build.gradle", JVM_BUILD),
        ("src/main/java/app/Greeter.java", JVM_SRC),
        ("src/test/java/app/GreeterTest.java", test),
    ])
}

#[test]
fn gradle_status_real() {
    need_gradle!();
    let d = jvm_gradle(JVM_TEST_OK);
    let o = ag_gradle(d.path(), &["evidence", "gradle", "status"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v = json(&o);
    assert_eq!(v["available"], true);
    assert_eq!(v["android"], false);
}

#[test]
fn gradle_jvm_pass_stale_and_fail_real() {
    need_gradle!();
    let d = jvm_gradle(JVM_TEST_OK);
    let p = d.path();
    let b = ag(p, &["begin", "--goal", "g", "--agent", "a"]);
    assert!(b.status.success(), "{}", String::from_utf8_lossy(&b.stderr));
    let intent = json(&b)["intent_id"].as_str().unwrap().to_string();

    let o = ag_gradle_retry(
        p,
        &[
            "evidence",
            "gradle",
            "test",
            "--timeout-secs",
            "300",
            "--",
            "--rerun-tasks",
        ],
    );
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let ev = json(&o);
    assert_eq!(ev["status"], "tests_passed");
    assert!(ev["details"]["tests"]["tests"].as_u64().unwrap() >= 1);

    let l = json(&ag(p, &["evidence", "list", "--intent", &intent]));
    assert_eq!(l[0]["freshness"], "fresh");
    assert_eq!(l[0]["verified"], true);

    std::fs::write(
        p.join("src/main/java/app/Greeter.java"),
        format!("{JVM_SRC}// edit\n"),
    )
    .unwrap();
    let l = json(&ag(p, &["evidence", "list", "--intent", &intent]));
    assert_eq!(l[0]["freshness"], "stale");
    assert_eq!(l[0]["verified"], false);

    std::fs::write(p.join("src/test/java/app/GreeterTest.java"), JVM_TEST_BAD).unwrap();
    let o = ag_gradle(
        p,
        &[
            "evidence",
            "gradle",
            "test",
            "--no-record",
            "--timeout-secs",
            "180",
            "--",
            "--rerun-tasks",
        ],
    );
    assert_eq!(
        o.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    let ev = json(&o);
    assert_eq!(ev["status"], "tests_failed");
    assert!(
        ev["summary"].as_str().unwrap().contains("greets"),
        "{}",
        ev["summary"]
    );

    std::fs::write(
        p.join("src/main/java/app/Greeter.java"),
        "package app;\npublic class Greeter { public static String greet(String n) { return notDefined; } }\n",
    )
    .unwrap();
    let o = ag_gradle(
        p,
        &[
            "evidence",
            "gradle",
            "build",
            "--no-record",
            "--timeout-secs",
            "180",
        ],
    );
    assert_eq!(
        o.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    assert_eq!(json(&o)["status"], "build_failed");
}

fn android_lib() -> tempfile::TempDir {
    let d = fixture(&[
        (
            "settings.gradle.kts",
            r#"
pluginManagement { repositories { google(); mavenCentral(); gradlePluginPortal() } }
dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories { google(); mavenCentral() }
}
rootProject.name = "demo"
include(":app")
"#,
        ),
        (
            "build.gradle.kts",
            "plugins { id(\"com.android.library\") version \"8.7.3\" apply false }\n",
        ),
        (
            "app/build.gradle.kts",
            r#"
plugins { id("com.android.library") }
android {
    namespace = "com.example.demo"
    compileSdk = 35
    defaultConfig { minSdk = 24 }
}
dependencies { testImplementation("junit:junit:4.13.2") }
"#,
        ),
        ("app/src/main/AndroidManifest.xml", "<manifest />\n"),
        (
            "app/src/main/java/com/example/demo/Greeter.java",
            "package com.example.demo;\npublic class Greeter {\n    public static String greet(String n) { return \"Hello, \" + n; }\n}\n",
        ),
        (
            "app/src/test/java/com/example/demo/GreeterTest.java",
            "package com.example.demo;\nimport org.junit.Test;\nimport static org.junit.Assert.*;\npublic class GreeterTest {\n    @Test public void greets() { assertEquals(\"Hello, a\", Greeter.greet(\"a\")); }\n}\n",
        ),
    ]);
    let sdk = std::env::var("ANDROID_HOME")
        .or_else(|_| std::env::var("ANDROID_SDK_ROOT"))
        .unwrap_or_else(|_| "/opt/homebrew/share/android-commandlinetools".into());
    std::fs::write(
        d.path().join("local.properties"),
        format!("sdk.dir={sdk}\n"),
    )
    .unwrap();
    d
}

#[test]
fn gradle_android_unit_test_and_lint_real() {
    need_gradle!();
    if !android_sdk_present() {
        eprintln!("NOT VERIFIED: Android SDK is not available; real Android Gradle test skipped");
        return;
    }
    let d = android_lib();
    let p = d.path();
    let st = json(&ag_gradle(p, &["evidence", "gradle", "status"]));
    assert_eq!(st["available"], true);
    assert_eq!(st["android"], true);

    let o = ag_gradle_retry(
        p,
        &[
            "evidence",
            "gradle",
            "test",
            "--no-record",
            "--timeout-secs",
            "600",
            "--",
            "--rerun-tasks",
        ],
    );
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(json(&o)["status"], "tests_passed");

    let o = ag_gradle(
        p,
        &[
            "evidence",
            "gradle",
            "lint",
            "--no-record",
            "--timeout-secs",
            "600",
            "--",
            "--rerun-tasks",
        ],
    );
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let ev = json(&o);
    assert_eq!(ev["status"], "lint_passed");
    assert!(ev["details"]["lint"]["files"].as_u64().unwrap() >= 1);

    let o = ag_gradle(p, &["evidence", "gradle", "connected-test", "--no-record"]);
    if android_device_attached() {
        assert_ne!(
            json(&o)["status"],
            "unavailable",
            "a device is attached, so connected-test must run: {}",
            String::from_utf8_lossy(&o.stdout)
        );
    } else {
        assert_eq!(
            o.status.code(),
            Some(3),
            "{}",
            String::from_utf8_lossy(&o.stdout)
        );
        assert_eq!(json(&o)["status"], "unavailable");
    }
}

fn android_connected_lib() -> tempfile::TempDir {
    let d = fixture(&[
        (
            "settings.gradle.kts",
            r#"
pluginManagement { repositories { google(); mavenCentral(); gradlePluginPortal() } }
dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories { google(); mavenCentral() }
}
rootProject.name = "demo"
include(":app")
"#,
        ),
        (
            "build.gradle.kts",
            "plugins { id(\"com.android.library\") version \"8.7.3\" apply false }\n",
        ),
        ("gradle.properties", "android.useAndroidX=true\n"),
        (
            "app/build.gradle.kts",
            r#"
plugins { id("com.android.library") }
android {
    namespace = "com.example.demo"
    compileSdk = 35
    defaultConfig {
        minSdk = 24
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }
}
dependencies {
    androidTestImplementation("androidx.test.ext:junit:1.2.1")
    androidTestImplementation("androidx.test:runner:1.6.2")
}
"#,
        ),
        ("app/src/main/AndroidManifest.xml", "<manifest />\n"),
        (
            "app/src/main/java/com/example/demo/Greeter.java",
            "package com.example.demo;\npublic class Greeter {\n    public static String greet(String n) { return \"Hello, \" + n; }\n}\n",
        ),
        (
            "app/src/androidTest/java/com/example/demo/GreeterInstrumentedTest.java",
            "package com.example.demo;\nimport androidx.test.ext.junit.runners.AndroidJUnit4;\nimport org.junit.Test;\nimport org.junit.runner.RunWith;\nimport static org.junit.Assert.*;\n@RunWith(AndroidJUnit4.class)\npublic class GreeterInstrumentedTest {\n    @Test public void greets() { assertEquals(\"Hello, a\", Greeter.greet(\"a\")); }\n}\n",
        ),
    ]);
    let sdk = std::env::var("ANDROID_HOME")
        .or_else(|_| std::env::var("ANDROID_SDK_ROOT"))
        .unwrap_or_else(|_| "/opt/homebrew/share/android-commandlinetools".into());
    std::fs::write(
        d.path().join("local.properties"),
        format!("sdk.dir={sdk}\n"),
    )
    .unwrap();
    d
}

#[test]
fn gradle_android_connected_test_real() {
    need_gradle!();
    if !android_sdk_present() {
        eprintln!("NOT VERIFIED: Android SDK is not available; real connected-test skipped");
        return;
    }
    let d = android_connected_lib();
    let p = d.path();
    let o = ag_gradle_retry(
        p,
        &[
            "evidence",
            "gradle",
            "connected-test",
            "--no-record",
            "--timeout-secs",
            "900",
            "--",
            "--rerun-tasks",
        ],
    );
    if android_device_attached() {
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        let ev = json(&o);
        assert_eq!(ev["status"], "tests_passed");
        assert!(ev["details"]["tests"]["files"].as_u64().unwrap() >= 1);
    } else {
        assert_eq!(
            o.status.code(),
            Some(3),
            "{}",
            String::from_utf8_lossy(&o.stdout)
        );
        assert_eq!(json(&o)["status"], "unavailable");
    }
}

fn android_device_attached() -> bool {
    let adb = std::env::var("ANDROID_HOME")
        .or_else(|_| std::env::var("ANDROID_SDK_ROOT"))
        .ok()
        .map(|sdk| Path::new(&sdk).join("platform-tools/adb"))
        .filter(|p| p.exists())
        .unwrap_or_else(|| {
            Path::new("/opt/homebrew/share/android-commandlinetools/platform-tools/adb")
                .to_path_buf()
        });
    let Ok(out) = Command::new(adb).arg("devices").output() else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .skip(1)
        .any(|l| l.split_whitespace().nth(1) == Some("device"))
}

#[test]
fn gradle_unavailable_exits_3_real() {
    let d = fixture(&[
        ("settings.gradle.kts", "include(\":app\")\n"),
        ("build.gradle.kts", "plugins {}\n"),
    ]);
    let (_bin, path) = git_only_path();
    let o = ag_env(
        d.path(),
        Some(&path),
        &["evidence", "gradle", "test", "--no-record"],
    );
    assert_eq!(
        o.status.code(),
        Some(3),
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let v = json(&o);
    assert_eq!(v["status"], "unavailable");
    assert_eq!(v["passed"], false);
}

#[test]
fn gradle_status_reports_unavailable_honestly() {
    let d = fixture(&[("README.md", "x\n")]);
    let (_bin, path) = git_only_path();
    let o = ag_env(d.path(), Some(&path), &["evidence", "gradle", "status"]);
    assert!(o.status.success());
    let v = json(&o);
    assert_eq!(v["available"], false);
    assert!(v["reason"].as_str().is_some());
}

#[test]
fn legacy_evidence_flags_still_work() {
    let d = fixture(&[("a.txt", "x\n")]);
    let p = d.path();
    let b = ag(p, &["begin", "--goal", "g", "--agent", "a"]);
    assert!(b.status.success());
    let intent = json(&b)["intent_id"].as_str().unwrap().to_string();
    let o = ag(p, &["evidence", "--intent", &intent, "--command", "true"]);
    assert!(o.status.success());
    let ev = json(&o);
    assert_eq!(ev["passed"], true);
    let o = ag(p, &["evidence", "--intent", &intent, "--command", "false"]);
    assert!(o.status.success());
    assert_eq!(json(&o)["passed"], false);
    // no flags at all is a usage error
    assert!(!ag(p, &["evidence"]).status.success());
}
