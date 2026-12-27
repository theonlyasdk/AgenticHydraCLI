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
            "Delete",
            "Delete a single file (never directories) inside the workspace. Snapshot-backed for /undo.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path to delete" }
                },
                "required": ["path"]
            }),
        ),
        ToolSpec::new(
            "Move",
            "Move or rename a file/directory inside the workspace. Creates destination parent directories.",
            json!({
                "type": "object",
                "properties": {
                    "from": { "type": "string", "description": "Existing source path" },
                    "to": { "type": "string", "description": "Destination path" }
                },
                "required": ["from", "to"]
            }),
        ),
        ToolSpec::new(
            "Skill",
            "Load the full instructions of an available SKILL.md skill on demand (progressive disclosure).",
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Exact skill name from the Available Skills catalog" }
                },
                "required": ["name"]
            }),
        ),
        ToolSpec::new(
            "Todo",
            "Update the visible task checklist shown in /plan so the user can track multi-step progress.",
            json!({
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": { "type": "string" },
                                "done": { "type": "boolean" }
                            },
                            "required": ["content"]
                        }
                    }
                },
                "required": ["items"]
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
                    "read_only": { "type": "boolean", "description": "If true (default), subagent can only read/search/fetch" },
                    "effort": { "type": "string", "enum": ["low", "medium", "high"], "description": "Reasoning effort for subagent (low=fast/short, medium=default, high=deeper)" },
                    "budget_tokens": { "type": "integer", "description": "Optional token budget cap for this subagent run" },
                    "isolate_worktree": { "type": "boolean", "description": "If true, run in an isolated detached git worktree with hydrated .env files (cleaned up after returning diff summary)" }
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
        .filter(|s| {
            matches!(
                s.name.as_str(),
                "Read" | "ListDir" | "Grep" | "Glob" | "WebFetch" | "WebSearch" | "Skill"
            )
        })
        .collect()
}

pub fn is_mutating_tool(name: &str) -> bool {
    matches!(name, "Create" | "Edit" | "MultiEdit" | "Delete" | "Move" | "Bash") || name.starts_with("mcp__")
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

/// Lexically normalizes `.` and `..` components without requiring the path to exist.
fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn strip_verbatim_prefix(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p.to_path_buf()
    }
}

