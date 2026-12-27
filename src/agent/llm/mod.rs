pub mod anthropic;
pub mod openai_compat;

use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::agent::message::{ChatMessage, ToolCall, Usage};
use crate::agent::rate_limits::RateLimitPolicy;
use crate::config::providers::ApiStyle;
use crate::config::secrets::redact_secret;

/// Maximum silence allowed between consecutive streaming chunks before treating the connection as stalled.
pub const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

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
    pub prompt_cache_enabled: bool,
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
        .tcp_keepalive(Duration::from_secs(20))
        .timeout(Duration::from_secs(180))
        .user_agent(concat!("AgenticHydraCLI/", env!("CARGO_PKG_VERSION")))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// Flatten an error and its full source chain into a lowercase diagnostic string.
fn error_chain_lowercase(err: &(dyn std::error::Error + 'static)) -> String {
    let mut parts = vec![err.to_string().to_lowercase()];
    let mut cur = err.source();
    while let Some(src) = cur {
        parts.push(src.to_string().to_lowercase());
        cur = src.source();
    }
    parts.join(" | ")
}

/// Classify a `reqwest::Error` into a clear, actionable message with secrets redacted.
pub fn format_reqwest_error(err: &reqwest::Error, context: &str, api_key: Option<&str>) -> String {
    let chain = error_chain_lowercase(err);
    let summary = classify_network_error(
        &chain,
        err.is_timeout(),
        err.is_connect(),
        err.is_body() || err.is_decode(),
        context,
    );
    let detail = redact_secret(&err.to_string(), api_key);
    format!("{summary} ({detail})")
}

/// Pure classifier separated for easy unit testing.
fn classify_network_error(
    chain_lower: &str,
    is_timeout: bool,
    is_connect: bool,
    is_body_or_decode: bool,
    context: &str,
) -> String {
    if chain_lower.contains("dns error")
        || chain_lower.contains("no such host")
        || chain_lower.contains("failed to lookup address")
        || chain_lower.contains("name or service not known")
        || chain_lower.contains("temporary failure in name resolution")
        || chain_lower.contains("os error 11001")
    {
        return format!(
            "No internet connection or DNS lookup failed while {context}. Check your network connection and provider URL."
        );
    }
    if chain_lower.contains("network is unreachable")
        || chain_lower.contains("no route to host")
        || chain_lower.contains("os error 10051")
        || chain_lower.contains("os error 10065")
        || chain_lower.contains("host is unreachable")
    {
        return format!(
            "Network unreachable while {context}. Your PC appears to be offline."
        );
    }
    if chain_lower.contains("connection refused")
        || chain_lower.contains("actively refused")
        || chain_lower.contains("os error 10061")
    {
        return format!(
            "Connection refused while {context}. Verify the server or local model endpoint is running."
        );
    }
    if chain_lower.contains("connection reset")
        || chain_lower.contains("forcibly closed")
        || chain_lower.contains("connection aborted")
        || chain_lower.contains("broken pipe")
        || chain_lower.contains("unexpected eof")
        || chain_lower.contains("incomplete message")
        || chain_lower.contains("early eof")
        || chain_lower.contains("os error 10054")
        || chain_lower.contains("os error 10053")
        || chain_lower.contains("connection closed before message completed")
    {
        return format!(
            "Connection dropped while {context} — your internet disconnected or the server reset the connection. Partial output (if any) was kept."
        );
    }
    if chain_lower.contains("tls")
        || chain_lower.contains("ssl")
        || chain_lower.contains("certificate")
        || chain_lower.contains("handshake")
    {
        return format!(
            "TLS/SSL error while {context}. Check your system clock, proxy/VPN, or firewall."
        );
    }
    if is_timeout || chain_lower.contains("timed out") || chain_lower.contains("timeout") {
        return format!(
            "Connection timed out while {context}. Your network may be offline, unstable, or the provider is slow to respond."
        );
    }
    if is_connect {
        return format!(
            "Could not connect while {context}. Check your internet connection and base URL."
        );
    }
    if is_body_or_decode {
        return format!(
            "Failed reading response stream while {context} — the connection may have dropped mid-response."
        );
    }
    format!("Network error while {context}")
}

/// Format an HTTP error with a human-readable hint for common status codes.
pub fn format_http_error(
    status: reqwest::StatusCode,
    snippet: &str,
    api_key: Option<&str>,
) -> String {
    let hint = match status.as_u16() {
        401 => "Invalid or missing API key — check /providers",
        403 => "Access denied — check API key permissions or model access",
        404 => "Endpoint or model not found — verify base URL and model name",
        408 => "Request timed out at the provider",
        429 => "Rate limit exceeded",
        500 => "Provider internal server error — retry shortly",
        502 => "Bad gateway — provider upstream is unreachable",
        503 => "Provider service temporarily unavailable or overloaded",
        504 => "Gateway timeout — provider took too long to respond",
        _ => "",
    };
    let clean_snippet = snippet.trim();
    let msg = match (hint.is_empty(), clean_snippet.is_empty()) {
        (true, true) => format!("HTTP {status}"),
        (true, false) => format!("HTTP {status}: {clean_snippet}"),
        (false, true) => format!("HTTP {status}: {hint}"),
        (false, false) => format!("HTTP {status} ({hint}): {clean_snippet}"),
    };
    redact_secret(&msg, api_key)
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

/// Sends a minimal live prompt to a single model and requires sensible non-empty
/// text output within `timeout`. Distinguishes rate limits (`RateLimited`) from
/// genuinely broken or unhelpful models (`Failed`).
pub async fn probe_model_reply(
    client: &reqwest::Client,
    runtime: &ProviderRuntime,
    timeout: Duration,
    cancel: CancellationToken,
) -> crate::events::ModelProbeResult {
    use crate::events::ModelProbeResult;

    let start = std::time::Instant::now();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let msgs = vec![ChatMessage::user("Reply with just OK.")];

    let mut probe_rt = runtime.clone();
    probe_rt.max_output_tokens = 128;
    probe_rt.thinking_enabled = false;
    probe_rt.prompt_cache_enabled = false;
    probe_rt.rate_limit.prevent = false;
    probe_rt.rate_limit.resume = false;

    let drain = tokio::spawn(async move {
        let mut reply_text = String::new();
        let mut saw_thinking = false;
        while let Some(d) = rx.recv().await {
            match d {
                StreamDelta::Text(t) => reply_text.push_str(&t),
                StreamDelta::Thinking(t) if !t.trim().is_empty() => saw_thinking = true,
                _ => {}
            }
        }
        (reply_text, saw_thinking)
    });

    let run = tokio::select! {
        _ = cancel.cancelled() => return ModelProbeResult::RateLimited("cancelled".into()),
        res = tokio::time::timeout(timeout, stream_chat(client, &probe_rt, &msgs, &[], tx, cancel.clone())) => res,
    };

    match run {
        Ok(Ok(())) => {
            let (reply_text, saw_thinking) = drain.await.unwrap_or_default();
            match classify_probe_reply(&reply_text, saw_thinking) {
                Ok(()) => ModelProbeResult::Ok(start.elapsed()),
                Err(reason) => ModelProbeResult::Failed(reason),
            }
        }
        Ok(Err(StreamError::RateLimited { message, .. })) => {
            drain.abort();
            ModelProbeResult::RateLimited(short_probe_err(&message))
        }
        Ok(Err(StreamError::Other(msg))) => {
            drain.abort();
            ModelProbeResult::Failed(short_probe_err(&msg))
        }
        Err(_) => {
            drain.abort();
            ModelProbeResult::Failed(format!("timeout {}s", timeout.as_secs()))
        }
    }
}

fn classify_probe_reply(text: &str, saw_thinking: bool) -> Result<(), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return if saw_thinking {
            Err("thinking only".into())
        } else {
            Err("empty reply".into())
        };
    }

    let mut total = 0usize;
    let mut bad = 0usize;
    let mut alnum = 0usize;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            continue;
        }
        total += 1;
        if ch == '\u{FFFD}' || ch.is_control() {
            bad += 1;
        } else if ch.is_alphanumeric() {
            alnum += 1;
        }
    }
    if total == 0 {
        return Err("empty reply".into());
    }
    if bad * 5 > total {
        return Err("garbled output".into());
    }
    if alnum == 0 {
        return Err("nonsense output".into());
    }
    Ok(())
}

