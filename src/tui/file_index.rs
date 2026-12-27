use std::path::{Path, PathBuf};

use ignore::WalkBuilder;

const MAX_INDEXED_FILES: usize = 4000;

/// Scans the workspace once (respecting `.gitignore`) and returns relative paths with forward slashes.
pub fn scan_workspace_files(cwd: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let walker = WalkBuilder::new(cwd).hidden(false).build();
    for entry in walker.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        if path.components().any(|c| c.as_os_str() == ".git") {
            continue;
        }
        let rel = path.strip_prefix(cwd).unwrap_or(path);
        let norm = rel.to_string_lossy().replace('\\', "/");
        if !norm.is_empty() {
            files.push(norm);
        }
        if files.len() >= MAX_INDEXED_FILES {
            break;
        }
    }
    files.sort();
    files
}

pub const VIRTUAL_MENTIONS: &[&str] = &["git", "staged", "errors"];

/// Scores and filters virtual mentions (`@git`, `@staged`, `@errors`) plus cached workspace paths.
pub fn filter_files_with_virtual(files: &[String], query: &str, limit: usize) -> Vec<String> {
    let q = query.trim().to_lowercase().replace('\\', "/");
    let mut out = Vec::new();
    for v in VIRTUAL_MENTIONS {
        if q.is_empty() || v.starts_with(&q) || v.contains(&q) {
            out.push((*v).to_string());
        }
    }
    let rem = limit.saturating_sub(out.len());
    for p in filter_files(files, query, rem) {
        out.push(p.clone());
    }
    out
}

/// Scores and filters cached workspace paths against an `@query` string.
pub fn filter_files<'a>(files: &'a [String], query: &str, limit: usize) -> Vec<&'a String> {
    let q = query.trim().to_lowercase().replace('\\', "/");
    if q.is_empty() {
        return files.iter().take(limit).collect();
    }

    let mut scored: Vec<(u8, usize, &'a String)> = Vec::new();
    for (idx, path) in files.iter().enumerate() {
        let lower = path.to_lowercase();
        let file_name = lower.rsplit('/').next().unwrap_or(&lower);
        if file_name == q {
            scored.push((0, idx, path));
        } else if file_name.starts_with(&q) {
            scored.push((1, idx, path));
        } else if lower.starts_with(&q) {
            scored.push((2, idx, path));
        } else if file_name.contains(&q) {
            scored.push((3, idx, path));
        } else if lower.contains(&q) {
            scored.push((4, idx, path));
        } else if is_subsequence(&q, file_name) {
            scored.push((5, idx, path));
        }
    }

    scored.sort_by_key(|(rank, idx, _)| (*rank, *idx));
    scored.into_iter().take(limit).map(|(_, _, p)| p).collect()
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut h = haystack.chars();
    for c in needle.chars() {
        if !h.any(|hc| hc == c) {
            return false;
        }
    }
    true
}

/// Extracts all `@path` tokens from a prompt string.
pub fn extract_file_mentions(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in text.split_whitespace() {
        if let Some(rest) = token.strip_prefix('@') {
            let cleaned = rest.trim_end_matches([',', '.', ';', ':', ')', ']', '"', '\'']);
            if !cleaned.is_empty() && !out.iter().any(|existing| existing == cleaned) {
                out.push(cleaned.to_string());
            }
        }
    }
    out
}

pub fn expand_cd_path(cwd: &Path, raw: &str) -> PathBuf {
    let trimmed = crate::config::import::strip_quotes(raw);
    if trimmed == "~" {
        if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
            return PathBuf::from(home);
        }
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
            return PathBuf::from(home).join(rest);
        }
    }
    let pb = PathBuf::from(trimmed);
    if pb.is_absolute() {
        pb
    } else {
        cwd.join(pb)
    }
}

