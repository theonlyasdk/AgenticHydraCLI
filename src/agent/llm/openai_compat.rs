use std::collections::BTreeMap;

use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::agent::llm::{
    format_http_error, format_reqwest_error, ModelInfo, ProviderRuntime, SseParser, StreamDelta,
    StreamError, ToolSpec, STREAM_IDLE_TIMEOUT,
};
use crate::agent::message::{ChatMessage, Role, ToolCall, Usage};
use crate::agent::rate_limits::{note_response_headers, rate_limit_wait_ms, retry_hint_from_body_ms};

#[derive(Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

fn to_openai_messages(messages: &[ChatMessage]) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len());
    for msg in messages {
        match msg.role {
            Role::System => out.push(json!({ "role": "system", "content": msg.content })),
            Role::User => {
                if msg.images.is_empty() {
                    out.push(json!({ "role": "user", "content": msg.content }));
                } else {
                    let mut parts = vec![json!({ "type": "text", "text": msg.content })];
                    for img in &msg.images {
                        let data_url = format!("data:{};base64,{}", img.mime_type, img.base64_data);
                        parts.push(json!({
                            "type": "image_url",
                            "image_url": { "url": data_url }
                        }));
                    }
                    out.push(json!({ "role": "user", "content": parts }));
                }
            }
            Role::Assistant => {
                if msg.tool_calls.is_empty() {
                    out.push(json!({ "role": "assistant", "content": msg.content }));
                } else {
                    let calls: Vec<Value> = msg
                        .tool_calls
                        .iter()
                        .map(|tc| {
                            json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": if tc.arguments.trim().is_empty() { "{}" } else { &tc.arguments }
                                }
                            })
                        })
                        .collect();
                    let content_val = if msg.content.is_empty() {
                        Value::Null
                    } else {
                        Value::String(msg.content.clone())
                    };
                    out.push(json!({
                        "role": "assistant",
                        "content": content_val,
                        "tool_calls": calls
                    }));
                }
            }
            Role::Tool => {
                out.push(json!({
                    "role": "tool",
                    "tool_call_id": msg.tool_call_id.clone().unwrap_or_default(),
                    "content": msg.content
                }));
            }
        }
    }
    out
}

fn to_openai_tools(tools: &[ToolSpec]) -> Vec<Value> {
    tools
        .iter()
        .map(|t| {
            json!({
                "type": "function",
                "function": {
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters
                }
            })
        })
        .collect()
}

