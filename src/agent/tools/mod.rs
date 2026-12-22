pub mod fs;
pub mod search;
pub mod shell;

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::agent::llm::ToolSpec;
use crate::agent::message::current_timestamp;
use crate::agent::snapshots::FileSnapshot;
use crate::tui::text_util::{single_line_preview, truncate_middle};

#[derive(Debug, Clone)]
pub struct ToolExecutionOutput {
    pub success: bool,
    pub output: String,
    pub diff: Option<String>,
}

impl ToolExecutionOutput {
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            success: true,
            output: output.into(),
            diff: None,
        }
    }

    pub fn ok_with_diff(output: impl Into<String>, diff: String) -> Self {
        Self {
            success: true,
            output: output.into(),
            diff: Some(diff),
        }
    }

    pub fn err(output: impl Into<String>) -> Self {
        Self {
            success: false,
            output: output.into(),
            diff: None,
        }
    }
}

pub fn tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "Read",
            description: "Read a UTF-8 text file with optional 1-indexed line range.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path (relative to workspace or absolute)" },
                    "offset": { "type": "integer", "description": "Optional 1-indexed start line" },
                    "limit": { "type": "integer", "description": "Optional maximum number of lines to return" }
                },
                "required": ["path"]
            }),
        },
        ToolSpec {
            name: "Create",
            description: "Create a new file or overwrite an existing file. Creates parent directories automatically.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Target file path" },
                    "content": { "type": "string", "description": "Full file contents to write" }
                },
                "required": ["path", "content"]
            }),
        },
        ToolSpec {
            name: "Edit",
            description: "Replace an exact unique substring inside an existing file.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path to edit" },
                    "old_string": { "type": "string", "description": "Exact existing text to replace" },
                    "new_string": { "type": "string", "description": "Replacement text" }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        },
        ToolSpec {
            name: "ListDir",
            description: "List files and subdirectories inside a directory.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory path (defaults to workspace root)" }
                }
            }),
        },
        ToolSpec {
            name: "Grep",
            description: "Search for a regex or literal text across workspace files, respecting .gitignore.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regex pattern to search for" },
                    "path": { "type": "string", "description": "Optional directory or file to search in" },
                    "glob": { "type": "string", "description": "Optional filename glob filter (e.g. *.rs)" }
                },
                "required": ["pattern"]
            }),
        },
        ToolSpec {
            name: "Glob",
            description: "Find files matching a glob pattern inside the workspace, respecting .gitignore.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Glob pattern (e.g. **/*.rs, src/*.toml)" },
                    "path": { "type": "string", "description": "Optional root directory" }
                },
                "required": ["pattern"]
            }),
        },
        ToolSpec {
            name: "Bash",
            description: "Run a shell command (PowerShell on Windows, sh on Unix). Use for builds, tests, git, and inspection.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Exact command string to run" },
                    "timeout_secs": { "type": "integer", "description": "Optional timeout in seconds (default 120, max 600)" }
                },
                "required": ["command"]
            }),
        },
    ]
}

pub fn is_mutating_tool(name: &str) -> bool {
    matches!(name, "Create" | "Edit" | "Bash")
}

pub fn is_dangerous_command(cmd: &str) -> bool {
    let lower = cmd.to_lowercase();
    let needles = [
        "rm -rf",
        "rm -fr",
        "remove-item -recurse",
        "ri -r",
        "del /s",
        "rd /s",
        "rmdir /s",
        "format ",
        "diskpart",
        "git push --force",
        "git push -f",
        "git reset --hard",
        "git clean -fd",
        "drop table",
        "shutdown",
        "restart-computer",
    ];
    needles.iter().any(|n| lower.contains(n))
}

pub fn resolve_path(cwd: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw.trim());
    if p.is_absolute() {
        p
    } else {
        cwd.join(p)
    }
}

