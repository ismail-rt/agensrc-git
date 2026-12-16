//! Shared types, hashing, paths, and SQLite store for agensrc.

mod hooks;
mod store;
mod types;

pub use hooks::{
    default_policy_toml, ensure_enforce_policy, hooks_dir, install_hooks, soft_policy_toml, HOOKS_DIR,
};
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
    policy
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
}
