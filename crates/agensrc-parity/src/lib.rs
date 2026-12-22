//! Cross-platform feature parity: a small versioned manifest (`.agensrc/features.yaml`) and
//! reports that compare what the manifest *claims* with what the repository *shows*.
//!
//! The manifest is declarative and written by people. agensrc never marks a feature implemented
//! on its own. It checks the claims it can check cheaply (declared paths exist, tests exist,
//! declared symbols are in the index) and reports every claim it could not check as such.

use anyhow::{bail, Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const MANIFEST_PATH: &str = ".agensrc/features.yaml";
pub const SUPPORTED_VERSION: u32 = 1;

// ------------------------------------------------------------------ manifest

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum PlatformStatus {
    NotStarted,
    InProgress,
    Implemented,
    NotApplicable,
    Deprecated,
}

impl PlatformStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotStarted => "not_started",
            Self::InProgress => "in_progress",
            Self::Implemented => "implemented",
            Self::NotApplicable => "not_applicable",
            Self::Deprecated => "deprecated",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformFull {
    pub status: Option<PlatformStatus>,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub tests: Vec<String>,
    #[serde(default)]
    pub symbols: Vec<String>,
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

/// `ios: implemented` or the full mapping form.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RawEntry {
    Short(PlatformStatus),
    Full(PlatformFull),
}

#[derive(Debug, Clone, Serialize)]
pub struct PlatformEntry {
    pub status: PlatformStatus,
    pub paths: Vec<String>,
    pub tests: Vec<String>,
    pub symbols: Vec<String>,
    pub since: Option<String>,
    pub notes: Option<String>,
}

impl<'de> Deserialize<'de> for PlatformEntry {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match RawEntry::deserialize(d)? {
            RawEntry::Short(status) => Ok(Self {
                status,
                paths: vec![],
                tests: vec![],
                symbols: vec![],
                since: None,
                notes: None,
            }),
            RawEntry::Full(f) => Ok(Self {
                status: f
                    .status
                    .ok_or_else(|| serde::de::Error::custom("platform entry needs a `status`"))?,
                paths: f.paths,
                tests: f.tests,
                symbols: f.symbols,
                since: f.since,
                notes: f.notes,
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureLifecycle {
    Planned,
    Active,
    Deprecated,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Feature {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
    /// planned | active (default) | deprecated
    #[serde(default)]
    pub status: Option<FeatureLifecycle>,
    #[serde(default)]
    pub platforms: BTreeMap<String, PlatformEntry>,
    /// Platforms that must reach `implemented` for parity (default: every platform not marked
    /// not_applicable/deprecated).
    #[serde(default)]
    pub require: Option<Vec<String>>,
    #[serde(default)]
    pub schemas: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    /// Platforms the product ships on. When present, features must account for each of them.
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub features: Vec<Feature>,
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self> {
        let m: Manifest =
            serde_yaml::from_str(text).context("features.yaml is not a valid manifest")?;
        if m.version != SUPPORTED_VERSION {
            bail!(
                "features.yaml version {} is not supported (this agensrc reads version {SUPPORTED_VERSION})",
                m.version
            );
        }
        Ok(m)
    }

    pub fn load(repo: &Path) -> Result<Self> {
        let p = repo.join(MANIFEST_PATH);
        let text = std::fs::read_to_string(&p).with_context(|| {
            format!(
                "{} not found; create it with `agensrc parity init`",
                p.display()
            )
        })?;
        Self::parse(&text)
    }

    pub fn feature(&self, id: &str) -> Option<&Feature> {
        self.features.iter().find(|f| f.id == id)
    }

    fn all_platforms(&self) -> Vec<String> {
        if !self.platforms.is_empty() {
            return self.platforms.clone();
        }
        let mut set = BTreeSet::new();
        for f in &self.features {
            set.extend(f.platforms.keys().cloned());
        }
        set.into_iter().collect()
    }

    /// Structural problems that make the manifest untrustworthy.
    pub fn validate(&self) -> Vec<Issue> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let id_ok = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                && s.chars().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.')
                })
        };
        let declared: BTreeSet<&String> = self.platforms.iter().collect();
        for f in &self.features {
            if !id_ok(&f.id) {
                out.push(Issue::error(
                    "bad_id",
                    Some(&f.id),
                    None,
                    format!("feature id `{}` must match [a-z0-9][a-z0-9_.-]*", f.id),
                ));
            }
            if !seen.insert(f.id.clone()) {
                out.push(Issue::error(
                    "duplicate_id",
                    Some(&f.id),
                    None,
                    format!("feature id `{}` appears more than once", f.id),
                ));
            }
            if !declared.is_empty() {
                for p in f.platforms.keys() {
                    if !declared.contains(p) {
                        out.push(Issue::error(
                            "unknown_platform",
                            Some(&f.id),
                            Some(p),
                            format!("platform `{p}` is not in the manifest `platforms` list"),
                        ));
                    }
                }
            }
            for r in f.require.iter().flatten() {
                let known = if declared.is_empty() {
                    f.platforms.contains_key(r)
                } else {
                    declared.contains(r)
                };
                if !known {
                    out.push(Issue::error(
                        "bad_require",
                        Some(&f.id),
                        Some(r),
                        format!("`require` names unknown platform `{r}`"),
                    ));
                }
            }
        }
        out
    }
}

// ------------------------------------------------------------------ issues

#[derive(Debug, Clone, Serialize)]
pub struct Issue {
    /// `error` fails `parity check`; `warning` fails it only with `--strict`.
    pub severity: String,
    pub code: String,
    pub feature: Option<String>,
    pub platform: Option<String>,
    pub message: String,
}

impl Issue {
    fn new(sev: &str, code: &str, f: Option<&str>, p: Option<&str>, message: String) -> Self {
        Self {
            severity: sev.into(),
            code: code.into(),
            feature: f.map(str::to_string),
            platform: p.map(str::to_string),
            message,
        }
    }
    fn error(code: &str, f: Option<&str>, p: Option<&str>, m: String) -> Self {
        Self::new("error", code, f, p, m)
    }
    fn warning(code: &str, f: Option<&str>, p: Option<&str>, m: String) -> Self {
        Self::new("warning", code, f, p, m)
    }
}

// ------------------------------------------------------------------ matching

pub struct Matcher {
    set: Option<GlobSet>,
}

impl Matcher {
    /// A pattern without glob characters is treated as a path prefix (`ios/Checkout` matches the folder).
    pub fn new(patterns: &[String]) -> Result<Self> {
        if patterns.is_empty() {
            return Ok(Self { set: None });
        }
        let mut b = GlobSetBuilder::new();
        for p in patterns {
            let p = p.trim_start_matches("./");
            b.add(Glob::new(p).with_context(|| format!("bad glob `{p}`"))?);
            if !p.contains(['*', '?', '[', '{']) {
                b.add(Glob::new(&format!("{}/**", p.trim_end_matches('/')))?);
            }
        }
        Ok(Self {
            set: Some(b.build()?),
        })
    }

    pub fn matches(&self, path: &str) -> bool {
        self.set.as_ref().is_some_and(|s| s.is_match(path))
    }
}

/// Repository files (respecting .gitignore), repo-relative with `/` separators.
pub fn list_files(repo: &Path) -> Vec<String> {
    let mut v = Vec::new();
    let w = ignore::WalkBuilder::new(repo)
        .hidden(false)
        .filter_entry(|e| {
            !matches!(
                e.file_name().to_string_lossy().as_ref(),
                ".git" | "node_modules" | "target" | "Pods" | "DerivedData"
            )
        })
        .build();
    for e in w.flatten() {
        if e.file_type().is_some_and(|t| t.is_file()) {
            if let Ok(rel) = e.path().strip_prefix(repo) {
                v.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    v.sort();
    v
}

// ------------------------------------------------------------------ status

#[derive(Debug, Clone, Serialize)]
pub struct SymbolObs {
    pub name: String,
    /// `None`: not checked (no index available).
    pub found: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlatformObs {
    pub platform: String,
    /// Status as written in the manifest (`undeclared` when the feature omits this platform).
    pub declared: String,
    pub paths_declared: usize,
    pub paths_matched: usize,
    pub tests_declared: usize,
    pub tests_matched: usize,
    pub symbols: Vec<SymbolObs>,
    /// Declared `implemented` and the manifest's claim is backed by files that exist.
    pub verified: bool,
    pub required: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SchemaObs {
    pub path: String,
    pub exists: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FeatureStatus {
    pub id: String,
    pub name: Option<String>,
    pub owner: Option<String>,
    pub lifecycle: String,
    pub platforms: Vec<PlatformObs>,
    /// full | partial | none | unverified | not_applicable
    pub parity: String,
    /// Required platforms that are not implemented.
    pub gaps: Vec<String>,
    pub schemas: Vec<SchemaObs>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Summary {
    pub features: usize,
    pub full: usize,
    pub partial: usize,
    pub none: usize,
    pub unverified: usize,
    pub not_applicable: usize,
    pub errors: usize,
    pub warnings: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusReport {
    pub manifest: String,
    pub version: u32,
    pub platforms: Vec<String>,
    pub features: Vec<FeatureStatus>,
    pub issues: Vec<Issue>,
    pub summary: Summary,
}

/// `symbol_lookup`: `None` when no index is available (symbols are then reported as not checked).
pub fn status(
    m: &Manifest,
    files: &[String],
    symbol_lookup: Option<&dyn Fn(&str) -> bool>,
    only: Option<&str>,
) -> Result<StatusReport> {
    let mut issues = m.validate();
    let platforms = m.all_platforms();
    let fileset: BTreeSet<&str> = files.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    for f in &m.features {
        if only.is_some_and(|o| o != f.id) {
            continue;
        }
        let lifecycle = f.status.unwrap_or(FeatureLifecycle::Active);
        let mut plats = Vec::new();
        for p in &platforms {
            let Some(e) = f.platforms.get(p) else {
                issues.push(Issue::warning(
                    "undeclared_platform",
                    Some(&f.id),
                    Some(p),
                    format!("feature `{}` does not say anything about platform `{p}` (declare it, or mark it not_applicable)", f.id),
                ));
                plats.push(PlatformObs {
                    platform: p.clone(),
                    declared: "undeclared".into(),
                    paths_declared: 0,
                    paths_matched: 0,
                    tests_declared: 0,
                    tests_matched: 0,
                    symbols: vec![],
                    verified: false,
                    required: f.require.as_ref().is_none_or(|r| r.contains(p))
                        && lifecycle != FeatureLifecycle::Deprecated,
                });
                continue;
            };
            let pm =
                Matcher::new(&e.paths).with_context(|| format!("feature {} / {p}: paths", f.id))?;
            let tm =
                Matcher::new(&e.tests).with_context(|| format!("feature {} / {p}: tests", f.id))?;
            let paths_matched = files.iter().filter(|x| pm.matches(x)).count();
            let tests_matched = files.iter().filter(|x| tm.matches(x)).count();
            let symbols: Vec<SymbolObs> = e
                .symbols
                .iter()
                .map(|s| SymbolObs {
                    name: s.clone(),
                    found: symbol_lookup.map(|l| l(s)),
                })
                .collect();
            let implemented = e.status == PlatformStatus::Implemented;
            let mut verified = implemented;
            if implemented {
                if e.paths.is_empty() {
                    issues.push(Issue::error(
                        "implemented_without_paths",
                        Some(&f.id),
                        Some(p),
                        format!("`{}` on {p} is `implemented` but declares no paths, so the claim cannot be checked", f.id),
                    ));
                    verified = false;
                } else if paths_matched == 0 {
                    issues.push(Issue::error(
                        "paths_match_nothing",
                        Some(&f.id),
                        Some(p),
                        format!("`{}` on {p} is `implemented` but none of {:?} match a file (renamed or deleted?)", f.id, e.paths),
                    ));
                    verified = false;
                }
                if tests_matched == 0 {
                    // File existence of the implementation is not verification.
                    verified = false;
                    issues.push(Issue::warning(
                        "tests_missing",
                        Some(&f.id),
                        Some(p),
                        if e.tests.is_empty() {
                            format!("`{}` on {p} is implemented but declares no tests, so it cannot be verified", f.id)
                        } else {
                            format!(
                                "`{}` on {p}: none of the declared test paths {:?} match a file",
                                f.id, e.tests
                            )
                        },
                    ));
                }
                for s in symbols.iter().filter(|s| s.found == Some(false)) {
                    issues.push(Issue::warning(
                        "symbol_not_found",
                        Some(&f.id),
                        Some(p),
                        format!("`{}` on {p}: symbol `{}` is not in the index (run `agensrc map`, or it was renamed)", f.id, s.name),
                    ));
                }
            } else if e.status == PlatformStatus::InProgress
                && !e.paths.is_empty()
                && paths_matched == 0
            {
                issues.push(Issue::warning(
                    "paths_match_nothing",
                    Some(&f.id),
                    Some(p),
                    format!(
                        "`{}` on {p} is in progress and none of {:?} match a file yet",
                        f.id, e.paths
                    ),
                ));
            }
            let required = match &f.require {
                Some(r) => r.contains(p),
                None => !matches!(
                    e.status,
                    PlatformStatus::NotApplicable | PlatformStatus::Deprecated
                ),
            } && lifecycle != FeatureLifecycle::Deprecated;
            plats.push(PlatformObs {
                platform: p.clone(),
                declared: e.status.as_str().into(),
                paths_declared: e.paths.len(),
                paths_matched,
                tests_declared: e.tests.len(),
                tests_matched,
                symbols,
                verified,
                required,
            });
        }
        let required: Vec<&PlatformObs> = plats.iter().filter(|p| p.required).collect();
        let gaps: Vec<String> = required
            .iter()
            .filter(|p| p.declared != "implemented")
            .map(|p| p.platform.clone())
            .collect();
        let parity = if required.is_empty() {
            "not_applicable"
        } else if gaps.is_empty() {
            if required.iter().all(|p| p.verified) {
                "full"
            } else {
                "unverified"
            }
        } else if required.iter().any(|p| p.declared == "implemented") {
            "partial"
        } else {
            "none"
        };
        if lifecycle == FeatureLifecycle::Active && !gaps.is_empty() {
            issues.push(Issue::warning(
                "parity_gap",
                Some(&f.id),
                None,
                format!(
                    "active feature `{}` is not implemented on: {}",
                    f.id,
                    gaps.join(", ")
                ),
            ));
        }
        let schemas: Vec<SchemaObs> = f
            .schemas
            .iter()
            .map(|s| SchemaObs {
                path: s.clone(),
                exists: fileset.contains(s.as_str()),
            })
            .collect();
        for s in schemas.iter().filter(|s| !s.exists) {
            issues.push(Issue::error(
                "schema_missing",
                Some(&f.id),
                None,
                format!(
                    "`{}` references schema {} which does not exist",
                    f.id, s.path
                ),
            ));
        }
        out.push(FeatureStatus {
            id: f.id.clone(),
            name: f.name.clone(),
            owner: f.owner.clone(),
            lifecycle: match lifecycle {
                FeatureLifecycle::Planned => "planned",
                FeatureLifecycle::Active => "active",
                FeatureLifecycle::Deprecated => "deprecated",
            }
            .into(),
            platforms: plats,
            parity: parity.into(),
            gaps,
            schemas,
        });
    }
    if let Some(o) = only {
        if out.is_empty() {
            bail!("no feature `{o}` in the manifest");
        }
    }
    let mut s = Summary {
        features: out.len(),
        ..Default::default()
    };
    for f in &out {
        match f.parity.as_str() {
            "full" => s.full += 1,
            "partial" => s.partial += 1,
            "none" => s.none += 1,
            "unverified" => s.unverified += 1,
            _ => s.not_applicable += 1,
        }
    }
    s.errors = issues.iter().filter(|i| i.severity == "error").count();
    s.warnings = issues.iter().filter(|i| i.severity == "warning").count();
    Ok(StatusReport {
        manifest: MANIFEST_PATH.into(),
        version: m.version,
        platforms,
        features: out,
        issues,
        summary: s,
    })
}

// ------------------------------------------------------------------ diff / drift

#[derive(Debug, Clone, Serialize)]
pub struct ManifestChange {
    pub feature: String,
    pub platform: Option<String>,
    /// feature_added | feature_removed | platform_added | platform_removed | status_changed | lifecycle_changed
    pub kind: String,
    pub from: Option<String>,
    pub to: Option<String>,
}

pub fn diff_manifests(old: &Manifest, new: &Manifest) -> Vec<ManifestChange> {
    let mut v = Vec::new();
    let ch = |f: &str, p: Option<&str>, k: &str, from: Option<String>, to: Option<String>| {
        ManifestChange {
            feature: f.into(),
            platform: p.map(str::to_string),
            kind: k.into(),
            from,
            to,
        }
    };
    let lifecycle =
        |f: &Feature| format!("{:?}", f.status.unwrap_or(FeatureLifecycle::Active)).to_lowercase();
    for nf in &new.features {
        match old.feature(&nf.id) {
            None => v.push(ch(&nf.id, None, "feature_added", None, Some(lifecycle(nf)))),
            Some(of) => {
                if lifecycle(of) != lifecycle(nf) {
                    v.push(ch(
                        &nf.id,
                        None,
                        "lifecycle_changed",
                        Some(lifecycle(of)),
                        Some(lifecycle(nf)),
                    ));
                }
                let plats: BTreeSet<&String> =
                    of.platforms.keys().chain(nf.platforms.keys()).collect();
                for p in plats {
                    match (of.platforms.get(p), nf.platforms.get(p)) {
                        (None, Some(n)) => v.push(ch(
                            &nf.id,
                            Some(p),
                            "platform_added",
                            None,
                            Some(n.status.as_str().into()),
                        )),
                        (Some(o), None) => v.push(ch(
                            &nf.id,
                            Some(p),
                            "platform_removed",
                            Some(o.status.as_str().into()),
                            None,
                        )),
                        (Some(o), Some(n)) if o.status != n.status => v.push(ch(
                            &nf.id,
                            Some(p),
                            "status_changed",
                            Some(o.status.as_str().into()),
                            Some(n.status.as_str().into()),
                        )),
                        _ => {}
                    }
                }
            }
        }
    }
    for of in &old.features {
        if new.feature(&of.id).is_none() {
            v.push(ch(
                &of.id,
                None,
                "feature_removed",
                Some(lifecycle(of)),
                None,
            ));
        }
    }
    v
}

#[derive(Debug, Clone, Serialize)]
pub struct Drift {
    pub feature: String,
    pub touched: Vec<String>,
    pub untouched: Vec<String>,
    pub schemas_changed: Vec<String>,
    pub changed_files: Vec<String>,
}

/// Which platforms of each feature did `changed` touch? A feature touched on some required
/// platforms but not others is *drift*: not necessarily wrong, but worth a look.
pub fn drift(m: &Manifest, changed: &[String]) -> Result<Vec<Drift>> {
    let mut out = Vec::new();
    for f in &m.features {
        if f.status == Some(FeatureLifecycle::Deprecated) {
            continue;
        }
        let mut touched = Vec::new();
        let mut untouched = Vec::new();
        let mut files = BTreeSet::new();
        for (p, e) in &f.platforms {
            let pats: Vec<String> = e.paths.iter().chain(e.tests.iter()).cloned().collect();
            let required = match &f.require {
                Some(r) => r.contains(p),
                None => !matches!(
                    e.status,
                    PlatformStatus::NotApplicable | PlatformStatus::Deprecated
                ),
            };
            if !required {
                continue;
            }
            let mt = Matcher::new(&pats)?;
            let hit: Vec<&String> = changed.iter().filter(|c| mt.matches(c)).collect();
            if hit.is_empty() {
                untouched.push(p.clone());
            } else {
                touched.push(p.clone());
                files.extend(hit.into_iter().cloned());
            }
        }
        let schemas_changed: Vec<String> = f
            .schemas
            .iter()
            .filter(|s| changed.contains(s))
            .cloned()
            .collect();
        if !touched.is_empty() || !schemas_changed.is_empty() {
            out.push(Drift {
                feature: f.id.clone(),
                touched,
                untouched,
                schemas_changed,
                changed_files: files.into_iter().collect(),
            });
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ rendering

fn cell(p: &PlatformObs) -> String {
    match (p.declared.as_str(), p.verified) {
        ("implemented", true) => "implemented".into(),
        ("implemented", false) => "implemented (UNVERIFIED)".into(),
        (d, _) => d.replace('_', " "),
    }
}

pub fn render_markdown(r: &StatusReport) -> String {
    let mut s = String::from("## Feature parity\n\n");
    s.push_str(&format!(
        "{} feature(s): {} full, {} partial, {} none, {} unverified, {} not applicable. {} error(s), {} warning(s).\n\n",
        r.summary.features, r.summary.full, r.summary.partial, r.summary.none, r.summary.unverified, r.summary.not_applicable, r.summary.errors, r.summary.warnings
    ));
    s.push_str("| Feature |");
    for p in &r.platforms {
        s.push_str(&format!(" {p} |"));
    }
    s.push_str(" Parity |\n|---|");
    for _ in &r.platforms {
        s.push_str("---|");
    }
    s.push_str("---|\n");
    for f in &r.features {
        s.push_str(&format!(
            "| {} |",
            f.name.clone().unwrap_or_else(|| f.id.clone())
        ));
        for p in &r.platforms {
            let c = f
                .platforms
                .iter()
                .find(|x| &x.platform == p)
                .map(cell)
                .unwrap_or_else(|| "-".into());
            s.push_str(&format!(" {c} |"));
        }
        s.push_str(&format!(" {} |\n", f.parity));
    }
    if !r.issues.is_empty() {
        s.push_str("\n### Issues\n\n");
        for i in &r.issues {
            s.push_str(&format!(
                "- **{}** `{}`: {}\n",
                i.severity, i.code, i.message
            ));
        }
    }
    s.push_str("\n_Parity is what the manifest claims, checked against files on disk. It is not a test result._\n");
    s
}

pub fn render_terminal(r: &StatusReport) -> String {
    let mut s = String::new();
    let w = r
        .features
        .iter()
        .map(|f| f.id.len())
        .max()
        .unwrap_or(7)
        .max(7);
    s.push_str(&format!("{:<w$}  {:<11}", "feature", "parity"));
    for p in &r.platforms {
        s.push_str(&format!("  {p:<24}"));
    }
    s.push('\n');
    for f in &r.features {
        s.push_str(&format!("{:<w$}  {:<11}", f.id, f.parity));
        for p in &r.platforms {
            let c = f
                .platforms
                .iter()
                .find(|x| &x.platform == p)
                .map(cell)
                .unwrap_or_else(|| "-".into());
            s.push_str(&format!("  {c:<24}"));
        }
        s.push('\n');
    }
    for i in &r.issues {
        s.push_str(&format!("{}: [{}] {}\n", i.severity, i.code, i.message));
    }
    s.push_str(&format!(
        "{} feature(s): {} full, {} partial, {} none, {} unverified; {} error(s), {} warning(s)\n",
        r.summary.features,
        r.summary.full,
        r.summary.partial,
        r.summary.none,
        r.summary.unverified,
        r.summary.errors,
        r.summary.warnings
    ));
    s
}

pub const TEMPLATE: &str = r#"# Feature parity manifest (agensrc). Commit this file.
# Statuses per platform: not_started | in_progress | implemented | not_applicable | deprecated
# `paths` / `tests` are globs or folder prefixes, relative to the repository root.
# agensrc checks that what you claim exists on disk; it does not run your tests.
version: 1
platforms: [ios, android]

features:
  - id: example-feature
    name: Example feature
    owner: team-name
    status: active            # planned | active | deprecated
    platforms:
      ios:
        status: in_progress
        paths: ["ios/Sources/Example/**"]
        tests: ["ios/Tests/ExampleTests/**"]
        symbols: []           # optional: names expected in the `agensrc map` index
      android: not_started
    schemas: []               # optional: JSON Schema files this feature depends on
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn files(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    const M: &str = r#"
version: 1
platforms: [ios, android, web]
features:
  - id: login
    name: Login
    platforms:
      ios: { status: implemented, paths: ["ios/Login"], tests: ["ios/LoginTests/**"], symbols: [LoginViewModel] }
      android: { status: implemented, paths: ["android/**/login/**"], tests: [] }
      web: not_applicable
    schemas: ["schemas/login.schema.json"]
  - id: payments
    status: active
    platforms:
      ios: implemented
      android: in_progress
      web: not_started
"#;

    fn tree() -> Vec<String> {
        files(&[
            "ios/Login/LoginView.swift",
            "ios/LoginTests/LoginTests.swift",
            "android/app/src/main/login/Login.kt",
            "schemas/login.schema.json",
        ])
    }

    #[test]
    fn parses_short_and_full_entries() {
        let m = Manifest::parse(M).unwrap();
        assert_eq!(m.features.len(), 2);
        assert_eq!(
            m.features[1].platforms["ios"].status,
            PlatformStatus::Implemented
        );
        assert_eq!(m.features[0].platforms["ios"].paths, vec!["ios/Login"]);
    }

    #[test]
    fn rejects_unknown_fields_wrong_version_and_missing_status() {
        assert!(Manifest::parse("version: 2\nfeatures: []")
            .unwrap_err()
            .to_string()
            .contains("not supported"));
        assert!(Manifest::parse("version: 1\nfeatuers: []").is_err());
        assert!(Manifest::parse(
            "version: 1\nfeatures:\n  - id: a\n    platforms:\n      ios: { paths: [x] }\n"
        )
        .is_err());
        assert!(Manifest::parse(
            "version: 1\nfeatures:\n  - id: a\n    platforms:\n      ios: shipped\n"
        )
        .is_err());
    }

    #[test]
    fn status_distinguishes_verified_from_claimed() {
        let m = Manifest::parse(M).unwrap();
        let lookup = |s: &str| s == "LoginViewModel";
        let r = status(&m, &tree(), Some(&lookup), None).unwrap();
        let login = &r.features[0];
        // ios has files + tests; android is implemented with files but no tests, so not verified
        assert_eq!(login.parity, "unverified", "{:?}", r.issues);
        assert!(login
            .platforms
            .iter()
            .find(|p| p.platform == "ios")
            .is_some_and(|p| p.verified));
        assert!(login
            .platforms
            .iter()
            .find(|p| p.platform == "android")
            .is_some_and(|p| !p.verified));
        assert!(login
            .platforms
            .iter()
            .find(|p| p.platform == "web")
            .is_some_and(|p| !p.required));
        // android has no tests declared -> warning, not an error
        assert!(r
            .issues
            .iter()
            .any(|i| i.code == "tests_missing" && i.platform.as_deref() == Some("android")));
        let pay = &r.features[1];
        assert_eq!(pay.parity, "partial");
        assert_eq!(pay.gaps, vec!["android", "web"]);
        // `ios: implemented` with no paths is an error: the claim cannot be checked
        assert!(r
            .issues
            .iter()
            .any(|i| i.code == "implemented_without_paths"
                && i.feature.as_deref() == Some("payments")
                && i.severity == "error"));
        assert!(r.issues.iter().any(|i| i.code == "parity_gap"));
    }

    #[test]
    fn implemented_with_missing_files_is_unverified_error() {
        let m = Manifest::parse(M).unwrap();
        let r = status(
            &m,
            &files(&[
                "android/app/src/main/login/Login.kt",
                "schemas/login.schema.json",
            ]),
            None,
            None,
        )
        .unwrap();
        let login = &r.features[0];
        assert_eq!(login.parity, "unverified");
        assert!(r
            .issues
            .iter()
            .any(|i| i.code == "paths_match_nothing" && i.severity == "error"));
    }

    #[test]
    fn symbols_are_unchecked_without_an_index_and_warn_when_missing() {
        let m = Manifest::parse(M).unwrap();
        let r = status(&m, &tree(), None, None).unwrap();
        assert!(r.features[0].platforms[1].symbols.is_empty());
        let ios = r.features[0]
            .platforms
            .iter()
            .find(|p| p.platform == "ios")
            .unwrap();
        assert_eq!(ios.symbols[0].found, None);
        assert!(!r.issues.iter().any(|i| i.code == "symbol_not_found"));
        let none = |_: &str| false;
        let r = status(&m, &tree(), Some(&none), None).unwrap();
        assert!(r.issues.iter().any(|i| i.code == "symbol_not_found"));
    }

    #[test]
    fn missing_schema_and_undeclared_platform() {
        let m = Manifest::parse(
            "version: 1\nplatforms: [ios, android]\nfeatures:\n  - id: a\n    schemas: [nope.json]\n    platforms:\n      ios: not_started\n",
        )
        .unwrap();
        let r = status(&m, &[], None, None).unwrap();
        assert!(r.issues.iter().any(|i| i.code == "schema_missing"));
        assert!(r
            .issues
            .iter()
            .any(|i| i.code == "undeclared_platform" && i.platform.as_deref() == Some("android")));
        assert_eq!(r.features[0].parity, "none");
    }

    #[test]
    fn validation_catches_duplicates_bad_ids_and_unknown_platforms() {
        let m = Manifest::parse(
            "version: 1\nplatforms: [ios]\nfeatures:\n  - id: A b\n  - id: x\n    platforms: {tv: planned}\n    require: [ios, watch]\n  - id: x\n"
                .replace("planned", "not_started")
                .as_str(),
        )
        .unwrap();
        let codes: Vec<String> = m.validate().into_iter().map(|i| i.code).collect();
        for c in ["bad_id", "duplicate_id", "unknown_platform", "bad_require"] {
            assert!(codes.contains(&c.to_string()), "{c} in {codes:?}");
        }
    }

    #[test]
    fn filter_to_one_feature_and_unknown_feature_errors() {
        let m = Manifest::parse(M).unwrap();
        assert_eq!(
            status(&m, &tree(), None, Some("login"))
                .unwrap()
                .features
                .len(),
            1
        );
        assert!(status(&m, &tree(), None, Some("nope")).is_err());
    }

    #[test]
    fn matcher_treats_plain_paths_as_prefixes() {
        let m = Matcher::new(&files(&["ios/Login", "web/**/*.ts"])).unwrap();
        assert!(m.matches("ios/Login/A.swift"));
        assert!(m.matches("ios/Login"));
        assert!(!m.matches("ios/LoginTests/A.swift"));
        assert!(m.matches("web/src/a.ts"));
        assert!(!Matcher::new(&[]).unwrap().matches("x"));
    }

    #[test]
    fn manifest_diff_reports_status_transitions() {
        let old = Manifest::parse(M).unwrap();
        let mut new = old.clone();
        new.features[1].platforms.get_mut("android").unwrap().status = PlatformStatus::Implemented;
        new.features.remove(0);
        new.features.push(Feature {
            id: "search".into(),
            name: None,
            owner: None,
            status: Some(FeatureLifecycle::Planned),
            platforms: BTreeMap::new(),
            require: None,
            schemas: vec![],
            notes: None,
        });
        let d = diff_manifests(&old, &new);
        let kinds: Vec<(&str, &str)> = d
            .iter()
            .map(|c| (c.feature.as_str(), c.kind.as_str()))
            .collect();
        assert!(kinds.contains(&("payments", "status_changed")));
        assert!(kinds.contains(&("login", "feature_removed")));
        assert!(kinds.contains(&("search", "feature_added")));
    }

    #[test]
    fn drift_flags_one_sided_changes() {
        let m = Manifest::parse(M).unwrap();
        let d = drift(
            &m,
            &files(&["ios/Login/LoginView.swift", "schemas/login.schema.json"]),
        )
        .unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].feature, "login");
        assert_eq!(d[0].touched, vec!["ios"]);
        assert_eq!(d[0].untouched, vec!["android"]);
        assert_eq!(d[0].schemas_changed, vec!["schemas/login.schema.json"]);
        assert!(drift(&m, &files(&["README.md"])).unwrap().is_empty());
    }

    #[test]
    fn renderers_do_not_overclaim() {
        let m = Manifest::parse(M).unwrap();
        let r = status(
            &m,
            &files(&[
                "android/app/src/main/login/Login.kt",
                "schemas/login.schema.json",
            ]),
            None,
            None,
        )
        .unwrap();
        let md = render_markdown(&r);
        assert!(md.contains("implemented (UNVERIFIED)"));
        assert!(md.contains("not a test result"));
        assert!(render_terminal(&r).contains("unverified"));
    }

    #[test]
    fn template_is_a_valid_manifest() {
        let m = Manifest::parse(TEMPLATE).unwrap();
        assert!(m.validate().is_empty());
        let r = status(&m, &files(&[]), None, None).unwrap();
        assert_eq!(r.summary.errors, 0);
    }
}
