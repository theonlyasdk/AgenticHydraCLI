use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use globset::Glob;
use serde::{Deserialize, Serialize};

use crate::agent::hooks::HooksConfig;
use crate::config::PermissionMode;

/// Repo-local policy loaded from `<cwd>/.hydra/settings.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectSettings {
    /// Tool names that are always blocked in this workspace.
    #[serde(default)]
    pub deny_tools: Vec<String>,
    /// Tool names allowed without prompting in this workspace (unless denied).
    #[serde(default)]
    pub allow_tools: Vec<String>,
    /// Substrings or prefixes blocked in `Bash` commands.
    #[serde(default)]
    pub deny_commands: Vec<String>,
    /// Optional branch-scoped permission mode overrides (e.g. `main = "ask"`, `"feat/*" = "auto"`).
    #[serde(default)]
    pub branch_modes: BTreeMap<String, String>,
    /// Optional allow-list of MCP server names enabled for this repository (empty = all global servers).
    #[serde(default)]
    pub enable_mcp: Vec<String>,
    /// Optional deny-list of MCP server names disabled for this repository.
    #[serde(default)]
    pub disable_mcp: Vec<String>,
    /// Optional allow-list of skill names enabled for this repository (empty = all discovered skills).
    #[serde(default)]
    pub enable_skills: Vec<String>,
    /// Optional deny-list of skill names disabled for this repository.
    #[serde(default)]
    pub disable_skills: Vec<String>,
    /// Optional per-repo token budget override (overrides global `session_token_budget` when set).
    #[serde(default)]
    pub budget_tokens: Option<u64>,
    /// Extra gitignored files to copy into isolated `Delegate` git worktrees (in addition to `.env*`).
    #[serde(default)]
    pub worktree_copy_files: Vec<String>,
    /// Optional repo-local hooks (only executed when the workspace is trusted).
    #[serde(default)]
    pub hooks: HooksConfig,
}

pub fn parse_permission_mode(raw: &str) -> Option<PermissionMode> {
    match raw.trim().to_lowercase().as_str() {
        "ask" => Some(PermissionMode::Ask),
        "auto" => Some(PermissionMode::Auto),
        "turbo" => Some(PermissionMode::Turbo),
        "plan" => Some(PermissionMode::Plan),
        _ => None,
    }
}

/// Detects the current git branch for `cwd` (returns `None` outside a git repo or detached HEAD).
pub fn current_git_branch(cwd: &Path) -> Option<String> {
    let out = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if name.is_empty() || name == "HEAD" {
        None
    } else {
        Some(name)
    }
}

impl ProjectSettings {
    pub fn load(cwd: &Path) -> Option<Self> {
        let path = cwd.join(".hydra").join("settings.toml");
        let raw = std::fs::read_to_string(&path).ok()?;
        toml::from_str(&raw).ok()
    }

    pub fn is_tool_denied(&self, tool_name: &str) -> bool {
        self.deny_tools
            .iter()
            .any(|t| t.trim().eq_ignore_ascii_case(tool_name))
    }

    pub fn is_tool_allowed(&self, tool_name: &str) -> bool {
        self.allow_tools
            .iter()
            .any(|t| t.trim().eq_ignore_ascii_case(tool_name))
    }

    pub fn matching_denied_command(&self, cmd: &str) -> Option<&str> {
        let lower = cmd.to_lowercase();
        self.deny_commands
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .find(|pat| lower.contains(&pat.to_lowercase()))
    }

    /// Returns the effective permission mode override for the given git branch.
    /// Exact branch matches take precedence over glob patterns (e.g. `feat/*`).
    pub fn mode_for_branch(&self, branch: Option<&str>) -> Option<(PermissionMode, String)> {
        let branch = branch?.trim();
        if branch.is_empty() || self.branch_modes.is_empty() {
            return None;
        }
        for (pat, mode_str) in &self.branch_modes {
            if pat.trim().eq_ignore_ascii_case(branch) {
                if let Some(m) = parse_permission_mode(mode_str) {
                    return Some((m, pat.clone()));
                }
            }
        }
        for (pat, mode_str) in &self.branch_modes {
            if let Ok(glob) = Glob::new(pat.trim()) {
                if glob.compile_matcher().is_match(branch) {
                    if let Some(m) = parse_permission_mode(mode_str) {
                        return Some((m, pat.clone()));
                    }
                }
            }
        }
        None
    }

    /// Checks whether a configured MCP server is active in this workspace.
    pub fn is_mcp_server_enabled(&self, server_name: &str) -> bool {
        let name = server_name.trim();
        if self
            .disable_mcp
            .iter()
            .any(|d| d.trim().eq_ignore_ascii_case(name))
        {
            return false;
        }
        if self.enable_mcp.is_empty() {
            return true;
        }
        self.enable_mcp
            .iter()
            .any(|e| e.trim().eq_ignore_ascii_case(name))
    }

    /// Checks whether a discovered `SKILL.md` skill is enabled in this workspace.
    pub fn is_skill_enabled(&self, skill_name: &str) -> bool {
        let name = skill_name.trim();
        if self
            .disable_skills
            .iter()
            .any(|d| d.trim().eq_ignore_ascii_case(name))
        {
            return false;
        }
        if self.enable_skills.is_empty() {
            return true;
        }
        self.enable_skills
            .iter()
            .any(|e| e.trim().eq_ignore_ascii_case(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_tool_and_command_rules() {
        let settings: ProjectSettings = toml::from_str(
            r#"
deny_tools = ["WebFetch"]
allow_tools = ["Read", "Grep"]
deny_commands = ["git push --force", "drop database"]
enable_mcp = ["github", "postgres"]
disable_mcp = ["postgres"]
budget_tokens = 250000

[branch_modes]
main = "ask"
"feat/*" = "auto"
"release/*" = "plan"

[[hooks.post_tool_use]]
tool = "Edit"
command = "echo ok"
"#,
        )
        .unwrap();

        assert!(settings.is_tool_denied("webfetch"));
        assert!(!settings.is_tool_denied("Read"));
        assert!(settings.is_tool_allowed("Read"));
        assert!(settings
            .matching_denied_command("git push --force origin main")
            .is_some());
        assert!(settings.matching_denied_command("git status").is_none());
        assert_eq!(settings.hooks.post_tool_use.len(), 1);
        assert_eq!(settings.budget_tokens, Some(250_000));
        assert_eq!(
            settings.mode_for_branch(Some("main")).map(|x| x.0),
            Some(PermissionMode::Ask)
        );
        assert_eq!(
            settings.mode_for_branch(Some("feat/loop-guard")).map(|x| x.0),
            Some(PermissionMode::Auto)
        );
        assert_eq!(
            settings.mode_for_branch(Some("release/v1.0")).map(|x| x.0),
            Some(PermissionMode::Plan)
        );
        assert!(settings.mode_for_branch(Some("hotfix")).is_none());
        assert!(settings.is_mcp_server_enabled("github"));
        assert!(!settings.is_mcp_server_enabled("postgres"));
        assert!(!settings.is_mcp_server_enabled("slack"));
    }
}
