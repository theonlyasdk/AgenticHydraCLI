use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::agent::message::{
    ChatMessage, NoticeLevel, ToolCallEntry, ToolStatus, TranscriptKind, Usage,
};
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
    /// Serializable transcript preview lines so older resumed sessions still load.
    #[serde(default)]
    pub preview_turns: Vec<SavedTurn>,
    /// Full transcript items (including thinking blocks, tool calls, diffs, and usage summaries).
    #[serde(default)]
    pub transcript: Vec<SavedTranscriptKind>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedToolCall {
    pub call_id: String,
    pub tool_name: String,
    pub args_preview: String,
    pub args_raw: String,
    pub status: String,
    pub output: String,
    #[serde(default)]
    pub diff: Option<String>,
    #[serde(default)]
    pub elapsed_ms: Option<u64>,
}

impl SavedToolCall {
    pub fn from_entry(e: &ToolCallEntry) -> Self {
        let status = match e.status {
            ToolStatus::Running => "running",
            ToolStatus::Success => "success",
            ToolStatus::Error => "error",
            ToolStatus::Denied => "denied",
        };
        Self {
            call_id: e.call_id.clone(),
            tool_name: e.tool_name.clone(),
            args_preview: e.args_preview.clone(),
            args_raw: e.args_raw.clone(),
            status: status.to_string(),
            output: e.output.clone(),
            diff: e.diff.clone(),
            elapsed_ms: e.elapsed.map(|d| d.as_millis() as u64),
        }
    }

