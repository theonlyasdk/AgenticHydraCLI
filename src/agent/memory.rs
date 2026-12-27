use std::path::{Path, PathBuf};

const MEMORY_CANDIDATES: &[&str] = &["HYDRA.md", "AGENTS.md", "CLAUDE.md"];
const MAX_MEMORY_BYTES: usize = 24 * 1024;
const MAX_SINGLE_FILE_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone)]
pub struct MemorySource {
    #[allow(dead_code)]
    pub path: PathBuf,
    pub file_name: String,
    pub bytes: usize,
    pub scope: String,
}

#[derive(Debug, Clone)]
pub struct ProjectMemory {
    pub file_name: String,
    pub content: String,
    pub sources: Vec<MemorySource>,
}

impl ProjectMemory {
    /// Human-readable provenance summary listing each loaded instruction file and size.
    pub fn provenance_summary(&self) -> String {
        self.sources
            .iter()
            .map(|s| format!("{} ({}, {} B)", s.file_name, s.scope, s.bytes))
            .collect::<Vec<_>>()
            .join(" → ")
    }
}

/// Finds the enclosing git root (if any) by walking ancestors for `.git`.
fn find_git_root(start: &Path) -> Option<PathBuf> {
    let mut cur = start;
    loop {
        if cur.join(".git").exists() {
            return Some(cur.to_path_buf());
        }
        cur = cur.parent()?;
    }
}

/// Loads project memory hierarchically from the git root (if any) down to `cwd`,
/// picking the first matching candidate (`HYDRA.md`, `AGENTS.md`, `CLAUDE.md`) per directory
/// and recording provenance for every injected file.
pub fn load_project_memory(cwd: &Path) -> Option<ProjectMemory> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(root) = find_git_root(cwd) {
        let mut cur = cwd;
        loop {
            dirs.push(cur.to_path_buf());
            if cur == root {
                break;
            }
            match cur.parent() {
                Some(p) => cur = p,
                None => break,
            }
        }
        dirs.reverse();
    } else {
        dirs.push(cwd.to_path_buf());
    }

    let mut sections = Vec::new();
    let mut sources = Vec::new();
    let mut total_bytes = 0usize;

    for dir in &dirs {
        if total_bytes >= MAX_MEMORY_BYTES {
            break;
        }
        for name in MEMORY_CANDIDATES {
            let path = dir.join(name);
            if !path.is_file() {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let budget = MAX_SINGLE_FILE_BYTES.min(MAX_MEMORY_BYTES.saturating_sub(total_bytes));
            let content = if trimmed.len() > budget {
                let end = trimmed.floor_char_boundary(budget);
                format!("{}\n… [truncated at {budget}B]", &trimmed[..end])
            } else {
                trimmed.to_string()
            };
            let scope = if dir == cwd {
                "cwd".to_string()
            } else if let Ok(rel) = cwd.strip_prefix(dir) {
                let depth = rel.components().count();
                format!("parent-{depth}")
            } else {
                "ancestor".to_string()
            };
            let bytes = content.len();
            total_bytes = total_bytes.saturating_add(bytes);
            if dirs.len() > 1 {
                sections.push(format!("### {} ({scope})\n{content}", path.display()));
            } else {
                sections.push(content);
            }
            sources.push(MemorySource {
                path,
                file_name: (*name).to_string(),
                bytes,
                scope,
            });
            break; // one candidate per directory
        }
    }

    if sources.is_empty() {
        return None;
    }

    let label = if sources.len() == 1 {
        sources[0].file_name.clone()
    } else {
        format!("{} files", sources.len())
    };
    Some(ProjectMemory {
        file_name: label,
        content: sections.join("\n\n"),
        sources,
    })
}

/// Generates a starter `HYDRA.md` describing the workspace stack, layout, and common commands.
pub fn generate_hydra_md(cwd: &Path) -> String {
    let mut stack = Vec::new();
    let mut commands = Vec::new();

    if cwd.join("Cargo.toml").is_file() {
        stack.push("Rust (Cargo)");
        commands.push("- `cargo test` — run unit tests");
        commands.push("- `cargo clippy --all-targets -- -D warnings` — lint");
        commands.push("- `cargo build --release` — build optimized binary");
    }
    if cwd.join("package.json").is_file() {
        stack.push("Node.js / TypeScript");
        commands.push("- `npm run dev` — start dev server");
        commands.push("- `npm test` — run test suite");
        commands.push("- `npm run build` — production build");
    }
    if cwd.join("pyproject.toml").is_file() || cwd.join("requirements.txt").is_file() {
        stack.push("Python");
        commands.push("- `pytest` — run tests");
    }
    if cwd.join("build.gradle").is_file() || cwd.join("build.gradle.kts").is_file() {
        stack.push("Gradle / Android / Kotlin");
        commands.push("- `./gradlew assembleDebug` — build debug artifact");
    }

    let mut top_entries = Vec::new();
    if let Ok(rd) = std::fs::read_dir(cwd) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            let suffix = if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                "/"
            } else {
                ""
            };
            top_entries.push(format!("- `{name}{suffix}`"));
        }
    }
    top_entries.sort();
    top_entries.truncate(20);

    let stack_str = if stack.is_empty() {
        "General workspace".to_string()
    } else {
        stack.join(", ")
    };
    let cmds_str = if commands.is_empty() {
        "- Add your build/test commands here".to_string()
    } else {
        commands.join("\n")
    };
    let layout_str = if top_entries.is_empty() {
        "- (empty directory)".to_string()
    } else {
        top_entries.join("\n")
    };
    let project_name = cwd
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Project".to_string());

    format!(
        "# {project_name} — HYDRA.md\n\n\
         Project guidance automatically loaded by AgenticHydraCLI.\n\n\
         ## Stack\n{stack_str}\n\n\
         ## Common Commands\n{cmds_str}\n\n\
         ## Top-Level Layout\n{layout_str}\n\n\
         ## Conventions\n\
         - Keep changes focused and minimal.\n\
         - Run verification commands after edits.\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_hierarchical_memory_with_provenance() {
        let root = std::env::temp_dir().join(format!("hydra_mem_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sub = root.join("packages").join("app");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(root.join("AGENTS.md"), "root rule").unwrap();
        std::fs::write(sub.join("HYDRA.md"), "app rule").unwrap();

        let mem = load_project_memory(&sub).expect("expected memory");
        assert_eq!(mem.sources.len(), 2);
        assert_eq!(mem.sources[0].file_name, "AGENTS.md");
        assert_eq!(mem.sources[1].file_name, "HYDRA.md");
        assert!(mem.content.contains("root rule"));
        assert!(mem.content.contains("app rule"));
        assert!(mem.provenance_summary().contains("AGENTS.md"));
        assert!(mem.provenance_summary().contains("HYDRA.md"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
