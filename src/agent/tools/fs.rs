use std::path::Path;

use serde_json::Value;
use similar::{ChangeTag, TextDiff};

use crate::agent::tools::{resolve_path, ToolExecutionOutput};

const MAX_READ_BYTES: usize = 128 * 1024;
const MAX_READ_LINES: usize = 800;

pub async fn read_file(args: &Value, cwd: &Path) -> ToolExecutionOutput {
    let Some(raw_path) = args.get("path").and_then(|v| v.as_str()) else {
        return ToolExecutionOutput::err("Missing required argument: path");
    };
    let path = resolve_path(cwd, raw_path);
    let content = match tokio::fs::read_to_string(&path).await {
        Ok(c) => c,
        Err(e) => {
            return ToolExecutionOutput::err(format!(
                "Failed to read {}: {e}",
                path.display()
            ))
        }
    };

    let all_lines: Vec<&str> = content.lines().collect();
    let total = all_lines.len();
    let offset = args
        .get("offset")
        .and_then(|v| v.as_u64())
        .map(|n| n.saturating_sub(1) as usize)
        .unwrap_or(0)
        .min(total);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, MAX_READ_LINES))
        .unwrap_or(MAX_READ_LINES);
    let end = (offset + limit).min(total);

    let mut out = String::new();
    for (idx, line) in all_lines[offset..end].iter().enumerate() {
        let entry = format!("{:>4} | {line}\n", offset + idx + 1);
        if out.len() + entry.len() > MAX_READ_BYTES {
            out.push_str(&format!("... [truncated at {MAX_READ_BYTES} bytes]\n"));
            break;
        }
        out.push_str(&entry);
    }

    if total > end {
        out.push_str(&format!(
            "... [showing lines {}-{} of {total}]\n",
            offset + 1,
            end
        ));
    }

    ToolExecutionOutput::ok(out)
}

pub async fn create_file(args: &Value, cwd: &Path) -> ToolExecutionOutput {
    let Some(raw_path) = args.get("path").and_then(|v| v.as_str()) else {
        return ToolExecutionOutput::err("Missing required argument: path");
    };
    let Some(content) = args.get("content").and_then(|v| v.as_str()) else {
        return ToolExecutionOutput::err("Missing required argument: content");
    };
    let path = resolve_path(cwd, raw_path);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = tokio::fs::create_dir_all(parent).await {
                return ToolExecutionOutput::err(format!(
                    "Failed to create directory {}: {e}",
                    parent.display()
                ));
            }
        }
    }

    match tokio::fs::write(&path, content).await {
        Ok(()) => {
            let lines = content.lines().count();
            ToolExecutionOutput::ok(format!(
                "Wrote {} ({} bytes, {} lines)",
                path.display(),
                content.len(),
                lines
            ))
        }
        Err(e) => ToolExecutionOutput::err(format!("Failed to write {}: {e}", path.display())),
    }
}

pub async fn edit_file(args: &Value, cwd: &Path) -> ToolExecutionOutput {
    let Some(raw_path) = args.get("path").and_then(|v| v.as_str()) else {
        return ToolExecutionOutput::err("Missing required argument: path");
    };
    let Some(old_str) = args.get("old_string").and_then(|v| v.as_str()) else {
        return ToolExecutionOutput::err("Missing required argument: old_string");
    };
    let Some(new_str) = args.get("new_string").and_then(|v| v.as_str()) else {
        return ToolExecutionOutput::err("Missing required argument: new_string");
    };
    if old_str.is_empty() {
        return ToolExecutionOutput::err("old_string must not be empty");
    }

    let path = resolve_path(cwd, raw_path);
    let original = match tokio::fs::read_to_string(&path).await {
        Ok(c) => c,
        Err(e) => {
            return ToolExecutionOutput::err(format!(
                "Failed to read {}: {e}",
                path.display()
            ))
        }
    };

    let occurrences = original.matches(old_str).count();
    if occurrences == 0 {
        return ToolExecutionOutput::err(format!(
            "old_string not found in {}",
            path.display()
        ));
    }
    if occurrences > 1 {
        return ToolExecutionOutput::err(format!(
            "old_string matched {occurrences} times in {}; provide more surrounding context",
            path.display()
        ));
    }

    let updated = original.replacen(old_str, new_str, 1);
    if let Err(e) = tokio::fs::write(&path, &updated).await {
        return ToolExecutionOutput::err(format!("Failed to write {}: {e}", path.display()));
    }

    let diff = make_unified_diff(&original, &updated);
    ToolExecutionOutput::ok_with_diff(format!("Edited {}", path.display()), diff)
}

