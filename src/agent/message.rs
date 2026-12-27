use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Raw JSON string of arguments as produced by the LLM.
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageAttachment {
    pub id: usize,
    pub label: String,
    pub source_desc: String,
    pub mime_type: String,
    pub bytes_len: usize,
    pub width: u32,
    pub height: u32,
    pub base64_data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAttachment>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            images: Vec::new(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            images: Vec::new(),
        }
    }

    pub fn user_with_images(content: impl Into<String>, images: Vec<ImageAttachment>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            images,
        }
    }

    pub fn assistant(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls,
            tool_call_id: None,
            tool_name: None,
            images: Vec::new(),
        }
    }

    pub fn tool_result(
        tool_call_id: impl Into<String>,
        tool_name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            tool_name: Some(tool_name.into()),
            images: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub thinking_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_creation_tokens: u64,
}

impl Usage {
    pub fn add_assign(&mut self, other: Usage) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.thinking_tokens = self.thinking_tokens.saturating_add(other.thinking_tokens);
        self.cache_read_tokens = self.cache_read_tokens.saturating_add(other.cache_read_tokens);
        self.cache_creation_tokens = self
            .cache_creation_tokens
            .saturating_add(other.cache_creation_tokens);
    }

    pub fn total_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.output_tokens)
            .saturating_add(self.thinking_tokens)
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_creation_tokens)
    }

    pub fn cache_hit_pct(&self) -> Option<u8> {
        let total_in = self
            .input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_creation_tokens);
        if total_in == 0 || (self.cache_read_tokens == 0 && self.cache_creation_tokens == 0) {
            return None;
        }
        Some(((self.cache_read_tokens as f64 / total_in as f64) * 100.0).round() as u8)
    }

    pub fn is_zero(&self) -> bool {
        self.input_tokens == 0
            && self.output_tokens == 0
            && self.thinking_tokens == 0
            && self.cache_read_tokens == 0
            && self.cache_creation_tokens == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    Success,
    Error,
    Denied,
}

#[derive(Debug, Clone)]
pub struct ToolCallEntry {
    pub call_id: String,
    pub tool_name: String,
    pub args_preview: String,
    pub args_raw: String,
    pub status: ToolStatus,
    pub output: String,
    pub diff: Option<String>,
    pub started_at: Instant,
    pub elapsed: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    #[allow(dead_code)]
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
pub enum TranscriptKind {
    UserPrompt {
        text: String,
        timestamp: String,
        attached_summary: Option<String>,
    },
    AssistantText {
        text: String,
        streaming: bool,
    },
    Thinking {
        text: String,
        started_at: Instant,
        elapsed: Option<Duration>,
        tokens: u64,
        expanded: bool,
        done: bool,
    },
    ToolGroup {
        calls: Vec<ToolCallEntry>,
        expanded: bool,
    },
    SlashEcho {
        command: String,
        note: String,
    },
    UsageSummary {
        usage: Usage,
        elapsed: Option<Duration>,
        tok_per_sec: Option<f32>,
        timestamp: String,
    },
    Notice {
        level: NoticeLevel,
        text: String,
    },
}

#[derive(Debug, Clone)]
pub struct TranscriptItem {
    pub id: u64,
    pub revision: u64,
    pub kind: TranscriptKind,
}

impl TranscriptItem {
    pub fn new(id: u64, kind: TranscriptKind) -> Self {
        Self {
            id,
            revision: 0,
            kind,
        }
    }

    pub fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

pub fn estimate_tokens_from_chars(chars: usize) -> u64 {
    ((chars as f64) / 4.0).ceil() as u64
}

pub fn estimate_context_tokens(messages: &[ChatMessage]) -> u64 {
    messages
        .iter()
        .map(|m| {
            let args_len: usize = m.tool_calls.iter().map(|tc| tc.arguments.len()).sum();
            let img_tokens = (m.images.len() as u64) * 512;
            estimate_tokens_from_chars(m.content.len() + args_len + 16) + img_tokens
        })
        .sum()
}

pub fn current_timestamp() -> String {
    let raw = chrono::Local::now().format("%I:%M %p").to_string();
    raw.strip_prefix('0').unwrap_or(&raw).to_string()
}
