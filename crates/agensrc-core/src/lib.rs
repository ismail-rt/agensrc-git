//! Shared types, hashing, paths, and SQLite store for agensrc.

pub mod codex;
mod coord;
mod gitctx;
mod hooks;
mod store;
mod types;

pub use hooks::{
    default_policy_toml, ensure_enforce_policy, hooks_dir, install_hooks, soft_policy_toml, HOOKS_DIR,
};
pub use coord::{CoordTx, COORD_DB, COORD_SCHEMA_VERSION};
pub use gitctx::{parse_worktree_porcelain, GitContext, WorktreeEntry};
pub use store::{Store, StoreError};
pub use types::*;

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const AGENSRC_DIR: &str = ".agensrc";
pub const INDEX_DB: &str = "index.db";
pub const POLICY_FILE: &str = "policy.toml";
pub const SESSIONS_DIR: &str = "sessions";

/// Locate repo root by walking up for `.git`, then `.agensrc` parent.
pub fn find_repo_root(start: &Path) -> anyhow::Result<PathBuf> {
    let mut cur = start.canonicalize().unwrap_or_else(|_| start.to_path_buf());
    loop {
        if cur.join(".git").exists() {
            return Ok(cur);
        }
        if !cur.pop() {
            anyhow::bail!("not inside a git repository (no .git found from {})", start.display());
        }
    }
}

pub fn agensrc_dir(repo: &Path) -> PathBuf {
    repo.join(AGENSRC_DIR)
}

pub fn index_path(repo: &Path) -> PathBuf {
    agensrc_dir(repo).join(INDEX_DB)
}

pub fn content_id(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

pub fn content_id_json<T: serde::Serialize>(value: &T) -> anyhow::Result<String> {
    let bytes = serde_json::to_vec(value)?;
    Ok(content_id(&bytes))
}

/// Repo policy controlling land enforcement.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Policy {
    pub require_agensrc_land: bool,
    pub block_bare_git_commit: bool,
    pub allow_force: bool,
    pub allow_skip_evidence: bool,
    pub evidence_commands: Vec<String>,
    pub lease_ttl_secs: u64,
    /// Leases whose holder has not heart-beaten for this long are reported `stale`.
    #[serde(default = "default_heartbeat_timeout")]
    pub heartbeat_timeout_secs: u64,
    /// JSON Schema compatibility in merge-check/land: `off` (default), `warn`, or `block`
    /// (block only on `breaking`; unknown/unsupported results are always warnings).
    #[serde(default = "default_schema_compat")]
    pub schema_compat: String,
    /// `backward`, `forward` or `full` (default).
    #[serde(default = "default_schema_direction")]
    pub schema_direction: String,
    /// With `schema_compat = "block"`, also block `unknown` and `unsupported` outcomes.
    #[serde(default)]
    pub schema_strict: bool,
    /// Named bundle of defaults for the opt-in checks: advisory | development | pull_request | release.
    /// Explicit keys always win. No profile means the legacy behaviour (all opt-in checks off).
    #[serde(default)]
    pub profile: Option<String>,
    /// Feature parity gate at land: `off` (default), `warn`, `block` (errors), `strict` (errors and warnings).
    #[serde(default = "default_parity")]
    pub parity: String,
    /// `[[impact]]` rules: changed paths that require evidence.
    #[serde(default)]
    pub impact_rules: Vec<ImpactRule>,
    /// Problems found while reading the policy (ignored profile, invalid rules, bad TOML).
    #[serde(default)]
    pub policy_warnings: Vec<String>,
}

/// "If a changed file matches `paths`, the intent must carry fresh, passing evidence for each
/// `require_evidence` entry (`provider:kind`, e.g. `xcode:test`, `gradle:lint`)."
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct ImpactRule {
    pub name: String,
    pub paths: Vec<String>,
    #[serde(default)]
    pub require_evidence: Vec<String>,
    /// `warn` or `block`. Default comes from the profile (`block` when there is no profile).
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

pub const PROFILES: &[&str] = &["advisory", "development", "pull_request", "release"];

fn default_parity() -> String {
    "off".into()
}

/// (schema_compat, schema_strict, parity, impact rule default severity)
pub fn profile_defaults(profile: &str) -> Option<(&'static str, bool, &'static str, &'static str)> {
    match profile {
        "advisory" => Some(("warn", false, "off", "warn")),
        "development" => Some(("warn", false, "warn", "warn")),
        "pull_request" => Some(("block", false, "block", "block")),
        "release" => Some(("block", true, "strict", "block")),
        _ => None,
    }
}

impl Policy {
    pub fn rule_severity(&self, rule: &ImpactRule) -> String {
        if let Some(s) = &rule.severity {
            return s.clone();
        }
        self.profile
            .as_deref()
            .and_then(profile_defaults)
            .map(|d| d.3.to_string())
            .unwrap_or_else(|| "block".into())
    }
}

fn default_schema_compat() -> String {
    "off".into()
}

fn default_schema_direction() -> String {
    "full".into()
}

fn default_heartbeat_timeout() -> u64 {
    900
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            require_agensrc_land: true,
            block_bare_git_commit: true,
            allow_force: false,
            allow_skip_evidence: false,
            evidence_commands: vec![],
            lease_ttl_secs: 3600,
            heartbeat_timeout_secs: default_heartbeat_timeout(),
            schema_compat: default_schema_compat(),
            schema_direction: default_schema_direction(),
            schema_strict: false,
            profile: None,
            parity: default_parity(),
            impact_rules: vec![],
            policy_warnings: vec![],
        }
    }
}

