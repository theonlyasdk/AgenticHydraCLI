pub mod anthropic;
pub mod openai_compat;

use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::agent::message::{ChatMessage, ToolCall, Usage};
use crate::agent::rate_limits::RateLimitPolicy;
use crate::config::providers::ApiStyle;

#[derive(Debug, Clone)]
pub struct ModelInfo {
    pub id: String,
    #[allow(dead_code)]
    pub label: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

impl ToolSpec {
    pub fn new(name: impl Into<String>, description: impl Into<String>, parameters: Value) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
        }
    }
}

#[derive(Debug, Clone)]
pub enum StreamDelta {
    Thinking(String),
    Text(String),
    ToolCallComplete(ToolCall),
    Usage(Usage),
    Done,
}

#[derive(Debug, Clone)]
pub struct ProviderRuntime {
    pub provider_id: String,
    pub api_style: ApiStyle,
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub max_output_tokens: u32,
    pub thinking_enabled: bool,
    pub rate_limit: RateLimitPolicy,
}

#[derive(Debug)]
pub enum StreamError {
    RateLimited { message: String, retry_after_ms: u64 },
    Other(String),
}

impl From<String> for StreamError {
    fn from(s: String) -> Self {
        Self::Other(s)
    }
}

impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RateLimited { message, .. } | Self::Other(message) => write!(f, "{message}"),
        }
    }
}

pub fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .user_agent("AgenticHydraCLI/0.1.0")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub async fn stream_chat(
    client: &reqwest::Client,
    runtime: &ProviderRuntime,
    messages: &[ChatMessage],
    tools: &[ToolSpec],
    tx: mpsc::UnboundedSender<StreamDelta>,
    cancel: CancellationToken,
) -> Result<(), StreamError> {
    match runtime.api_style {
        ApiStyle::OpenAiCompat => {
            openai_compat::stream_chat(client, runtime, messages, tools, tx, cancel).await
        }
        ApiStyle::Anthropic => {
            anthropic::stream_chat(client, runtime, messages, tools, tx, cancel).await
        }
    }
}

pub async fn fetch_models(
    client: &reqwest::Client,
    api_style: ApiStyle,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<ModelInfo>, String> {
    match api_style {
        ApiStyle::OpenAiCompat => openai_compat::fetch_models(client, base_url, api_key).await,
        ApiStyle::Anthropic => anthropic::fetch_models(client, base_url, api_key).await,
    }
}

pub async fn test_connection(
    client: &reqwest::Client,
    api_style: ApiStyle,
    base_url: &str,
    api_key: Option<&str>,
    model: &str,
) -> Result<Duration, String> {
    let start = std::time::Instant::now();
    match api_style {
        ApiStyle::OpenAiCompat => {
            let _ = openai_compat::fetch_models(client, base_url, api_key).await?;
        }
        ApiStyle::Anthropic => {
            anthropic::ping(client, base_url, api_key, model).await?;
        }
    }
    Ok(start.elapsed())
}

/// Shared SSE line buffer that splits complete lines across arbitrary UTF-8 chunk boundaries.
#[derive(Default)]
pub struct SseParser {
    buf: String,
    data_lines: Vec<String>,
}

impl SseParser {
    pub fn push_str(&mut self, chunk: &str) -> Vec<String> {
        self.buf.push_str(chunk);
        let mut out = Vec::new();

        while let Some(pos) = self.buf.find('\n') {
            let mut line = self.buf.drain(..=pos).collect::<String>();
            if line.ends_with('\n') {
                line.pop();
            }
            if line.ends_with('\r') {
                line.pop();
            }
            if line.is_empty() {
                if !self.data_lines.is_empty() {
                    out.push(self.data_lines.join("\n"));
                    self.data_lines.clear();
                }
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("data:") {
                self.data_lines.push(rest.trim_start().to_string());
            }
        }

        out
    }

    pub fn finish(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.buf.is_empty() {
            let line = std::mem::take(&mut self.buf);
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if let Some(rest) = trimmed.strip_prefix("data:") {
                self.data_lines.push(rest.trim_start().to_string());
            }
        }
        if !self.data_lines.is_empty() {
            out.push(self.data_lines.join("\n"));
            self.data_lines.clear();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_parser_handles_split_chunks_and_crlf() {
        let mut p = SseParser::default();
        assert!(p.push_str("data: {\"a\":").is_empty());
        let events = p.push_str("1}\r\n\r\n: keepalive\r\ndata: [DONE]\n\n");
        assert_eq!(events, vec!["{\"a\":1}", "[DONE]"]);
    }

    #[test]
    fn sse_parser_handles_multiline_data_and_finish() {
        let mut p = SseParser::default();
        let events = p.push_str("data: line1\ndata: line2\n\ndata: tail");
        assert_eq!(events, vec!["line1\nline2"]);
        assert_eq!(p.finish(), vec!["tail"]);
    }
}