/// Returns sorted directory suggestions matching the typed argument after `/cd `.
/// Each suggestion is formatted ready to replace the argument (with trailing `/`).
pub fn list_dir_completions(cwd: &Path, raw_arg: &str, limit: usize) -> Vec<String> {
    let cleaned = raw_arg.trim_start().trim_start_matches(['"', '\'']);
    let has_trailing_sep = cleaned.ends_with('/') || cleaned.ends_with('\\');

    let (parent_prefix, base_dir, needle) = if cleaned.is_empty() {
        (String::new(), cwd.to_path_buf(), String::new())
    } else if has_trailing_sep {
        let dir = expand_cd_path(cwd, cleaned);
        (cleaned.replace('\\', "/"), dir, String::new())
    } else {
        let norm = cleaned.replace('\\', "/");
        if let Some(pos) = norm.rfind('/') {
            let prefix = norm[..=pos].to_string();
            let dir = expand_cd_path(cwd, &prefix);
            let name_part = norm[pos + 1..].to_lowercase();
            (prefix, dir, name_part)
        } else {
            (String::new(), cwd.to_path_buf(), norm.to_lowercase())
        }
    };

    let mut out = Vec::new();
    let show_parent = (cleaned.is_empty() || needle.starts_with('.')) && base_dir.parent().is_some();

    // Put explicit dot-prefix parent navigation first (e.g. `/cd ..` or `/cd foo/..`).
    if show_parent && needle.starts_with('.') {
        out.push(format!("{parent_prefix}../"));
    }

    if let Ok(rd) = std::fs::read_dir(&base_dir) {
        let mut subdirs: Vec<String> = Vec::new();
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let name_lower = name.to_lowercase();
            if name_lower == ".git" {
                continue;
            }
            if needle.is_empty() || name_lower.starts_with(&needle) || name_lower.contains(&needle) {
                subdirs.push(name);
            }
        }

        // Prefix matches first, then alphabetical
        subdirs.sort_by(|a, b| {
            let a_pre = !needle.is_empty() && a.to_lowercase().starts_with(&needle);
            let b_pre = !needle.is_empty() && b.to_lowercase().starts_with(&needle);
            b_pre.cmp(&a_pre).then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
        });

        for name in subdirs {
            out.push(format!("{parent_prefix}{name}/"));
            if out.len() >= limit {
                break;
            }
        }
    }

    // On bare `/cd `, append `../` at the end so it never hijacks the first match.
    if show_parent && cleaned.is_empty() && out.len() < limit {
        out.push(format!("{parent_prefix}../"));
    }

    out.truncate(limit);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_filters_subdirectories_for_cd() {
        let base = std::env::temp_dir().join(format!("hydra_cd_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("alpha/nested")).unwrap();
        std::fs::create_dir_all(base.join("beta")).unwrap();
        std::fs::write(base.join("not_a_dir.txt"), "hi").unwrap();

        let all = list_dir_completions(&base, "", 20);
        assert!(all.contains(&"alpha/".to_string()));
        assert!(all.contains(&"beta/".to_string()));
        assert!(all.contains(&"../".to_string()));
        assert_eq!(all.last().map(String::as_str), Some("../"));
        assert!(!all.iter().any(|s| s.contains("not_a_dir")));

        let nested = list_dir_completions(&base, "alpha/", 20);
        assert_eq!(nested, vec!["alpha/nested/".to_string()]);
        assert!(!nested.iter().any(|s| s.contains("..")));

        std::fs::create_dir_all(base.join("empty")).unwrap();
        let empty = list_dir_completions(&base, "empty/", 20);
        assert!(empty.is_empty());

        let parent_explicit = list_dir_completions(&base, "alpha/..", 20);
        assert_eq!(parent_explicit, vec!["alpha/../".to_string()]);

        let filtered = list_dir_completions(&base, "be", 20);
        assert_eq!(filtered, vec!["beta/".to_string()]);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn ranks_filename_prefix_first() {
        let files = vec![
            "src/agent/mod.rs".to_string(),
            "src/tui/widgets/composer.rs".to_string(),
            "Cargo.toml".to_string(),
        ];
        let hits = filter_files(&files, "comp", 10);
        assert_eq!(hits[0], "src/tui/widgets/composer.rs");
    }

    #[test]
    fn extracts_at_file_mentions() {
        let m = extract_file_mentions("check @src/main.rs and @Cargo.toml, thanks");
        assert_eq!(m, vec!["src/main.rs", "Cargo.toml"]);
    }
}
