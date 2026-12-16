//! Hook templates installed into `.agensrc/hooks/` and harness configs.

use anyhow::{Context, Result};
use std::fs;
use std::path::Path;
use std::process::Command;

pub const HOOKS_DIR: &str = "hooks";

pub fn hooks_dir(repo: &Path) -> std::path::PathBuf {
    crate::agensrc_dir(repo).join(HOOKS_DIR)
}

const COMMIT_MSG: &str = r#"#!/usr/bin/env bash
# agensrc commit-msg — require land trailers when policy is on
set -euo pipefail

ROOT="$(git rev-parse --show-toplevel 2>/dev/null || true)"
[[ -z "${ROOT}" ]] && exit 0

POLICY="${ROOT}/.agensrc/policy.toml"
[[ -f "${POLICY}" ]] || exit 0

if ! grep -q 'block_bare_git_commit = true' "${POLICY}" 2>/dev/null; then
  exit 0
fi

MSG_FILE="${1:-}"
[[ -n "${MSG_FILE}" && -f "${MSG_FILE}" ]] || exit 0

# Land commits must carry Intent id + Session trailers
if grep -qE '^Intent: [a-f0-9]{16,}' "${MSG_FILE}" \
  && grep -qE '^Session: ' "${MSG_FILE}" \
  && grep -qE '^Agents: ' "${MSG_FILE}"; then
  exit 0
fi

echo "agensrc: bare git commit blocked. Use \`agensrc land\` (Intent/Session/Agents trailers required)." >&2
exit 1
"#;

const PRE_PUSH: &str = r#"#!/usr/bin/env bash
# agensrc pre-push — verify trailers on commits being pushed
set -euo pipefail

ROOT="$(git rev-parse --show-toplevel 2>/dev/null || true)"
[[ -z "${ROOT}" ]] && exit 0

POLICY="${ROOT}/.agensrc/policy.toml"
[[ -f "${POLICY}" ]] || exit 0

if ! grep -q 'require_agensrc_land = true' "${POLICY}" 2>/dev/null; then
  exit 0
fi

AGENSRC_BIN="${AGENSRC_BIN:-agensrc}"
if ! command -v "${AGENSRC_BIN}" >/dev/null 2>&1; then
  # try repo-local cargo target
  if [[ -x "${ROOT}/target/debug/agensrc" ]]; then
    AGENSRC_BIN="${ROOT}/target/debug/agensrc"
  elif [[ -x "${ROOT}/target/release/agensrc" ]]; then
    AGENSRC_BIN="${ROOT}/target/release/agensrc"
  else
    echo "agensrc: pre-push skip — agensrc binary not on PATH" >&2
    exit 0
  fi
fi

while read -r local_ref local_sha remote_ref remote_sha; do
  if [[ "${local_sha}" =~ ^0+$ ]]; then
    continue
  fi
  if [[ "${remote_sha}" =~ ^0+$ ]]; then
    range="${local_sha}"
    # verify last 20 commits on new branch
    if ! "${AGENSRC_BIN}" --repo "${ROOT}" verify --range "${local_sha}~20..${local_sha}" 2>/dev/null; then
      "${AGENSRC_BIN}" --repo "${ROOT}" verify --range "${local_sha}" || {
        echo "agensrc: pre-push verify failed for ${local_ref}" >&2
        exit 1
      }
    fi
  else
    if ! "${AGENSRC_BIN}" --repo "${ROOT}" verify --range "${remote_sha}..${local_sha}"; then
      echo "agensrc: pre-push verify failed for ${local_ref}" >&2
      exit 1
    fi
  fi
done
"#;

const CURSOR_HOOKS: &str = r#"{
  "version": 1,
  "hooks": {
    "beforeShellExecution": [
      {
        "command": "agensrc",
        "matcher": "git\\s+commit",
        "message": "Use `agensrc land` instead of bare `git commit` when agensrc policy is on."
      }
    ]
  }
}
"#;

const CLAUDE_SETTINGS: &str = r#"{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "echo \"$TOOL_INPUT\" | grep -Eiq 'git[[:space:]]+commit' && echo 'Use agensrc land instead of git commit' && exit 2 || exit 0"
          }
        ]
      }
    ]
  }
}
"#;

pub fn default_policy_toml() -> &'static str {
    r#"# Agensrc policy — see docs/protocol.md
require_agensrc_land = true
block_bare_git_commit = true
allow_force = false
allow_skip_evidence = false
lease_ttl_secs = 3600
# evidence_commands = ["cargo test -q"]
"#
}

/// Soft attach: map/ask ready, bare git commit still allowed.
pub fn soft_policy_toml() -> &'static str {
    r#"# Agensrc policy — soft (map/ask only). Use `agensrc init --enforce` for land gates.
require_agensrc_land = false
block_bare_git_commit = false
allow_force = false
allow_skip_evidence = false
lease_ttl_secs = 3600
# evidence_commands = ["cargo test -q"]
"#
}

/// Ensure `.agensrc/policy.toml` exists with enforce-on defaults (does not overwrite).
pub fn ensure_enforce_policy(repo: &Path) -> Result<()> {
    let dir = crate::agensrc_dir(repo);
    fs::create_dir_all(&dir).context("create .agensrc")?;
    let policy = dir.join(crate::POLICY_FILE);
    if !policy.exists() {
        fs::write(&policy, default_policy_toml())?;
    }
    Ok(())
}

/// Write hook scripts, set core.hooksPath, and emit harness configs.
pub fn install_hooks(repo: &Path) -> Result<()> {
    ensure_enforce_policy(repo)?;
    let dir = hooks_dir(repo);
    fs::create_dir_all(&dir).context("create hooks dir")?;

    let commit_msg = dir.join("commit-msg");
    fs::write(&commit_msg, COMMIT_MSG)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&commit_msg)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&commit_msg, perms)?;
    }

    let pre_push = dir.join("pre-push");
    fs::write(&pre_push, PRE_PUSH)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&pre_push)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&pre_push, perms)?;
    }

    // Relative hooks path so it works across clones
    let rel = ".agensrc/hooks";
    let status = Command::new("git")
        .args(["config", "core.hooksPath", rel])
        .current_dir(repo)
        .status()
        .context("git config core.hooksPath")?;
    if !status.success() {
        anyhow::bail!("failed to set core.hooksPath");
    }

    // Cursor harness
    let cursor_dir = repo.join(".cursor");
    fs::create_dir_all(&cursor_dir)?;
    let cursor_hooks = cursor_dir.join("hooks.json");
    if !cursor_hooks.exists() {
        fs::write(&cursor_hooks, CURSOR_HOOKS)?;
    }

    // Claude Code harness
    let claude_dir = repo.join(".claude");
    fs::create_dir_all(&claude_dir)?;
    let claude_settings = claude_dir.join("settings.json");
    if !claude_settings.exists() {
        fs::write(&claude_settings, CLAUDE_SETTINGS)?;
    }

    Ok(())
}
