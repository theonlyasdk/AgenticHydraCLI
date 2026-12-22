use std::path::{Path, PathBuf};

use crate::config::app_data_dir;

#[derive(Debug, Clone)]
pub struct CustomPromptCommand {
    /// Leading slash name, e.g. `/review`
    pub name: String,
    pub description: String,
    pub template: String,
    pub source_label: &'static str,
}

/// Scans `<cwd>/.hydra/commands/*.md` and `%LOCALAPPDATA%\ASDK\AgenticHydraCLI\commands/*.md`.
pub fn load_custom_commands(cwd: &Path) -> Vec<CustomPromptCommand> {
    let mut out = Vec::new();
    let global_dir = app_data_dir().join("commands");
    let local_dir = cwd.join(".hydra").join("commands");

    scan_dir(&local_dir, "workspace", &mut out);
    scan_dir(&global_dir, "global", &mut out);
    out
}

fn scan_dir(dir: &PathBuf, source_label: &'static str, out: &mut Vec<CustomPromptCommand>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let cmd_name = format!("/{}", stem.trim().to_lowercase());
        if out.iter().any(|c| c.name == cmd_name) {
            continue; // workspace shadows global
        }
        let Ok(template) = std::fs::read_to_string(&path) else {
            continue;
        };
        let first_line = template
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("Custom prompt command")
            .trim_start_matches('#')
            .trim();
        let desc: String = first_line.chars().take(48).collect();
        out.push(CustomPromptCommand {
            name: cmd_name,
            description: desc,
            template,
            source_label,
        });
    }
}

pub fn interpolate_template(template: &str, args: &str, cwd: &Path) -> String {
    let mut result = template
        .replace("{{args}}", args)
        .replace("{{cwd}}", &cwd.display().to_string());

    if result.contains("{{git}}") {
        let git_diff = std::process::Command::new("git")
            .args(["diff"])
            .current_dir(cwd)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        result = result.replace("{{git}}", &git_diff);
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_args_and_cwd() {
        let out = interpolate_template("Review {{args}} in {{cwd}}", "main.rs", Path::new("/repo"));
        assert!(out.contains("Review main.rs in /repo"));
    }
}