pub fn format_args_preview(tool_name: &str, args_raw: &str, cwd: &Path, max_cols: usize) -> String {
    let parsed: Value = serde_json::from_str(args_raw).unwrap_or(Value::Null);
    let cwd_str = cwd.to_string_lossy();
    let compact_path = |raw: &str| -> String {
        let s = if let Some(rel) = raw.strip_prefix(cwd_str.as_ref()) {
            let trimmed = rel.trim_start_matches(['\\', '/']);
            if trimmed.is_empty() { "." } else { trimmed }
        } else {
            raw
        };
        truncate_middle(s, max_cols)
    };

    match tool_name {
        "Read" | "Create" | "Edit" | "ListDir" => {
            if let Some(path) = parsed.get("path").and_then(|v| v.as_str()) {
                return compact_path(path);
            }
            if tool_name == "ListDir" {
                return ".".to_string();
            }
        }
        "Bash" => {
            if let Some(cmd) = parsed.get("command").and_then(|v| v.as_str()) {
                return single_line_preview(cmd, max_cols);
            }
        }
        "Grep" => {
            if let Some(pat) = parsed.get("pattern").and_then(|v| v.as_str()) {
                let extra = parsed
                    .get("glob")
                    .and_then(|v| v.as_str())
                    .map(|g| format!(" [{g}]"))
                    .unwrap_or_default();
                return single_line_preview(&format!("/{pat}/{extra}"), max_cols);
            }
        }
        "Glob" => {
            if let Some(pat) = parsed.get("pattern").and_then(|v| v.as_str()) {
                return single_line_preview(pat, max_cols);
            }
        }
        _ => {}
    }

    single_line_preview(args_raw, max_cols)
}

pub async fn execute_tool(
    name: &str,
    args_raw: &str,
    cwd: &Path,
    cancel: CancellationToken,
    line_tx: Option<mpsc::UnboundedSender<String>>,
) -> (ToolExecutionOutput, Option<FileSnapshot>) {
    let args: Value = match serde_json::from_str(args_raw) {
        Ok(v) => v,
        Err(e) => return (ToolExecutionOutput::err(format!("Invalid JSON arguments: {e}")), None),
    };

    match name {
        "Read" => (fs::read_file(&args, cwd).await, None),
        "Create" => {
            let snap_prep = args.get("path").and_then(|v| v.as_str()).map(|raw| {
                let p = resolve_path(cwd, raw);
                let orig = std::fs::read_to_string(&p).ok();
                (p, raw.to_string(), orig)
            });
            let res = fs::create_file(&args, cwd).await;
            let snap = if res.success {
                snap_prep.and_then(|(p, disp, orig)| {
                    let new_c = args.get("content").and_then(|v| v.as_str())?;
                    Some(FileSnapshot::from_write(p, disp, orig, new_c, current_timestamp()))
                })
            } else {
                None
            };
            (res, snap)
        }
        "Edit" => {
            let snap_prep = args.get("path").and_then(|v| v.as_str()).map(|raw| {
                let p = resolve_path(cwd, raw);
                let orig = std::fs::read_to_string(&p).ok();
                (p, raw.to_string(), orig)
            });
            let res = fs::edit_file(&args, cwd).await;
            let snap = if res.success {
                snap_prep.and_then(|(p, disp, orig)| {
                    let new_c = std::fs::read_to_string(&p).ok()?;
                    Some(FileSnapshot::from_write(p, disp, orig, &new_c, current_timestamp()))
                })
            } else {
                None
            };
            (res, snap)
        }
        "ListDir" => (fs::list_dir(&args, cwd).await, None),
        "Grep" => {
            let cwd_buf = cwd.to_path_buf();
            let res = tokio::task::spawn_blocking(move || search::grep(&args, &cwd_buf))
                .await
                .unwrap_or_else(|e| ToolExecutionOutput::err(format!("Grep task failed: {e}")));
            (res, None)
        }
        "Glob" => {
            let cwd_buf = cwd.to_path_buf();
            let res = tokio::task::spawn_blocking(move || search::glob(&args, &cwd_buf))
                .await
                .unwrap_or_else(|e| ToolExecutionOutput::err(format!("Glob task failed: {e}")));
            (res, None)
        }
        "Bash" => (shell::run_shell(&args, cwd, cancel, line_tx).await, None),
        other => (ToolExecutionOutput::err(format!("Unknown tool: {other}")), None),
    }
}