fn short_probe_err(msg: &str) -> String {
    if msg.contains("404") {
        "404 not found".into()
    } else if msg.contains("403") {
        "403 denied".into()
    } else if msg.contains("401") {
        "401 auth".into()
    } else if msg.contains("429") {
        "429 rate-limit".into()
    } else if msg.contains("400") || msg.contains("422") {
        "400 unsupported".into()
    } else if msg.contains("500") || msg.contains("502") || msg.contains("503") || msg.contains("504") {
        "5xx error".into()
    } else {
        let one_line = msg.lines().next().unwrap_or("error").trim();
        one_line.chars().take(24).collect()
    }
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

    #[test]
    fn classifies_disconnect_and_network_errors_clearly() {
        let dns = classify_network_error("failed to lookup address information: no such host", false, true, false, "connecting to NVIDIA NIM");
        assert!(dns.contains("DNS lookup failed"));
        assert!(dns.contains("connecting to NVIDIA NIM"));

        let offline = classify_network_error("os error 10051: network is unreachable", false, true, false, "streaming");
        assert!(offline.contains("offline"));

        let reset = classify_network_error("connection reset by peer (os error 10054)", false, false, true, "streaming from NVIDIA NIM");
        assert!(reset.contains("Connection dropped"));

        let refused = classify_network_error("os error 10061: actively refused", false, true, false, "connecting to Local");
        assert!(refused.contains("Connection refused"));

        let timeout = classify_network_error("operation timed out", true, false, false, "waiting for response");
        assert!(timeout.contains("timed out"));

        let tls = classify_network_error("invalid peer certificate", false, false, false, "connecting");
        assert!(tls.contains("TLS/SSL"));
    }

    #[test]
    fn formats_http_error_with_actionable_hints() {
        let e401 = format_http_error(reqwest::StatusCode::UNAUTHORIZED, "bad key sk-secret123", Some("sk-secret123"));
        assert!(e401.contains("Invalid or missing API key"));
        assert!(!e401.contains("sk-secret123"));

        let e503 = format_http_error(reqwest::StatusCode::SERVICE_UNAVAILABLE, "", None);
        assert!(e503.contains("temporarily unavailable"));
    }

    #[test]
    fn validates_sensible_model_probe_replies() {
        assert!(classify_probe_reply("OK", false).is_ok());
        assert!(classify_probe_reply("Sure, OK!", true).is_ok());
        assert_eq!(classify_probe_reply("", false).unwrap_err(), "empty reply");
        assert_eq!(classify_probe_reply("   ", true).unwrap_err(), "thinking only");
        assert_eq!(classify_probe_reply("...!!!", false).unwrap_err(), "nonsense output");
        assert_eq!(
            classify_probe_reply("\u{FFFD}\u{FFFD}\u{FFFD}a", false).unwrap_err(),
            "garbled output"
        );
    }
}
