use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::config::app_data_dir;
use crate::config::project::ProjectSettings;

const MAX_SKILL_BODY_BYTES: usize = 32 * 1024;
const MAX_DESC_CHARS: usize = 160;

#[derive(Debug, Clone)]
pub struct SkillMeta {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub scope: &'static str,
    pub body_bytes: usize,
}

fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

/// Discovers progressive `SKILL.md` packs across project, global app data, and `~/.agents/skills`,
/// applying shadowing (project > global > user) and per-project `enable_skills` / `disable_skills`.
pub fn load_skills(cwd: &Path, project_settings: Option<&ProjectSettings>) -> Vec<SkillMeta> {
    let mut roots: Vec<(PathBuf, &'static str)> = vec![
        (cwd.join(".hydra").join("skills"), "project"),
        (cwd.join(".agents").join("skills"), "project"),
        (app_data_dir().join("skills"), "global"),
    ];
    if let Some(home) = user_home_dir() {
        roots.push((home.join(".agents").join("skills"), "user"));
    }

    let mut seen = HashSet::new();
    let mut out = Vec::new();

    for (root, scope) in roots {
        let Ok(rd) = std::fs::read_dir(&root) else {
            continue;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());

        for entry in entries {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let skill_file = dir.join("SKILL.md");
            if !skill_file.is_file() {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&skill_file) else {
                continue;
            };
            let fallback_name = dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("skill")
                .trim()
                .to_string();
            let (name, description, body) = parse_skill_md(&raw, &fallback_name);
            let key = name.to_lowercase();
            if seen.contains(&key) {
                continue;
            }
            if let Some(proj) = project_settings {
                if !proj.is_skill_enabled(&name) {
                    continue;
                }
            }
            seen.insert(key);
            out.push(SkillMeta {
                name,
                description,
                path: skill_file,
                scope,
                body_bytes: body.len(),
            });
        }
    }

    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// Parses optional YAML-like frontmatter (`name`, `description`) and returns `(name, description, body)`.
pub fn parse_skill_md(raw: &str, fallback_name: &str) -> (String, String, String) {
    let trimmed_bom = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let body: &str;

    let normalized = trimmed_bom.replace("\r\n", "\n");
    if let Some(after_open) = normalized.strip_prefix("---\n") {
        if let Some(end_idx) = after_open.find("\n---") {
            let fm = &after_open[..end_idx];
            let rest = &after_open[end_idx + 4..];
            body = rest.strip_prefix('\n').unwrap_or(rest).trim();

            let mut current_key: Option<&str> = None;
            let mut desc_lines: Vec<String> = Vec::new();
            for line in fm.lines() {
                let t = line.trim();
                if let Some(val) = t.strip_prefix("name:") {
                    current_key = Some("name");
                    let cleaned = unquote(val.trim());
                    if !cleaned.is_empty() {
                        name = Some(cleaned);
                    }
                } else if let Some(val) = t.strip_prefix("description:") {
                    current_key = Some("description");
                    let v = val.trim();
                    if v == ">" || v == "|" || v == ">-" || v == "|-" {
                        continue;
                    }
                    let cleaned = unquote(v);
                    if !cleaned.is_empty() {
                        desc_lines.push(cleaned);
                    }
                } else if current_key == Some("description")
                    && (line.starts_with(' ') || line.starts_with('\t'))
                    && !t.is_empty()
                {
                    desc_lines.push(t.to_string());
                } else if !t.is_empty() && t.contains(':') && !line.starts_with(' ') {
                    current_key = None;
                }
            }
            if !desc_lines.is_empty() {
                description = Some(desc_lines.join(" "));
            }
        } else {
            body = normalized.trim();
        }
    } else {
        body = normalized.trim();
    }

    let final_name = name.unwrap_or_else(|| fallback_name.to_string());
    let final_desc = description.unwrap_or_else(|| {
        body.lines()
            .map(|l| l.trim().trim_start_matches('#').trim())
            .find(|l| !l.is_empty())
            .unwrap_or("Skill instructions")
            .to_string()
    });
    let clipped_desc = if final_desc.chars().count() > MAX_DESC_CHARS {
        let prefix: String = final_desc.chars().take(MAX_DESC_CHARS - 1).collect();
        format!("{prefix}…")
    } else {
        final_desc
    };

    (final_name, clipped_desc, body.to_string())
}

fn unquote(s: &str) -> String {
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        s[1..s.len() - 1].trim().to_string()
    } else {
        s.to_string()
    }
}

