use std::path::Path;

const MEMORY_CANDIDATES: &[&str] = &["HYDRA.md", "AGENTS.md", "CLAUDE.md"];
const MAX_MEMORY_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone)]
pub struct ProjectMemory {
    pub file_name: String,
    pub content: String,
}

pub fn load_project_memory(cwd: &Path) -> Option<ProjectMemory> {
    for name in MEMORY_CANDIDATES {
        let path = cwd.join(name);
        if path.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    let content = if trimmed.len() > MAX_MEMORY_BYTES {
                        let end = trimmed.floor_char_boundary(MAX_MEMORY_BYTES);
                        format!("{}\n… [truncated at 16KB]", &trimmed[..end])
                    } else {
                        trimmed.to_string()
                    };
                    return Some(ProjectMemory {
                        file_name: (*name).to_string(),
                        content,
                    });
                }
            }
        }
    }
    None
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