pub fn load_policy(repo: &Path) -> Policy {
    let path = agensrc_dir(repo).join(POLICY_FILE);
    if !path.exists() {
        return Policy::default();
    }
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    parse_policy_toml(&text)
}

pub fn parse_policy_toml(text: &str) -> Policy {
    let mut policy = Policy::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            let v = v.trim().trim_matches('"');
            match k {
                "require_agensrc_land" => policy.require_agensrc_land = v == "true",
                "block_bare_git_commit" => policy.block_bare_git_commit = v == "true",
                "allow_force" => policy.allow_force = v == "true",
                "allow_skip_evidence" => policy.allow_skip_evidence = v == "true",
                "schema_compat" if matches!(v, "off" | "warn" | "block") => {
                    policy.schema_compat = v.to_string();
                }
                "schema_direction" if matches!(v, "backward" | "forward" | "full") => {
                    policy.schema_direction = v.to_string();
                }
                "heartbeat_timeout_secs" => {
                    if let Ok(n) = v.parse() {
                        policy.heartbeat_timeout_secs = n;
                    }
                }
                "lease_ttl_secs" => {
                    if let Ok(n) = v.parse() {
                        policy.lease_ttl_secs = n;
                    }
                }
                "evidence_commands" => {
                    let inner = v.trim_start_matches('[').trim_end_matches(']');
                    policy.evidence_commands = inner
                        .split(',')
                        .map(|s| s.trim().trim_matches('"').to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
                _ => {}
            }
        }
    }
    apply_structured_policy(text, &mut policy);
    policy
}

/// Second pass with a real TOML parser for the keys the line parser cannot express:
/// `profile`, `parity`, `schema_strict` and `[[impact]]`. A file that is not valid TOML keeps
/// the legacy behaviour and records a warning instead of failing.
fn apply_structured_policy(text: &str, policy: &mut Policy) {
    let table = match text.parse::<toml::Table>() {
        Ok(t) => t,
        Err(e) => {
            if text.contains("profile") || text.contains("[[impact]]") {
                policy.policy_warnings.push(format!(
                    "policy.toml is not valid TOML ({}); `profile` and `[[impact]]` were ignored",
                    e.message()
                ));
            }
            return;
        }
    };
    let explicit = |k: &str| table.contains_key(k);
    if let Some(v) = table.get("parity").and_then(|v| v.as_str()) {
        if matches!(v, "off" | "warn" | "block" | "strict") {
            policy.parity = v.to_string();
        } else {
            policy.policy_warnings.push(format!("parity = \"{v}\" is not one of off|warn|block|strict; ignored"));
        }
    }
    if let Some(b) = table.get("schema_strict").and_then(|v| v.as_bool()) {
        policy.schema_strict = b;
    }
    if let Some(p) = table.get("profile").and_then(|v| v.as_str()) {
        match profile_defaults(p) {
            Some((compat, strict, parity, _)) => {
                policy.profile = Some(p.to_string());
                if !explicit("schema_compat") {
                    policy.schema_compat = compat.to_string();
                }
                if !explicit("schema_strict") {
                    policy.schema_strict = strict;
                }
                if !explicit("parity") {
                    policy.parity = parity.to_string();
                }
            }
            None => policy.policy_warnings.push(format!(
                "unknown profile `{p}` (expected one of {}); no profile applied",
                PROFILES.join(", ")
            )),
        }
    }
    if let Some(arr) = table.get("impact").and_then(|v| v.as_array()) {
        for (i, item) in arr.iter().enumerate() {
            match item.clone().try_into::<ImpactRule>() {
                Ok(rule) => {
                    let mut bad = None;
                    if rule.name.trim().is_empty() {
                        bad = Some("needs a name".to_string());
                    } else if rule.paths.is_empty() {
                        bad = Some("needs at least one path glob".to_string());
                    } else if let Some(r) = rule.require_evidence.iter().find(|r| !valid_requirement(r)) {
                        bad = Some(format!("requirement `{r}` must look like provider:kind, e.g. xcode:test"));
                    } else if rule.severity.as_deref().is_some_and(|s| s != "warn" && s != "block") {
                        bad = Some("severity must be warn or block".to_string());
                    }
                    match bad {
                        Some(why) => policy.policy_warnings.push(format!("[[impact]] #{} `{}` ignored: {why}", i + 1, rule.name)),
                        None => policy.impact_rules.push(rule),
                    }
                }
                Err(e) => policy.policy_warnings.push(format!("[[impact]] #{} ignored: {}", i + 1, e.message())),
            }
        }
    }
}