pub async fn multi_edit_file(args: &Value, cwd: &Path) -> ToolExecutionOutput {
    let Some(raw_path) = args.get("path").and_then(|v| v.as_str()) else {
        return ToolExecutionOutput::err("Missing required argument: path");
    };
    let Some(edits) = args.get("edits").and_then(|v| v.as_array()) else {
        return ToolExecutionOutput::err("Missing required argument: edits (array)");
    };
    if edits.is_empty() {
        return ToolExecutionOutput::err("edits array must not be empty");
    }

    let path = resolve_path(cwd, raw_path);
    let original = match tokio::fs::read_to_string(&path).await {
        Ok(c) => c,
        Err(e) => {
            return ToolExecutionOutput::err(format!(
                "Failed to read {}: {e}",
                path.display()
            ))
        }
    };

    let mut updated = original.clone();
    for (idx, edit) in edits.iter().enumerate() {
        let Some(old_str) = edit.get("old_string").and_then(|v| v.as_str()) else {
            return ToolExecutionOutput::err(format!("Edit #{}: missing old_string", idx + 1));
        };
        let Some(new_str) = edit.get("new_string").and_then(|v| v.as_str()) else {
            return ToolExecutionOutput::err(format!("Edit #{}: missing new_string", idx + 1));
        };
        if old_str.is_empty() {
            return ToolExecutionOutput::err(format!("Edit #{}: old_string must not be empty", idx + 1));
        }
        let occurrences = updated.matches(old_str).count();
        if occurrences == 0 {
            return ToolExecutionOutput::err(format!(
                "Edit #{}: old_string not found in {} (no changes written)",
                idx + 1,
                path.display()
            ));
        }
        if occurrences > 1 {
            return ToolExecutionOutput::err(format!(
                "Edit #{}: old_string matched {occurrences} times in {} (no changes written)",
                idx + 1,
                path.display()
            ));
        }
        updated = updated.replacen(old_str, new_str, 1);
    }

    if let Err(e) = tokio::fs::write(&path, &updated).await {
        return ToolExecutionOutput::err(format!("Failed to write {}: {e}", path.display()));
    }

    let diff = make_unified_diff(&original, &updated);
    ToolExecutionOutput::ok_with_diff(
        format!("Applied {} edits to {}", edits.len(), path.display()),
        diff,
    )
}

pub async fn delete_file(args: &Value, cwd: &Path, allow_outside_cwd: bool) -> ToolExecutionOutput {
    let Some(raw_path) = args.get("path").and_then(|v| v.as_str()) else {
        return ToolExecutionOutput::err("Missing required argument: path");
    };
    let path = match crate::agent::tools::resolve_path_checked(cwd, raw_path, allow_outside_cwd) {
        Ok(p) => p,
        Err(e) => return ToolExecutionOutput::err(e),
    };
    let meta = match tokio::fs::metadata(&path).await {
        Ok(m) => m,
        Err(e) => return ToolExecutionOutput::err(format!("Failed to stat {}: {e}", path.display())),
    };
    if meta.is_dir() {
        return ToolExecutionOutput::err(format!(
            "Refusing to delete directory {}: use Bash if intentional.",
            path.display()
        ));
    }
    let old_text = if meta.len() <= 512 * 1024 {
        tokio::fs::read_to_string(&path).await.ok()
    } else {
        None
    };
    if let Err(e) = tokio::fs::remove_file(&path).await {
        return ToolExecutionOutput::err(format!("Failed to delete {}: {e}", path.display()));
    }
    if let Some(old) = old_text {
        let diff = make_unified_diff(&old, "");
        ToolExecutionOutput::ok_with_diff(format!("Deleted {}", path.display()), diff)
    } else {
        ToolExecutionOutput::ok(format!("Deleted {}", path.display()))
    }
}

pub async fn move_file(args: &Value, cwd: &Path, allow_outside_cwd: bool) -> ToolExecutionOutput {
    let Some(raw_from) = args.get("from").and_then(|v| v.as_str()) else {
        return ToolExecutionOutput::err("Missing required argument: from");
    };
    let Some(raw_to) = args.get("to").and_then(|v| v.as_str()) else {
        return ToolExecutionOutput::err("Missing required argument: to");
    };
    let from = match crate::agent::tools::resolve_path_checked(cwd, raw_from, allow_outside_cwd) {
        Ok(p) => p,
        Err(e) => return ToolExecutionOutput::err(e),
    };
    let to = match crate::agent::tools::resolve_path_checked(cwd, raw_to, allow_outside_cwd) {
        Ok(p) => p,
        Err(e) => return ToolExecutionOutput::err(e),
    };
    if !from.exists() {
        return ToolExecutionOutput::err(format!("Source path does not exist: {}", from.display()));
    }
    if let Some(parent) = to.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = tokio::fs::create_dir_all(parent).await {
                return ToolExecutionOutput::err(format!(
                    "Failed to create directory {}: {e}",
                    parent.display()
                ));
            }
        }
    }
    match tokio::fs::rename(&from, &to).await {
        Ok(()) => ToolExecutionOutput::ok(format!("Moved {} → {}", from.display(), to.display())),
        Err(_) => {
            // Cross-device fallback for files
            if from.is_file() {
                if let Err(e) = tokio::fs::copy(&from, &to).await {
                    return ToolExecutionOutput::err(format!("Failed to copy {} → {}: {e}", from.display(), to.display()));
                }
                if let Err(e) = tokio::fs::remove_file(&from).await {
                    return ToolExecutionOutput::err(format!("Copied to {} but failed removing {}: {e}", to.display(), from.display()));
                }
                ToolExecutionOutput::ok(format!("Moved {} → {}", from.display(), to.display()))
            } else {
                ToolExecutionOutput::err(format!("Failed to move {} → {}", from.display(), to.display()))
            }
        }
    }
}