pub async fn stream_chat(
    client: &reqwest::Client,
    runtime: &ProviderRuntime,
    messages: &[ChatMessage],
    tools: &[ToolSpec],
    tx: mpsc::UnboundedSender<StreamDelta>,
    cancel: CancellationToken,
) -> Result<(), StreamError> {
    let url = format!("{}/chat/completions", runtime.base_url.trim_end_matches('/'));
    let mut body = json!({
        "model": runtime.model,
        "messages": to_openai_messages(messages),
        "stream": true,
        "max_tokens": runtime.max_output_tokens,
    });

    if !tools.is_empty() {
        body["tools"] = Value::Array(to_openai_tools(tools));
        body["tool_choice"] = json!("auto");
    }

    // Attempt with stream_options for token usage; retry once without if rejected.
    let mut include_usage = true;
    let resp = loop {
        let mut req_body = body.clone();
        if include_usage {
            req_body["stream_options"] = json!({ "include_usage": true });
        }

        let mut req = client.post(&url).json(&req_body);
        if let Some(key) = runtime.api_key.as_deref().filter(|s| !s.is_empty()) {
            req = req.bearer_auth(key);
        }
        if runtime.provider_id == "openrouter" {
            req = req
                .header("HTTP-Referer", "https://github.com/theonlyasdk/AgenticHydraCLI")
                .header("X-Title", "AgenticHydraCLI");
        }

        let send_fut = req.send();
        let res = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            r = send_fut => r.map_err(|e| format_reqwest_error(&e, &format!("connecting to {}", runtime.provider_id), runtime.api_key.as_deref()))?,
        };

        if res.status().is_success() {
            if runtime.rate_limit.prevent {
                let remaining = res
                    .headers()
                    .get("x-ratelimit-remaining-requests")
                    .and_then(|v| v.to_str().ok());
                let reset = res
                    .headers()
                    .get("x-ratelimit-reset-requests")
                    .and_then(|v| v.to_str().ok());
                note_response_headers(&runtime.provider_id, remaining, reset);
            }
            break res;
        }

        let status = res.status();
        let retry_after_hdr = res
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let reset_hdr = res
            .headers()
            .get("x-ratelimit-reset-requests")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let err_text = res.text().await.unwrap_or_default();
        if include_usage
            && (status.as_u16() == 400 || status.as_u16() == 422)
            && err_text.to_lowercase().contains("stream_options")
        {
            include_usage = false;
            continue;
        }

        let snippet = extract_error_message(&err_text);
        let message = format_http_error(status, &snippet, runtime.api_key.as_deref());
        if status.as_u16() == 429 {
            let wait_ms = rate_limit_wait_ms(
                &runtime.provider_id,
                retry_after_hdr.as_deref(),
                reset_hdr.as_deref(),
                &err_text,
            );
            return Err(StreamError::RateLimited {
                message,
                retry_after_ms: wait_ms,
            });
        }
        return Err(StreamError::Other(message));
    };

    let mut byte_stream = resp.bytes_stream();
    let mut parser = SseParser::default();
    let mut partial_tools: BTreeMap<usize, PartialToolCall> = BTreeMap::new();
    let mut utf8_buf: Vec<u8> = Vec::new();
    let mut saw_stream_end = false;
    let mut saw_any_content = false;

    loop {
        let next_chunk = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            res = tokio::time::timeout(STREAM_IDLE_TIMEOUT, byte_stream.next()) => {
                match res {
                    Ok(item) => item,
                    Err(_) => {
                        return Err(StreamError::Other(format!(
                            "Connection stalled: no data received from {} for {}s. Your internet may have disconnected or the server stopped responding. Partial output was kept.",
                            runtime.provider_id,
                            STREAM_IDLE_TIMEOUT.as_secs()
                        )));
                    }
                }
            }
        };

        let Some(chunk_res) = next_chunk else {
            break;
        };
        let chunk = chunk_res.map_err(|e| {
            format_reqwest_error(
                &e,
                &format!("streaming response from {}", runtime.provider_id),
                runtime.api_key.as_deref(),
            )
        })?;
        utf8_buf.extend_from_slice(&chunk);

        let text = match std::str::from_utf8(&utf8_buf) {
            Ok(valid) => {
                let s = valid.to_string();
                utf8_buf.clear();
                s
            }
            Err(e) => {
                let valid_up_to = e.valid_up_to();
                let s = String::from_utf8_lossy(&utf8_buf[..valid_up_to]).to_string();
                let remainder = utf8_buf[valid_up_to..].to_vec();
                utf8_buf = remainder;
                s
            }
        };

        for payload in parser.push_str(&text) {
            let (ended, had_content) =
                process_sse_payload_ex(&payload, &runtime.provider_id, &mut partial_tools, &tx)?;
            saw_stream_end |= ended;
            saw_any_content |= had_content;
        }
    }

    for payload in parser.finish() {
        let (ended, had_content) =
            process_sse_payload_ex(&payload, &runtime.provider_id, &mut partial_tools, &tx)?;
        saw_stream_end |= ended;
        saw_any_content |= had_content;
    }

    if !saw_stream_end && (!utf8_buf.is_empty() || saw_any_content || !partial_tools.is_empty()) {
        return Err(StreamError::Other(format!(
            "Stream interrupted: connection to {} closed before the response finished (network drop or server reset). Partial output was kept.",
            runtime.provider_id
        )));
    }
    if !saw_stream_end && !saw_any_content && partial_tools.is_empty() {
        return Err(StreamError::Other(format!(
            "Empty response from {}: connection closed without sending any data (check your network, API key, or model availability).",
            runtime.provider_id
        )));
    }

    for (_, pt) in partial_tools {
        if !pt.name.is_empty() {
            let _ = tx.send(StreamDelta::ToolCallComplete(ToolCall {
                id: if pt.id.is_empty() {
                    format!("call_{}", pt.name)
                } else {
                    pt.id
                },
                name: pt.name,
                arguments: if pt.arguments.trim().is_empty() {
                    "{}".to_string()
                } else {
                    pt.arguments
                },
            }));
        }
    }

    let _ = tx.send(StreamDelta::Done);
    Ok(())
}

