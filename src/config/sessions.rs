use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::agent::message::{ChatMessage, Usage};
use crate::config::app_data_dir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedSession {
    pub id: String,
    pub title: String,
    pub cwd: PathBuf,
    pub provider_id: String,
    pub model: String,
    pub updated_at: String,
    pub updated_epoch: i64,
    pub total_usage: Usage,
    pub history: Vec<ChatMessage>,
    /// Serializable transcript preview lines so resumed sessions look rich immediately.
    pub preview_turns: Vec<SavedTurn>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedTurn {
    pub role: String,
    pub text: String,
    #[serde(default)]
    pub timestamp: String,
}

#[derive(Debug, Clone)]
pub struct SessionMeta {
    #[allow(dead_code)]
    pub id: String,
    pub title: String,
    pub cwd: PathBuf,
    pub model: String,
    pub updated_at: String,
    pub updated_epoch: i64,
    pub total_usage: Usage,
    pub path: PathBuf,
}

pub fn sessions_dir() -> PathBuf {
    app_data_dir().join("sessions")
}

pub fn new_session_id() -> String {
    chrono::Local::now().format("%Y%m%d_%H%M%S").to_string()
}

pub fn save_session(session: &SavedSession) -> Result<PathBuf> {
    let dir = sessions_dir();
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create sessions dir {}", dir.display()))?;
    let path = dir.join(format!("{}.json", session.id));
    let tmp = path.with_extension("json.tmp");
    let raw = serde_json::to_string_pretty(session).context("failed to serialize session")?;
    std::fs::write(&tmp, raw)?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

pub fn load_session(path: &Path) -> Result<SavedSession> {
    let raw = std::fs::read_to_string(path)?;
    let s: SavedSession = serde_json::from_str(&raw)?;
    Ok(s)
}

pub fn delete_session(path: &Path) -> Result<()> {
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

pub fn list_sessions() -> Vec<SessionMeta> {
    let dir = sessions_dir();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(s) = load_session(&path) {
            out.push(SessionMeta {
                id: s.id,
                title: s.title,
                cwd: s.cwd,
                model: s.model,
                updated_at: s.updated_at,
                updated_epoch: s.updated_epoch,
                total_usage: s.total_usage,
                path,
            });
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.updated_epoch));
    out
}

pub fn derive_session_title(first_prompt: &str) -> String {
    let clean: String = first_prompt
        .lines()
        .next()
        .unwrap_or("Untitled session")
        .trim()
        .chars()
        .take(54)
        .collect();
    if clean.is_empty() {
        "Untitled session".to_string()
    } else {
        clean
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_clean_single_line_title() {
        assert_eq!(derive_session_title("  fix bug in main\nextra"), "fix bug in main");
        assert_eq!(derive_session_title("   "), "Untitled session");
    }
}
