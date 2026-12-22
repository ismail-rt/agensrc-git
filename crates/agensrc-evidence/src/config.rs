//! `.agensrc/evidence.toml` — optional, every key has a default or is auto-detected.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EvidenceConfig {
    pub xcode: XcodeConfig,
    pub gradle: GradleConfig,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct XcodeConfig {
    pub workspace: Option<String>,
    pub project: Option<String>,
    pub scheme: Option<String>,
    pub destination: Option<String>,
    pub configuration: Option<String>,
    pub timeout_secs: Option<u64>,
    pub extra_args: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GradleConfig {
    /// Directory (relative to repo root) containing settings.gradle(.kts)
    pub project_dir: Option<String>,
    pub build_task: Option<String>,
    pub test_task: Option<String>,
    pub lint_task: Option<String>,
    pub connected_task: Option<String>,
    pub timeout_secs: Option<u64>,
    pub extra_args: Vec<String>,
}

impl EvidenceConfig {
    pub fn load(repo: &Path) -> Result<Self> {
        let p = repo.join(".agensrc").join("evidence.toml");
        if !p.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&p)?;
        toml::from_str(&text).with_context(|| format!("parse {}", p.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_partial_config() {
        let c: EvidenceConfig = toml::from_str(
            "[xcode]\nscheme = \"App\"\ndestination = \"platform=macOS\"\n[gradle]\ntest_task = \"testReleaseUnitTest\"\n",
        )
        .unwrap();
        assert_eq!(c.xcode.scheme.as_deref(), Some("App"));
        assert_eq!(c.gradle.test_task.as_deref(), Some("testReleaseUnitTest"));
        assert!(c.gradle.build_task.is_none());
    }
}
