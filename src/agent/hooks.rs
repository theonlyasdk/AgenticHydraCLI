use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HookRule {
    /// Exact tool name, comma-separated list (e.g. "Edit,Create"), or "*" for all tools.
    pub tool: String,
    /// Shell command executed when the hook matches.
    pub command: String,
}

impl HookRule {
    pub fn matches(&self, tool_name: &str) -> bool {
        let target = self.tool.trim();
        if target == "*" {
            return true;
        }
        target
            .split(',')
            .any(|part| part.trim().eq_ignore_ascii_case(tool_name))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HooksConfig {
    #[serde(default)]
    pub pre_tool_use: Vec<HookRule>,
    #[serde(default)]
    pub post_tool_use: Vec<HookRule>,
    #[serde(default)]
    pub on_turn_complete: Vec<String>,
}

impl HooksConfig {
    pub fn merge_from(&mut self, other: &HooksConfig) {
        self.pre_tool_use.extend(other.pre_tool_use.iter().cloned());
        self.post_tool_use.extend(other.post_tool_use.iter().cloned());
        self.on_turn_complete
            .extend(other.on_turn_complete.iter().cloned());
    }
}

#[derive(Debug, Clone)]
pub struct HookResult {
    pub allowed: bool,
    pub message: String,
}

fn build_shell_command(cmd_str: &str, cwd: &Path) -> Command {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("powershell.exe");
        c.args(["-NoProfile", "-NonInteractive", "-Command", cmd_str]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", cmd_str]);
        c
    };

    cmd.current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

async fn run_one_hook(
    cmd_str: &str,
    cwd: &Path,
    envs: &[(&str, &str)],
    timeout_secs: u64,
) -> HookResult {
    let mut cmd = build_shell_command(cmd_str, cwd);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let cwd_s = cwd.to_string_lossy();
    cmd.env("HYDRA_CWD", cwd_s.as_ref());

    let fut = cmd.output();
    match tokio::time::timeout(Duration::from_secs(timeout_secs), fut).await {
        Ok(Ok(out)) => {
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let combined = if !stderr.is_empty() && !stdout.is_empty() {
                format!("{stdout}\n{stderr}")
            } else if !stderr.is_empty() {
                stderr
            } else {
                stdout
            };
            HookResult {
                allowed: out.status.success(),
                message: combined,
            }
        }
        Ok(Err(e)) => HookResult {
            allowed: false,
            message: format!("Hook spawn failed: {e}"),
        },
        Err(_) => HookResult {
            allowed: false,
            message: format!("Hook timed out after {timeout_secs}s"),
        },
    }
}

/// Runs matching `PreToolUse` hooks. A non-zero exit code blocks the tool call.
pub async fn run_pre_tool_hooks(
    hooks: &HooksConfig,
    tool_name: &str,
    args_raw: &str,
    cwd: &Path,
) -> Option<String> {
    for rule in &hooks.pre_tool_use {
        if !rule.matches(tool_name) {
            continue;
        }
        let res = run_one_hook(
            &rule.command,
            cwd,
            &[("HYDRA_TOOL_NAME", tool_name), ("HYDRA_TOOL_ARGS", args_raw)],
            15,
        )
        .await;
        if !res.allowed {
            let reason = if res.message.is_empty() {
                format!("Blocked by PreToolUse hook: {}", rule.command)
            } else {
                format!("Blocked by PreToolUse hook: {}", res.message)
            };
            return Some(reason);
        }
    }
    None
}

/// Runs matching `PostToolUse` hooks (best-effort; never aborts the turn).
pub async fn run_post_tool_hooks(
    hooks: &HooksConfig,
    tool_name: &str,
    args_raw: &str,
    success: bool,
    cwd: &Path,
) {
    let ok_flag = if success { "true" } else { "false" };
    for rule in &hooks.post_tool_use {
        if !rule.matches(tool_name) {
            continue;
        }
        let _ = run_one_hook(
            &rule.command,
            cwd,
            &[
                ("HYDRA_TOOL_NAME", tool_name),
                ("HYDRA_TOOL_ARGS", args_raw),
                ("HYDRA_EXIT_OK", ok_flag),
            ],
            15,
        )
        .await;
    }
}

/// Runs `on_turn_complete` hooks asynchronously after a turn finishes.
pub fn spawn_turn_complete_hooks(hooks: &HooksConfig, status: &str, cwd: &Path) {
    if hooks.on_turn_complete.is_empty() {
        return;
    }
    let cmds = hooks.on_turn_complete.clone();
    let status = status.to_string();
    let cwd = cwd.to_path_buf();
    tokio::spawn(async move {
        for cmd in cmds {
            let _ = run_one_hook(&cmd, &cwd, &[("HYDRA_TURN_STATUS", &status)], 15).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_matching_supports_wildcard_and_lists() {
        let r_all = HookRule {
            tool: "*".into(),
            command: "echo hi".into(),
        };
        assert!(r_all.matches("Bash"));
        assert!(r_all.matches("Edit"));

        let r_list = HookRule {
            tool: "Edit, MultiEdit, Create".into(),
            command: "rustfmt".into(),
        };
        assert!(r_list.matches("edit"));
        assert!(r_list.matches("MultiEdit"));
        assert!(!r_list.matches("Read"));
    }
}
