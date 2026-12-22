use std::path::Path;

use globset::{Glob, GlobSetBuilder};
use ignore::WalkBuilder;
use regex::Regex;
use serde_json::Value;

use crate::agent::tools::{resolve_path, ToolExecutionOutput};

const MAX_MATCHES: usize = 120;

pub fn grep(args: &Value, cwd: &Path) -> ToolExecutionOutput {
    let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
        return ToolExecutionOutput::err("Missing required argument: pattern");
    };
    let regex = match Regex::new(pattern) {
        Ok(r) => r,
        Err(e) => return ToolExecutionOutput::err(format!("Invalid regex '{pattern}': {e}")),
    };

    let root = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(|p| resolve_path(cwd, p))
        .unwrap_or_else(|| cwd.to_path_buf());

    let glob_filter = match args.get("glob").and_then(|v| v.as_str()) {
        Some(g) if !g.trim().is_empty() => match Glob::new(g) {
            Ok(glob) => {
                let mut b = GlobSetBuilder::new();
                b.add(glob);
                b.build().ok()
            }
            Err(e) => return ToolExecutionOutput::err(format!("Invalid glob '{g}': {e}")),
        },
        _ => None,
    };

    let mut matches = Vec::new();
    let walker = WalkBuilder::new(&root).hidden(false).build();
    for entry in walker.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        if let Some(ref gs) = glob_filter {
            let file_name = path.file_name().unwrap_or_default();
            if !gs.is_match(path) && !gs.is_match(file_name) {
                continue;
            }
        }
        let Ok(content) = std::fs::read_to_string(path) else {
            continue;
        };
        let rel = path.strip_prefix(cwd).unwrap_or(path);
        for (idx, line) in content.lines().enumerate() {
            if regex.is_match(line) {
                let snippet: String = line.chars().take(160).collect();
                matches.push(format!("{}:{}: {}", rel.display(), idx + 1, snippet));
                if matches.len() >= MAX_MATCHES {
                    matches.push(format!("... [capped at {MAX_MATCHES} matches]"));
                    return ToolExecutionOutput::ok(matches.join("\n"));
                }
            }
        }
    }

    if matches.is_empty() {
        ToolExecutionOutput::ok("No matches found.")
    } else {
        ToolExecutionOutput::ok(matches.join("\n"))
    }
}

pub fn glob(args: &Value, cwd: &Path) -> ToolExecutionOutput {
    let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
        return ToolExecutionOutput::err("Missing required argument: pattern");
    };
    let matcher = match Glob::new(pattern) {
        Ok(g) => g.compile_matcher(),
        Err(e) => return ToolExecutionOutput::err(format!("Invalid glob '{pattern}': {e}")),
    };

    let root = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(|p| resolve_path(cwd, p))
        .unwrap_or_else(|| cwd.to_path_buf());

    let mut found = Vec::new();
    let walker = WalkBuilder::new(&root).hidden(false).build();
    for entry in walker.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        let rel = path.strip_prefix(&root).unwrap_or(path);
        let rel_norm = rel.to_string_lossy().replace('\\', "/");
        if matcher.is_match(&rel_norm) || matcher.is_match(rel) {
            let disp = path.strip_prefix(cwd).unwrap_or(path);
            found.push(disp.to_string_lossy().to_string());
            if found.len() >= MAX_MATCHES {
                found.push(format!("... [capped at {MAX_MATCHES} files]"));
                break;
            }
        }
    }

    if found.is_empty() {
        ToolExecutionOutput::ok("No files matched.")
    } else {
        ToolExecutionOutput::ok(found.join("\n"))
    }
}
