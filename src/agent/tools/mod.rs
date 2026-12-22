pub mod fs;
pub mod search;
pub mod shell;
pub mod web;

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::agent::llm::ToolSpec;
use crate::agent::mcp::{call_mcp_tool, McpServerConfig, McpToolInfo};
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
        ToolSpec::new(
            "Read",
            "Read a UTF-8 text file with optional 1-indexed line range.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path (relative to workspace or absolute)" },
                    "offset": { "type": "integer", "description": "Optional 1-indexed start line" },
                    "limit": { "type": "integer", "description": "Optional maximum number of lines to return" }
                },
                "required": ["path"]
            }),
        ),
        ToolSpec::new(
            "Create",
            "Create a new file or overwrite an existing file. Creates parent directories automatically.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Target file path" },
                    "content": { "type": "string", "description": "Full file contents to write" }
                },
                "required": ["path", "content"]
            }),
        ),
        ToolSpec::new(
            "Edit",
            "Replace an exact unique substring inside an existing file.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path to edit" },
                    "old_string": { "type": "string", "description": "Exact existing text to replace" },
                    "new_string": { "type": "string", "description": "Replacement text" }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        ),
        ToolSpec::new(
            "MultiEdit",
            "Apply multiple exact substring replacements to a single file atomically in one turn.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path to edit" },
                    "edits": {
                        "type": "array",
                        "description": "Ordered list of {old_string, new_string} replacements",
                        "items": {
                            "type": "object",
                            "properties": {
                                "old_string": { "type": "string" },
                                "new_string": { "type": "string" }
                            },
                            "required": ["old_string", "new_string"]
                        }
                    }
                },
                "required": ["path", "edits"]
            }),
        ),
        ToolSpec::new(
            "ListDir",
            "List files and subdirectories inside a directory.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory path (defaults to workspace root)" }
                }
            }),
        ),
        ToolSpec::new(
            "Grep",
            "Search for a regex or literal text across workspace files, respecting .gitignore.",
            json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regex pattern to search for" },
                    "path": { "type": "string", "description": "Optional directory or file to search in" },
                    "glob": { "type": "string", "description": "Optional filename glob filter (e.g. *.rs)" }
                },
                "required": ["pattern"]
            }),
        ),
        ToolSpec::new(
            "Glob",
            "Find files matching a glob pattern inside the workspace, respecting .gitignore.",
            json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Glob pattern (e.g. **/*.rs, src/*.toml)" },
                    "path": { "type": "string", "description": "Optional root directory" }
                },
                "required": ["pattern"]
            }),
        ),
        ToolSpec::new(
            "WebFetch",
            "Fetch an http/https URL and convert HTML to clean readable text (capped at 32 KB).",
            json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "HTTP or HTTPS URL to fetch" }
                },
                "required": ["url"]
            }),
        ),
        ToolSpec::new(
            "WebSearch",
            "Search the web via DuckDuckGo HTML and return top titles, URLs, and snippets.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query" },
                    "max_results": { "type": "integer", "description": "Maximum results (1-10, default 5)" }
                },
                "required": ["query"]
            }),
        ),
        ToolSpec::new(
            "Delegate",
            "Run a focused subagent task in a fresh context using the fast model and return a concise summary. Use for broad codebase research or parallel checks without bloating the main context.",
            json!({
                "type": "object",
                "properties": {
                    "task": { "type": "string", "description": "Clear, self-contained task for the subagent" },
                    "read_only": { "type": "boolean", "description": "If true (default), subagent can only read/search/fetch" }
                },
                "required": ["task"]
            }),
        ),
        ToolSpec::new(
            "Bash",
            "Run a shell command (PowerShell on Windows, sh on Unix). Use for builds, tests, git, and inspection.",
            json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Exact command string to run" },
                    "timeout_secs": { "type": "integer", "description": "Optional timeout in seconds (default 120, max 600)" }
                },
                "required": ["command"]
            }),
        ),
    ]
}

/// Returns built-in tool specs plus any discovered MCP tools.
pub fn all_tool_specs(mcp_tools: &[McpToolInfo]) -> Vec<ToolSpec> {
    let mut specs = tool_specs();
    for t in mcp_tools {
        specs.push(ToolSpec::new(
            t.qualified_name.clone(),
            format!("[MCP:{}] {}", t.server_name, t.description),
            t.input_schema.clone(),
        ));
    }
    specs
}

/// Read-only subset used by read-only `Delegate` subagents.
pub fn read_only_tool_specs() -> Vec<ToolSpec> {
    tool_specs()
        .into_iter()
        .filter(|s| matches!(s.name.as_str(), "Read" | "ListDir" | "Grep" | "Glob" | "WebFetch" | "WebSearch"))
        .collect()
}

pub fn is_mutating_tool(name: &str) -> bool {
    matches!(name, "Create" | "Edit" | "MultiEdit" | "Bash") || name.starts_with("mcp__")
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
        "MultiEdit" => {
            if let Some(path) = parsed.get("path").and_then(|v| v.as_str()) {
                let n = parsed
                    .get("edits")
                    .and_then(|v| v.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                let label = format!(" ({n} edits)");
                let budget = max_cols.saturating_sub(label.len()).max(8);
                return format!("{}{label}", compact_path(path).chars().take(budget).collect::<String>());
            }
        }
        "WebFetch" => {
            if let Some(url) = parsed.get("url").and_then(|v| v.as_str()) {
                return truncate_middle(url, max_cols);
            }
        }
        "WebSearch" => {
            if let Some(q) = parsed.get("query").and_then(|v| v.as_str()) {
                return single_line_preview(&format!("\"{q}\""), max_cols);
            }
        }
        "Delegate" => {
            if let Some(task) = parsed.get("task").and_then(|v| v.as_str()) {
                return single_line_preview(task, max_cols);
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
    mcp_servers: &[McpServerConfig],
    mcp_tools: &[McpToolInfo],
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
        "MultiEdit" => {
            let snap_prep = args.get("path").and_then(|v| v.as_str()).map(|raw| {
                let p = resolve_path(cwd, raw);
                let orig = std::fs::read_to_string(&p).ok();
                (p, raw.to_string(), orig)
            });
            let res = fs::multi_edit_file(&args, cwd).await;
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
        "WebFetch" => (web::web_fetch(&args).await, None),
        "WebSearch" => (web::web_search(&args).await, None),
        "Bash" => (shell::run_shell(&args, cwd, cancel, line_tx).await, None),
        other => {
            if let Some(info) = mcp_tools.iter().find(|t| t.qualified_name == other) {
                if let Some(cfg) = mcp_servers.iter().find(|s| s.name == info.server_name) {
                    let res = match call_mcp_tool(cfg, &info.tool_name, &args).await {
                        Ok(out) => ToolExecutionOutput::ok(out),
                        Err(err) => ToolExecutionOutput::err(format!("MCP error ({other}): {err}")),
                    };
                    return (res, None);
                }
            }
            (ToolExecutionOutput::err(format!("Unknown tool: {other}")), None)
        }
    }
}