fn valid_requirement(r: &str) -> bool {
    match r.split_once(':') {
        Some((p, k)) => {
            !p.is_empty()
                && !k.is_empty()
                && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_id_stable() {
        assert_eq!(content_id(b"hello"), content_id(b"hello"));
        assert_ne!(content_id(b"hello"), content_id(b"world"));
    }

    #[test]
    fn policy_parse() {
        let p = parse_policy_toml(
            r#"
require_agensrc_land = true
lease_ttl_secs = 120
evidence_commands = ["cargo test -q", "npm test"]
allow_force = true
"#,
        );
        assert!(p.require_agensrc_land);
        assert_eq!(p.lease_ttl_secs, 120);
        assert_eq!(p.evidence_commands.len(), 2);
        assert!(p.allow_force);
    }

    #[test]
    fn profiles_set_defaults_and_explicit_keys_win() {
        let none = parse_policy_toml("require_agensrc_land = true\n");
        assert_eq!((none.profile.clone(), none.schema_compat.as_str(), none.parity.as_str()), (None, "off", "off"));
        let pr = parse_policy_toml("profile = \"pull_request\"\n");
        assert_eq!((pr.schema_compat.as_str(), pr.parity.as_str(), pr.schema_strict), ("block", "block", false));
        let rel = parse_policy_toml("profile = \"release\"\n");
        assert_eq!((rel.schema_compat.as_str(), rel.parity.as_str(), rel.schema_strict), ("block", "strict", true));
        let adv = parse_policy_toml("profile = \"advisory\"\n");
        assert_eq!((adv.schema_compat.as_str(), adv.parity.as_str()), ("warn", "off"));
        let over = parse_policy_toml("profile = \"release\"\nschema_compat = \"warn\"\nparity = \"off\"\n");
        assert_eq!((over.schema_compat.as_str(), over.parity.as_str(), over.schema_strict), ("warn", "off", true));
        let bad = parse_policy_toml("profile = \"yolo\"\n");
        assert!(bad.profile.is_none());
        assert!(bad.policy_warnings[0].contains("unknown profile"));
    }

    #[test]
    fn impact_rules_parse_and_invalid_ones_are_reported_not_applied() {
        let p = parse_policy_toml(
            r#"
require_agensrc_land = true
profile = "development"

[[impact]]
name = "ios"
paths = ["ios/**"]
require_evidence = ["xcode:test"]

[[impact]]
name = "android"
paths = ["android/**"]
require_evidence = ["gradle:test", "gradle:lint"]
severity = "block"
message = "run gradle"

[[impact]]
name = "broken"
paths = []

[[impact]]
name = "bad-req"
paths = ["x"]
require_evidence = ["nocolon"]
"#,
        );
        assert!(p.require_agensrc_land);
        assert_eq!(p.impact_rules.len(), 2);
        assert_eq!(p.policy_warnings.len(), 2, "{:?}", p.policy_warnings);
        // profile default (development => warn) unless the rule says otherwise
        assert_eq!(p.rule_severity(&p.impact_rules[0]), "warn");
        assert_eq!(p.rule_severity(&p.impact_rules[1]), "block");
        let no_profile = parse_policy_toml("[[impact]]\nname = \"a\"\npaths = [\"x\"]\n");
        assert_eq!(no_profile.rule_severity(&no_profile.impact_rules[0]), "block");
    }

    #[test]
    fn invalid_toml_keeps_legacy_keys_and_warns() {
        let p = parse_policy_toml("allow_force = true\nprofile = pull request\n");
        assert!(p.allow_force);
        assert!(p.profile.is_none());
        assert!(p.policy_warnings.iter().any(|w| w.contains("not valid TOML")));
    }

    #[test]
    fn schema_policy_defaults_off_and_rejects_bad_values() {
        let d = parse_policy_toml("");
        assert_eq!((d.schema_compat.as_str(), d.schema_direction.as_str()), ("off", "full"));
        let p = parse_policy_toml("schema_compat = \"block\"\nschema_direction = \"backward\"\n");
        assert_eq!((p.schema_compat.as_str(), p.schema_direction.as_str()), ("block", "backward"));
        let bad = parse_policy_toml("schema_compat = \"yes\"\nschema_direction = \"sideways\"\n");
        assert_eq!((bad.schema_compat.as_str(), bad.schema_direction.as_str()), ("off", "full"));
    }
}
