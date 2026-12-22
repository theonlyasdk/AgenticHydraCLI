use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::agent::hooks::HooksConfig;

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
    /// Optional repo-local hooks (only executed when the workspace is trusted).
    #[serde(default)]
    pub hooks: HooksConfig,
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
    }
}
