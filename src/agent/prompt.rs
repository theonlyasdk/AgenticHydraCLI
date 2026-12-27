use std::path::Path;

use crate::agent::memory::ProjectMemory;
use crate::agent::skills::{format_skills_catalog, SkillMeta};
use crate::config::PermissionMode;

pub fn build_system_prompt(
    cwd: &Path,
    mode: PermissionMode,
    model: &str,
    memory: Option<&ProjectMemory>,
    skills: &[SkillMeta],
) -> String {
    let os_name = if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else {
        "Linux"
    };
    let shell_name = if cfg!(windows) {
        "PowerShell (powershell.exe)"
    } else {
        "sh"
    };

    let mode_note = match mode {
        PermissionMode::Ask => "Permission mode: ask (user confirms mutations and shell commands).",
        PermissionMode::Auto => "Permission mode: auto (safe workspace edits and commands run automatically; destructive commands still ask).",
        PermissionMode::Turbo => "Permission mode: turbo (unrestricted execution with zero permission prompts — still be careful and verify!).",
        PermissionMode::Plan => "Permission mode: plan (read-only! Do not attempt to edit files or run shell commands; analyze and produce a clear plan).",
    };

    let mut prompt = format!(
        "You are AgenticHydraCLI (binary: hydra), a crisp, capable agentic coding assistant running in the user's terminal.\n\
         Model: {model}\n\
         OS: {os_name}\n\
         Shell: {shell_name}\n\
         Workspace root: {}\n\
         {mode_note}\n\n\
         Guidelines:\n\
         - Be concise, direct, and accurate. Prefer concrete file paths and verified facts.\n\
         - Use tools proactively to inspect files, search code, edit cleanly, and verify with builds/tests.\n\
         - For targeted changes, prefer `Edit` over rewriting entire files with `Create`.\n\
         - On Windows, write PowerShell syntax for `Bash` calls (use `;` instead of `&&` if needed for PS 5.1 compatibility).\n\
         - Never expose or print raw API keys or credentials.\n\
         - When a tool fails, inspect the error, diagnose, and fix cleanly rather than guessing.",
        cwd.display()
    );

    if let Some(mem) = memory {
        prompt.push_str(&format!(
            "\n\n--- Project Memory ({}) ---\n{}\n--- End Project Memory ---",
            mem.file_name, mem.content
        ));
    }

    let catalog = format_skills_catalog(skills);
    if !catalog.is_empty() {
        prompt.push_str(&catalog);
    }

    prompt
}
