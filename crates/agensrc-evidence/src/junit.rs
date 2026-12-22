//! Minimal JUnit-XML reader (Gradle `TEST-*.xml`, Android connected tests) and Android lint XML.

use regex::Regex;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Default)]
pub struct JunitSummary {
    pub files: usize,
    pub tests: u64,
    pub failures: u64,
    pub errors: u64,
    pub skipped: u64,
    pub failed_cases: Vec<FailedCase>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FailedCase {
    pub class: String,
    pub name: String,
    pub message: String,
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"\b{name}="([^"]*)""#)).ok()?;
    re.captures(tag).map(|c| unescape(&c[1]))
}

pub fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#10;", "\n")
        .replace("&amp;", "&")
}

/// Parse one JUnit XML document into the running summary.
pub fn parse_into(xml: &str, sum: &mut JunitSummary) {
    sum.files += 1;
    // Counts come from the individual testcases: <testsuite> attributes differ between runners.
    let case_re = Regex::new(r"(?s)<testcase\b([^>]*?)(?:/>|>(.*?)</testcase>)").unwrap();
    for c in case_re.captures_iter(xml) {
        sum.tests += 1;
        let attrs = &c[1];
        let body = c.get(2).map(|m| m.as_str()).unwrap_or("");
        if body.contains("<skipped") {
            sum.skipped += 1;
            continue;
        }
        let fail = body.find("<failure");
        let err = body.find("<error");
        let (idx, is_err) = match (fail, err) {
            (Some(f), Some(e)) => (Some(f.min(e)), e < f),
            (Some(f), None) => (Some(f), false),
            (None, Some(e)) => (Some(e), true),
            (None, None) => (None, false),
        };
        if let Some(i) = idx {
            if is_err {
                sum.errors += 1;
            } else {
                sum.failures += 1;
            }
            let tag_end = body[i..].find('>').map(|e| i + e).unwrap_or(body.len());
            let tag = &body[i..tag_end];
            let msg = attr(tag, "message").unwrap_or_default();
            sum.failed_cases.push(FailedCase {
                class: attr(attrs, "classname").unwrap_or_default(),
                name: attr(attrs, "name").unwrap_or_default(),
                message: msg.chars().take(300).collect(),
            });
        }
    }
}

/// Collect `*.xml` JUnit reports under `roots` whose directory path contains one of `must_contain`
/// and which were modified at or after `since` (so reports left by an earlier run do not count).
pub fn collect(roots: &[PathBuf], must_contain: &[&str], since: SystemTime) -> JunitSummary {
    let mut sum = JunitSummary::default();
    for root in roots {
        for e in WalkDir::new(root)
            .max_depth(9)
            .into_iter()
            .filter_entry(|e| {
                let n = e.file_name().to_string_lossy();
                n != ".git" && n != "node_modules" && n != ".gradle"
            })
            .flatten()
        {
            let p = e.path();
            if !e.file_type().is_file() || p.extension().and_then(|x| x.to_str()) != Some("xml") {
                continue;
            }
            let ps = p.to_string_lossy();
            if !must_contain.iter().any(|m| ps.contains(m)) {
                continue;
            }
            let fresh = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .map(|t| t >= since)
                .unwrap_or(false);
            if !fresh {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(p) {
                if text.contains("<testsuite") {
                    parse_into(&text, &mut sum);
                }
            }
        }
    }
    sum
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct LintSummary {
    pub files: usize,
    pub fatal: u64,
    pub errors: u64,
    pub warnings: u64,
    pub informational: u64,
    pub top_errors: Vec<String>,
}

pub fn parse_lint(xml: &str, sum: &mut LintSummary) {
    sum.files += 1;
    let re = Regex::new(r"(?s)<issue\b([^>]*?)(?:/>|>)").unwrap();
    for c in re.captures_iter(xml) {
        let tag = &c[1];
        let sev = attr(tag, "severity").unwrap_or_default();
        match sev.as_str() {
            "Fatal" => sum.fatal += 1,
            "Error" => sum.errors += 1,
            "Warning" => sum.warnings += 1,
            _ => sum.informational += 1,
        }
        if (sev == "Fatal" || sev == "Error") && sum.top_errors.len() < 10 {
            sum.top_errors.push(format!(
                "{}: {}",
                attr(tag, "id").unwrap_or_default(),
                attr(tag, "message")
                    .unwrap_or_default()
                    .chars()
                    .take(200)
                    .collect::<String>()
            ));
        }
    }
}

pub fn collect_lint(root: &Path, since: SystemTime) -> LintSummary {
    let mut sum = LintSummary::default();
    for e in WalkDir::new(root)
        .max_depth(8)
        .into_iter()
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            n != ".git" && n != "node_modules" && n != ".gradle"
        })
        .flatten()
    {
        let name = e.file_name().to_string_lossy();
        if e.file_type().is_file()
            && name.starts_with("lint-results")
            && name.ends_with(".xml")
            && e.metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .is_some_and(|t| t >= since)
        {
            if let Ok(t) = std::fs::read_to_string(e.path()) {
                parse_lint(&t, &mut sum);
            }
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_from_testcases() {
        let xml = r#"<?xml version="1.0"?>
<testsuite name="com.app.FooTest" tests="4" skipped="1" failures="1" errors="1">
  <testcase name="ok" classname="com.app.FooTest" time="0.01"/>
  <testcase name="skipme" classname="com.app.FooTest"><skipped/></testcase>
  <testcase name="bad" classname="com.app.FooTest"><failure message="expected:&lt;1&gt; but was:&lt;2&gt;" type="AssertionError">trace</failure></testcase>
  <testcase name="boom" classname="com.app.FooTest"><error message="NPE" type="java.lang.NullPointerException">t</error></testcase>
</testsuite>"#;
        let mut s = JunitSummary::default();
        parse_into(xml, &mut s);
        assert_eq!((s.tests, s.failures, s.errors, s.skipped), (4, 1, 1, 1));
        assert_eq!(s.failed_cases[0].name, "bad");
        assert!(s.failed_cases[0].message.contains("expected:<1>"));
    }

    #[test]
    fn lint_severities() {
        let xml = r#"<issues><issue id="HardcodedText" severity="Warning" message="m"><location file="a"/></issue>
<issue id="MissingPermission" severity="Error" message="needs perm"/><issue id="X" severity="Fatal" message="f"></issue></issues>"#;
        let mut s = LintSummary::default();
        parse_lint(xml, &mut s);
        assert_eq!((s.fatal, s.errors, s.warnings), (1, 1, 1));
        assert_eq!(s.top_errors.len(), 2);
    }

    #[test]
    fn stale_reports_are_ignored() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("app/build/test-results/testDebugUnitTest");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("TEST-a.xml"),
            r#"<testsuite><testcase name="t" classname="c"/></testsuite>"#,
        )
        .unwrap();
        let future = SystemTime::now() + std::time::Duration::from_secs(3600);
        assert_eq!(
            collect(&[d.path().to_path_buf()], &["test-results"], future).tests,
            0
        );
        let past = SystemTime::now() - std::time::Duration::from_secs(3600);
        assert_eq!(
            collect(&[d.path().to_path_buf()], &["test-results"], past).tests,
            1
        );
    }
}