    pub fn into_entry(self) -> ToolCallEntry {
        let status = match self.status.as_str() {
            "error" => ToolStatus::Error,
            "denied" => ToolStatus::Denied,
            _ => ToolStatus::Success,
        };
        ToolCallEntry {
            call_id: self.call_id,
            tool_name: self.tool_name,
            args_preview: self.args_preview,
            args_raw: self.args_raw,
            status,
            output: self.output,
            diff: self.diff,
            started_at: Instant::now(),
            elapsed: self.elapsed_ms.map(Duration::from_millis),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SavedTranscriptKind {
    UserPrompt {
        text: String,
        #[serde(default)]
        timestamp: String,
        #[serde(default)]
        attached_summary: Option<String>,
    },
    AssistantText {
        text: String,
    },
    Thinking {
        text: String,
        #[serde(default)]
        elapsed_ms: Option<u64>,
        #[serde(default)]
        tokens: u64,
        #[serde(default)]
        expanded: bool,
    },
    ToolGroup {
        calls: Vec<SavedToolCall>,
        #[serde(default)]
        expanded: bool,
    },
    SlashEcho {
        command: String,
        note: String,
    },
    UsageSummary {
        usage: Usage,
        #[serde(default)]
        elapsed_ms: Option<u64>,
        #[serde(default)]
        tok_per_sec: Option<f32>,
        #[serde(default)]
        timestamp: String,
    },
    Notice {
        level: String,
        text: String,
    },
}

impl SavedTranscriptKind {
    pub fn from_kind(kind: &TranscriptKind) -> Self {
        match kind {
            TranscriptKind::UserPrompt {
                text,
                timestamp,
                attached_summary,
            } => Self::UserPrompt {
                text: text.clone(),
                timestamp: timestamp.clone(),
                attached_summary: attached_summary.clone(),
            },
            TranscriptKind::AssistantText { text, .. } => {
                Self::AssistantText { text: text.clone() }
            }
            TranscriptKind::Thinking {
                text,
                elapsed,
                tokens,
                expanded,
                ..
            } => Self::Thinking {
                text: text.clone(),
                elapsed_ms: elapsed.map(|d| d.as_millis() as u64),
                tokens: *tokens,
                expanded: *expanded,
            },
            TranscriptKind::ToolGroup { calls, expanded } => Self::ToolGroup {
                calls: calls.iter().map(SavedToolCall::from_entry).collect(),
                expanded: *expanded,
            },
            TranscriptKind::SlashEcho { command, note } => Self::SlashEcho {
                command: command.clone(),
                note: note.clone(),
            },
            TranscriptKind::UsageSummary {
                usage,
                elapsed,
                tok_per_sec,
                timestamp,
            } => Self::UsageSummary {
                usage: *usage,
                elapsed_ms: elapsed.map(|d| d.as_millis() as u64),
                tok_per_sec: *tok_per_sec,
                timestamp: timestamp.clone(),
            },
            TranscriptKind::Notice { level, text } => Self::Notice {
                level: match level {
                    NoticeLevel::Info => "info",
                    NoticeLevel::Warn => "warn",
                    NoticeLevel::Error => "error",
                }
                .to_string(),
                text: text.clone(),
            },
        }
    }

    pub fn into_kind(self) -> TranscriptKind {
        match self {
            Self::UserPrompt {
                text,
                timestamp,
                attached_summary,
            } => TranscriptKind::UserPrompt {
                text,
                timestamp,
                attached_summary,
            },
            Self::AssistantText { text } => TranscriptKind::AssistantText {
                text,
                streaming: false,
            },
            Self::Thinking {
                text,
                elapsed_ms,
                tokens,
                expanded,
            } => TranscriptKind::Thinking {
                text,
                started_at: Instant::now(),
                elapsed: elapsed_ms.map(Duration::from_millis),
                tokens,
                expanded,
                done: true,
            },
            Self::ToolGroup { calls, expanded } => TranscriptKind::ToolGroup {
                calls: calls.into_iter().map(SavedToolCall::into_entry).collect(),
                expanded,
            },
            Self::SlashEcho { command, note } => TranscriptKind::SlashEcho { command, note },
            Self::UsageSummary {
                usage,
                elapsed_ms,
                tok_per_sec,
                timestamp,
            } => TranscriptKind::UsageSummary {
                usage,
                elapsed: elapsed_ms.map(Duration::from_millis),
                tok_per_sec,
                timestamp,
            },
            Self::Notice { level, text } => TranscriptKind::Notice {
                level: match level.as_str() {
                    "warn" => NoticeLevel::Warn,
                    "error" => NoticeLevel::Error,
                    _ => NoticeLevel::Info,
                },
                text,
            },
        }
    }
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

fn normalize_path_key(p: &Path) -> String {
    let resolved = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let mut s = resolved.to_string_lossy().replace('/', "\\");
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        s = stripped.to_string();
    }
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    #[cfg(windows)]
    {
        s = s.to_lowercase();
    }
    s
}

/// Returns the most recent saved session whose workspace matches `cwd`.
pub fn latest_session_for_cwd<'a>(cwd: &Path, sessions: &'a [SessionMeta]) -> Option<&'a SessionMeta> {
    let target = normalize_path_key(cwd);
    sessions
        .iter()
        .filter(|s| normalize_path_key(&s.cwd) == target)
        .max_by_key(|s| s.updated_epoch)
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

    #[test]
    fn roundtrips_thinking_and_tool_groups_in_session() {
        let thinking = TranscriptKind::Thinking {
            text: "Checking the files".into(),
            started_at: Instant::now(),
            elapsed: Some(Duration::from_millis(1200)),
            tokens: 42,
            expanded: true,
            done: true,
        };
        let tools = TranscriptKind::ToolGroup {
            calls: vec![ToolCallEntry {
                call_id: "c1".into(),
                tool_name: "Edit".into(),
                args_preview: "index.html".into(),
                args_raw: "{\"path\":\"index.html\"}".into(),
                status: ToolStatus::Success,
                output: "Edited index.html".into(),
                diff: Some("-old\n+new".into()),
                started_at: Instant::now(),
                elapsed: Some(Duration::from_millis(85)),
            }],
            expanded: false,
        };

        let saved = vec![
            SavedTranscriptKind::from_kind(&thinking),
            SavedTranscriptKind::from_kind(&tools),
        ];
        let json = serde_json::to_string(&saved).unwrap();
        let loaded: Vec<SavedTranscriptKind> = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.len(), 2);

        match loaded[0].clone().into_kind() {
            TranscriptKind::Thinking { text, elapsed, tokens, expanded, done, .. } => {
                assert_eq!(text, "Checking the files");
                assert_eq!(elapsed, Some(Duration::from_millis(1200)));
                assert_eq!(tokens, 42);
                assert!(expanded);
                assert!(done);
            }
            _ => panic!("expected Thinking"),
        }

        match loaded[1].clone().into_kind() {
            TranscriptKind::ToolGroup { calls, expanded } => {
                assert!(!expanded);
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0].tool_name, "Edit");
                assert_eq!(calls[0].diff.as_deref(), Some("-old\n+new"));
                assert_eq!(calls[0].status, ToolStatus::Success);
                assert_eq!(calls[0].elapsed, Some(Duration::from_millis(85)));
            }
            _ => panic!("expected ToolGroup"),
        }
    }

    #[test]
    fn matches_latest_session_for_cwd_only() {
        let mk = |id: &str, cwd: &str, epoch: i64| SessionMeta {
            id: id.into(),
            title: id.into(),
            cwd: PathBuf::from(cwd),
            model: "m".into(),
            updated_at: "now".into(),
            updated_epoch: epoch,
            total_usage: Usage::default(),
            path: PathBuf::from(format!("{id}.json")),
        };
        let sessions = vec![
            mk("other_newest", r"C:\projects\other", 300),
            mk("mine_new", r"C:\projects\hydra\", 200),
            mk("mine_old", r"C:\projects\hydra", 100),
        ];
        let matched = latest_session_for_cwd(Path::new(r"C:\projects\hydra"), &sessions)
            .expect("should match cwd");
        assert_eq!(matched.id, "mine_new");
        assert!(latest_session_for_cwd(Path::new(r"C:\projects\missing"), &sessions).is_none());
    }
}