#[cfg(test)]
fn process_sse_payload(
    payload: &str,
    provider_id: &str,
    partial_tools: &mut BTreeMap<usize, PartialToolCall>,
    tx: &mpsc::UnboundedSender<StreamDelta>,
) -> Result<(), StreamError> {
    process_sse_payload_ex(payload, provider_id, partial_tools, tx).map(|_| ())
}

/// Returns `(saw_end_marker, emitted_content_or_tool)`.
fn process_sse_payload_ex(
    payload: &str,
    provider_id: &str,
    partial_tools: &mut BTreeMap<usize, PartialToolCall>,
    tx: &mpsc::UnboundedSender<StreamDelta>,
) -> Result<(bool, bool), StreamError> {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return Ok((false, false));
    }
    if trimmed == "[DONE]" {
        return Ok((true, false));
    }

    let val: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(_) => return Ok((false, false)),
    };

    if let Some(err) = val.get("error") {
        let msg = err
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("Unknown provider error");
        let lower = msg.to_lowercase();
        if lower.contains("rate limit") || lower.contains("429") || lower.contains("too many requests") {
            let wait_ms = retry_hint_from_body_ms(&err.to_string())
                .unwrap_or_else(|| crate::agent::rate_limits::default_rate_limit_wait_ms(provider_id));
            return Err(StreamError::RateLimited {
                message: msg.to_string(),
                retry_after_ms: wait_ms,
            });
        }
        return Err(StreamError::Other(msg.to_string()));
    }

    if let Some(usage) = val.get("usage").filter(|u| !u.is_null()) {
        let raw_input_tokens = usage
            .get("prompt_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let output_tokens = usage
            .get("completion_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let thinking_tokens = usage
            .pointer("/completion_tokens_details/reasoning_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let cache_read_tokens = usage
            .pointer("/prompt_tokens_details/cached_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        // OpenAI-compatible APIs include `cached_tokens` inside `prompt_tokens`.
        // Store uncached tokens in `input_tokens` so `total_tokens()` and `cache_hit_pct()`
        // match Anthropic's semantics and never double-count cached reads.
        let input_tokens = raw_input_tokens.saturating_sub(cache_read_tokens);
        if input_tokens > 0 || output_tokens > 0 || thinking_tokens > 0 || cache_read_tokens > 0 {
            let _ = tx.send(StreamDelta::Usage(Usage {
                input_tokens,
                output_tokens,
                thinking_tokens,
                cache_read_tokens,
                cache_creation_tokens: 0,
            }));
        }
    }

    let Some(choices) = val.get("choices").and_then(|c| c.as_array()) else {
        return Ok((false, false));
    };

    let mut saw_end = false;
    let mut saw_content = false;

    for choice in choices {
        if choice
            .get("finish_reason")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .is_some()
        {
            saw_end = true;
        }
        let Some(delta) = choice.get("delta") else {
            continue;
        };

        if let Some(reasoning) = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(|v| v.as_str())
        {
            if !reasoning.is_empty() {
                saw_content = true;
                let _ = tx.send(StreamDelta::Thinking(reasoning.to_string()));
            }
        }

        if let Some(content) = delta.get("content").and_then(|v| v.as_str()) {
            if !content.is_empty() {
                saw_content = true;
                let _ = tx.send(StreamDelta::Text(content.to_string()));
            }
        }

        if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
            for tc in tcs {
                saw_content = true;
                let idx = tc.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let entry = partial_tools.entry(idx).or_default();
                if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                    if !id.is_empty() {
                        entry.id = id.to_string();
                    }
                }
                if let Some(func) = tc.get("function") {
                    if let Some(name) = func.get("name").and_then(|v| v.as_str()) {
                        entry.name.push_str(name);
                    }
                    if let Some(args) = func.get("arguments").and_then(|v| v.as_str()) {
                        entry.arguments.push_str(args);
                    }
                }
            }
        }
    }

    Ok((saw_end, saw_content))
}

pub async fn fetch_models(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<ModelInfo>, String> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let mut req = client.get(&url);
    if let Some(key) = api_key.filter(|s| !s.is_empty()) {
        req = req.bearer_auth(key);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format_reqwest_error(&e, "fetching model list", api_key))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format_http_error(status, &extract_error_message(&body), api_key));
    }

    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid /models JSON: {e}"))?;

    let is_google_openai = url.contains("generativelanguage.googleapis.com");
    let mut models = Vec::new();
    if let Some(arr) = val.get("data").and_then(|d| d.as_array()) {
        for item in arr {
            if let Some(raw_id) = item.get("id").and_then(|v| v.as_str()) {
                let id = if is_google_openai {
                    raw_id.strip_prefix("models/").unwrap_or(raw_id)
                } else {
                    raw_id
                };
                let label = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                models.push(ModelInfo {
                    id: id.to_string(),
                    label,
                });
            }
        }
    }

    models.sort_by(|a, b| a.id.cmp(&b.id));
    models.dedup_by(|a, b| a.id == b.id);
    Ok(models)
}