/// Reads the full instruction body of a skill on demand (progressive loading).
pub fn read_skill_body(skills: &[SkillMeta], name_query: &str) -> Result<String, String> {
    let needle = name_query.trim();
    if needle.is_empty() {
        return Err("Missing required argument: name".to_string());
    }
    let Some(skill) = skills.iter().find(|s| s.name.eq_ignore_ascii_case(needle)) else {
        let available = skills
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(if available.is_empty() {
            format!("Skill '{needle}' not found (no skills discovered in .agents/skills/).")
        } else {
            format!("Skill '{needle}' not found. Available: {available}")
        });
    };
    let raw = std::fs::read_to_string(&skill.path)
        .map_err(|e| format!("Failed to read {}: {e}", skill.path.display()))?;
    let (_, _, body) = parse_skill_md(&raw, &skill.name);
    let clipped = if body.len() > MAX_SKILL_BODY_BYTES {
        let end = body.floor_char_boundary(MAX_SKILL_BODY_BYTES);
        format!("{}\n\n… [truncated at 32KB]", &body[..end])
    } else {
        body
    };
    Ok(format!(
        "--- Skill: {} ({}) ---\nSource: {}\n\n{}",
        skill.name,
        skill.scope,
        skill.path.display(),
        clipped
    ))
}

/// Renders a compact progressive catalog for the system prompt (names + 1-line descriptions only).
pub fn format_skills_catalog(skills: &[SkillMeta]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\n\n--- Available Skills (progressive loading) ---\n\
         Call the `Skill` tool with `{ \"name\": \"<skill>\" }` BEFORE executing a task that matches one of these skills:\n",
    );
    for s in skills {
        out.push_str(&format!("- `{}`: {}\n", s.name, s.description));
    }
    out.push_str("--- End Available Skills ---");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_and_multiline_description() {
        let raw = "---\nname: rust-debug\ndescription: >\n  Diagnose Rust borrow checker\n  and async lifetime issues.\n---\n# Rust Debug\nRun cargo check first.";
        let (name, desc, body) = parse_skill_md(raw, "fallback");
        assert_eq!(name, "rust-debug");
        assert_eq!(desc, "Diagnose Rust borrow checker and async lifetime issues.");
        assert!(body.starts_with("# Rust Debug"));
        assert!(!body.contains("name: rust-debug"));
    }

    #[test]
    fn discovers_shadows_filters_and_loads_progressively() {
        let dir = std::env::temp_dir().join(format!("hydra_skills_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hydra_s = dir.join(".hydra").join("skills").join("deploy");
        let agents_s = dir.join(".agents").join("skills").join("deploy");
        let agents_s2 = dir.join(".agents").join("skills").join("review");
        std::fs::create_dir_all(&hydra_s).unwrap();
        std::fs::create_dir_all(&agents_s).unwrap();
        std::fs::create_dir_all(&agents_s2).unwrap();

        std::fs::write(
            hydra_s.join("SKILL.md"),
            "---\nname: deploy\ndescription: Hydra override\n---\nUse hydra deploy.",
        )
        .unwrap();
        std::fs::write(
            agents_s.join("SKILL.md"),
            "---\nname: deploy\ndescription: Agents default\n---\nUse agents deploy.",
        )
        .unwrap();
        std::fs::write(
            agents_s2.join("SKILL.md"),
            "---\nname: review\ndescription: Code review guide\n---\nCheck edge cases.",
        )
        .unwrap();

        let skills = load_skills(&dir, None);
        assert!(skills.iter().any(|s| s.name == "deploy" && s.description == "Hydra override"));
        assert!(skills.iter().any(|s| s.name == "review"));

        let loaded = read_skill_body(&skills, "deploy").unwrap();
        assert!(loaded.contains("Use hydra deploy."));
        assert!(!loaded.contains("Use agents deploy."));

        let catalog = format_skills_catalog(&skills);
        assert!(catalog.contains("`deploy`: Hydra override"));
        assert!(!catalog.contains("Use hydra deploy."));

        let proj: ProjectSettings = toml::from_str(r#"disable_skills = ["review"]"#).unwrap();
        let filtered = load_skills(&dir, Some(&proj));
        assert!(filtered.iter().any(|s| s.name == "deploy"));
        assert!(!filtered.iter().any(|s| s.name == "review"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