/// Resolves `raw` relative to `cwd` and, unless `allow_outside` is true, verifies the
/// normalized target stays within `cwd` (preventing accidental escapes via `..` or absolute paths).
pub fn resolve_path_checked(cwd: &Path, raw: &str, allow_outside: bool) -> Result<PathBuf, String> {
    let target = resolve_path(cwd, raw);
    if allow_outside {
        return Ok(target);
    }

    let base_raw = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let base = normalize_lexical(&strip_verbatim_prefix(&base_raw));

    // Canonicalize the deepest existing ancestor so symlinks inside cwd can't escape either.
    let norm_target = normalize_lexical(&strip_verbatim_prefix(&target));
    let mut probe = norm_target.as_path();
    let mut suffix_parts = Vec::new();
    let resolved_target = loop {
        if probe.exists() {
            if let Ok(canon) = std::fs::canonicalize(probe) {
                let mut rebuilt = normalize_lexical(&strip_verbatim_prefix(&canon));
                for part in suffix_parts.iter().rev() {
                    rebuilt.push(part);
                }
                break rebuilt;
            }
        }
        match (probe.file_name(), probe.parent()) {
            (Some(name), Some(parent)) => {
                suffix_parts.push(name.to_os_string());
                probe = parent;
            }
            _ => break norm_target,
        }
    };

    let inside = if cfg!(windows) {
        let b = base.to_string_lossy().to_lowercase();
        let t = resolved_target.to_string_lossy().to_lowercase();
        t == b || t.starts_with(&format!("{}\\", b.trim_end_matches(['\\', '/'])))
            || t.starts_with(&format!("{}/", b.trim_end_matches(['\\', '/'])))
    } else {
        resolved_target.starts_with(&base)
    };

    if inside {
        Ok(target)
    } else {
        Err(format!(
            "Blocked path outside workspace ({}): {}. Set `allow_outside_cwd = true` in config.toml to permit external writes.",
            base.display(),
            raw.trim()
        ))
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
        "Read" | "Create" | "Edit" | "Delete" | "ListDir" => {
            if let Some(path) = parsed.get("path").and_then(|v| v.as_str()) {
                return compact_path(path);
            }
            if tool_name == "ListDir" {
                return ".".to_string();
            }
        }
        "Move" => {
            let from = parsed.get("from").and_then(|v| v.as_str()).unwrap_or("?");
            let to = parsed.get("to").and_then(|v| v.as_str()).unwrap_or("?");
            return single_line_preview(&format!("{from} → {to}"), max_cols);
        }
        "Skill" => {
            if let Some(name) = parsed.get("name").and_then(|v| v.as_str()) {
                return single_line_preview(name, max_cols);
            }
        }
        "Todo" => {
            let n = parsed.get("items").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
            return format!("{n} item(s)");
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

#[allow(clippy::too_many_arguments)]
pub async fn execute_tool(
    name: &str,
    args_raw: &str,
    cwd: &Path,
    cancel: CancellationToken,
    line_tx: Option<mpsc::UnboundedSender<String>>,
    mcp_servers: &[McpServerConfig],
    mcp_tools: &[McpToolInfo],
    allow_outside_cwd: bool,
) -> (ToolExecutionOutput, Option<FileSnapshot>) {
    let args: Value = match serde_json::from_str(args_raw) {
        Ok(v) => v,
        Err(e) => return (ToolExecutionOutput::err(format!("Invalid JSON arguments: {e}")), None),
    };

    match name {
        "Read" => (fs::read_file(&args, cwd).await, None),
        "Create" => {
            let Some(raw) = args.get("path").and_then(|v| v.as_str()) else {
                return (ToolExecutionOutput::err("Missing required argument: path"), None);
            };
            let p = match resolve_path_checked(cwd, raw, allow_outside_cwd) {
                Ok(p) => p,
                Err(e) => return (ToolExecutionOutput::err(e), None),
            };
            let orig = std::fs::read_to_string(&p).ok();
            let disp = raw.to_string();
            let res = fs::create_file(&args, cwd).await;
            let snap = if res.success {
                args.get("content")
                    .and_then(|v| v.as_str())
                    .map(|new_c| FileSnapshot::from_write(p, disp, orig, new_c, current_timestamp()))
            } else {
                None
            };
            (res, snap)
        }
        "Edit" => {
            let Some(raw) = args.get("path").and_then(|v| v.as_str()) else {
                return (ToolExecutionOutput::err("Missing required argument: path"), None);
            };
            let p = match resolve_path_checked(cwd, raw, allow_outside_cwd) {
                Ok(p) => p,
                Err(e) => return (ToolExecutionOutput::err(e), None),
            };
            let orig = std::fs::read_to_string(&p).ok();
            let disp = raw.to_string();
            let res = fs::edit_file(&args, cwd).await;
            let snap = if res.success {
                std::fs::read_to_string(&p)
                    .ok()
                    .map(|new_c| FileSnapshot::from_write(p, disp, orig, &new_c, current_timestamp()))
            } else {
                None
            };
            (res, snap)
        }
        "MultiEdit" => {
            let Some(raw) = args.get("path").and_then(|v| v.as_str()) else {
                return (ToolExecutionOutput::err("Missing required argument: path"), None);
            };
            let p = match resolve_path_checked(cwd, raw, allow_outside_cwd) {
                Ok(p) => p,
                Err(e) => return (ToolExecutionOutput::err(e), None),
            };
            let orig = std::fs::read_to_string(&p).ok();
            let disp = raw.to_string();
            let res = fs::multi_edit_file(&args, cwd).await;
            let snap = if res.success {
                std::fs::read_to_string(&p)
                    .ok()
                    .map(|new_c| FileSnapshot::from_write(p, disp, orig, &new_c, current_timestamp()))
            } else {
                None
            };
            (res, snap)
        }
        "Delete" => {
            let Some(raw) = args.get("path").and_then(|v| v.as_str()) else {
                return (ToolExecutionOutput::err("Missing required argument: path"), None);
            };
            let snap_prep = resolve_path_checked(cwd, raw, allow_outside_cwd)
                .ok()
                .and_then(|p| {
                    let old = std::fs::read_to_string(&p).ok()?;
                    Some((p, raw.to_string(), old))
                });
            let res = fs::delete_file(&args, cwd, allow_outside_cwd).await;
            let snap = if res.success {
                snap_prep.map(|(p, disp, old)| {
                    FileSnapshot::from_write(p, disp, Some(old), "", current_timestamp())
                })
            } else {
                None
            };
            (res, snap)
        }
        "Move" => (fs::move_file(&args, cwd, allow_outside_cwd).await, None),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_path_checked_blocks_escape_unless_allowed() {
        let dir = std::env::temp_dir().join(format!("hydra_path_guard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        assert!(resolve_path_checked(&dir, "src/main.rs", false).is_ok());
        assert!(resolve_path_checked(&dir, "../outside.txt", false).is_err());
        assert!(resolve_path_checked(&dir, "../outside.txt", true).is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