fn extract_error_message(body: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        if let Some(msg) = val.pointer("/error/message").and_then(|v| v.as_str()) {
            return msg.to_string();
        }
        if let Some(msg) = val.get("detail").and_then(|v| v.as_str()) {
            return msg.to_string();
        }
        if let Some(msg) = val.get("message").and_then(|v| v.as_str()) {
            return msg.to_string();
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        "Empty error response".to_string()
    } else if trimmed.len() > 180 {
        format!("{}…", &trimmed[..180])
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assembles_chunked_tool_calls_and_reasoning() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut partial = BTreeMap::new();

        process_sse_payload(
            r#"{"choices":[{"delta":{"reasoning_content":"Step 1. "}}]}"#,
            "nvidia_nim",
            &mut partial,
            &tx,
        )
        .unwrap();
        process_sse_payload(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"Read","arguments":"{\"path\":"}}]}}]}"#,
            "nvidia_nim",
            &mut partial,
            &tx,
        )
        .unwrap();
        process_sse_payload(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"src/main.rs\"}"}}]}}]}"#,
            "nvidia_nim",
            &mut partial,
            &tx,
        )
        .unwrap();

        assert!(matches!(rx.try_recv().unwrap(), StreamDelta::Thinking(s) if s == "Step 1. "));
        assert_eq!(partial[&0].id, "c1");
        assert_eq!(partial[&0].name, "Read");
        assert_eq!(partial[&0].arguments, r#"{"path":"src/main.rs"}"#);
    }

    #[test]
    fn openai_cached_tokens_are_not_double_counted() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut partial = BTreeMap::new();
        process_sse_payload(
            r#"{"usage":{"prompt_tokens":1000,"completion_tokens":50,"prompt_tokens_details":{"cached_tokens":800}},"choices":[]}"#,
            "openai",
            &mut partial,
            &tx,
        )
        .unwrap();
        match rx.try_recv().unwrap() {
            StreamDelta::Usage(u) => {
                assert_eq!(u.input_tokens, 200);
                assert_eq!(u.cache_read_tokens, 800);
                assert_eq!(u.output_tokens, 50);
                assert_eq!(u.cache_hit_pct(), Some(80));
                assert_eq!(u.total_tokens(), 1050);
            }
            other => panic!("expected Usage delta, got {other:?}"),
        }
    }
}