pub async fn list_dir(args: &Value, cwd: &Path) -> ToolExecutionOutput {
    let raw_path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let path = resolve_path(cwd, raw_path);

    let mut rd = match tokio::fs::read_dir(&path).await {
        Ok(r) => r,
        Err(e) => {
            return ToolExecutionOutput::err(format!(
                "Failed to list {}: {e}",
                path.display()
            ))
        }
    };

    let mut entries = Vec::new();
    while let Ok(Some(entry)) = rd.next_entry().await {
        let name = entry.file_name().to_string_lossy().to_string();
        let meta = entry.metadata().await.ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        entries.push((!is_dir, name, is_dir, size));
    }

    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut out = String::new();
    let cap = 200;
    for (_, name, is_dir, size) in entries.iter().take(cap) {
        if *is_dir {
            out.push_str(&format!("{name}/\n"));
        } else {
            out.push_str(&format!("{name}  ({size} B)\n"));
        }
    }
    if entries.len() > cap {
        out.push_str(&format!("... +{} more entries\n", entries.len() - cap));
    }
    if out.is_empty() {
        out.push_str("(empty directory)");
    }

    ToolExecutionOutput::ok(out)
}

pub fn make_unified_diff(old: &str, new: &str) -> String {
    let diff = TextDiff::from_lines(old, new);
    let mut out = String::new();
    for group in diff.grouped_ops(3) {
        for op in group {
            for change in diff.iter_changes(&op) {
                let sign = match change.tag() {
                    ChangeTag::Delete => "-",
                    ChangeTag::Insert => "+",
                    ChangeTag::Equal => " ",
                };
                out.push_str(sign);
                out.push_str(change.value());
                if !change.value().ends_with('\n') {
                    out.push('\n');
                }
            }
        }
        out.push_str("...\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn create_edit_read_roundtrip() {
        let dir = std::env::temp_dir().join(format!("hydra_fs_test_{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        tokio::fs::create_dir_all(&dir).await.unwrap();

        let created = create_file(
            &serde_json::json!({ "path": "nested/hello.txt", "content": "line one\nline two\n" }),
            &dir,
        )
        .await;
        assert!(created.success);

        let edited = edit_file(
            &serde_json::json!({ "path": "nested/hello.txt", "old_string": "line two", "new_string": "line 2" }),
            &dir,
        )
        .await;
        assert!(edited.success);
        assert!(edited.diff.unwrap().contains("+line 2"));

        let read = read_file(&serde_json::json!({ "path": "nested/hello.txt" }), &dir).await;
        assert!(read.success);
        assert!(read.output.contains("line 2"));

        let missing = edit_file(
            &serde_json::json!({ "path": "nested/hello.txt", "old_string": "nope", "new_string": "x" }),
            &dir,
        )
        .await;
        assert!(!missing.success);

        let multi = multi_edit_file(
            &serde_json::json!({
                "path": "nested/hello.txt",
                "edits": [
                    { "old_string": "line one", "new_string": "line 1" },
                    { "old_string": "line 2", "new_string": "line TWO" }
                ]
            }),
            &dir,
        )
        .await;
        assert!(multi.success);
        let after = tokio::fs::read_to_string(dir.join("nested/hello.txt")).await.unwrap();
        assert!(after.contains("line 1\nline TWO"));

        let bad_multi = multi_edit_file(
            &serde_json::json!({
                "path": "nested/hello.txt",
                "edits": [
                    { "old_string": "line 1", "new_string": "CHANGED" },
                    { "old_string": "does not exist", "new_string": "nope" }
                ]
            }),
            &dir,
        )
        .await;
        assert!(!bad_multi.success);
        let unchanged = tokio::fs::read_to_string(dir.join("nested/hello.txt")).await.unwrap();
        assert!(unchanged.contains("line 1"));

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn move_and_delete_file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("hydra_mv_del_{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(dir.join("a.txt"), "hello\n").await.unwrap();

        let mv = move_file(&serde_json::json!({ "from": "a.txt", "to": "sub/b.txt" }), &dir, false).await;
        assert!(mv.success);
        assert!(!dir.join("a.txt").exists());
        assert!(dir.join("sub/b.txt").exists());

        assert!(!move_file(&serde_json::json!({ "from": "sub/b.txt", "to": "../escape.txt" }), &dir, false).await.success);

        let del = delete_file(&serde_json::json!({ "path": "sub/b.txt" }), &dir, false).await;
        assert!(del.success);
        assert!(del.diff.unwrap().contains("-hello"));
        assert!(!dir.join("sub/b.txt").exists());

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
