use std::collections::BTreeMap;

use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::agent::llm::{ModelInfo, ProviderRuntime, SseParser, StreamDelta, StreamError, ToolSpec};
use crate::agent::message::{ChatMessage, Role, ToolCall, Usage};
use crate::agent::rate_limits::{note_response_headers, rate_limit_wait_ms};
use crate::config::providers::find_preset;
use crate::config::secrets::redact_secret;

const ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Default)]
struct PartialBlock {
    kind: String,
    id: String,
    name: String,
    input_json: String,
}

fn to_anthropic_payload(messages: &[ChatMessage]) -> (String, Vec<Value>) {
    let mut system_parts = Vec::new();
    let mut out = Vec::new();

    for msg in messages {
        match msg.role {
            Role::System => {
                if !msg.content.trim().is_empty() {
                    system_parts.push(msg.content.clone());
                }
            }
            Role::User => {
                if msg.images.is_empty() {
                    out.push(json!({
                        "role": "user",
                        "content": msg.content
                    }));
                } else {
                    let mut blocks: Vec<Value> = msg
                        .images
                        .iter()
                        .map(|img| {
                            json!({
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": img.mime_type,
                                    "data": img.base64_data
                                }
                            })
                        })
                        .collect();
                    blocks.push(json!({
                        "type": "text",
                        "text": msg.content
                    }));
                    out.push(json!({
                        "role": "user",
                        "content": blocks
                    }));
                }
            }
            Role::Assistant => {
                let mut blocks = Vec::new();
                if !msg.content.is_empty() {
                    blocks.push(json!({
                        "type": "text",
                        "text": msg.content
                    }));
                }
                for tc in &msg.tool_calls {
                    let parsed: Value =
                        serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": tc.id,
                        "name": tc.name,
                        "input": parsed
                    }));
                }
                if !blocks.is_empty() {
                    out.push(json!({
                        "role": "assistant",
                        "content": blocks
                    }));
                }
            }
            Role::Tool => {
                out.push(json!({
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": msg.tool_call_id.clone().unwrap_or_default(),
                        "content": msg.content
                    }]
                }));
            }
        }
    }

    (system_parts.join("\n\n"), out)
}

fn to_anthropic_tools(tools: &[ToolSpec]) -> Vec<Value> {
    tools
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "input_schema": t.parameters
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
    let key = runtime
        .api_key
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing Anthropic API key. Configure it via /providers.".to_string())?;

    let (system_prompt, anth_messages) = to_anthropic_payload(messages);
    let url = format!("{}/messages", runtime.base_url.trim_end_matches('/'));

    let mut body = json!({
        "model": runtime.model,
        "max_tokens": runtime.max_output_tokens,
        "messages": anth_messages,
        "stream": true,
    });

    if !system_prompt.is_empty() {
        body["system"] = Value::String(system_prompt);
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(to_anthropic_tools(tools));
    }

    let req = client
        .post(&url)
        .header("x-api-key", key)
        .header("anthropic-version", ANTHROPIC_VERSION)
        .json(&body);

    let resp = tokio::select! {
        _ = cancel.cancelled() => return Ok(()),
        r = req.send() => r.map_err(|e| redact_secret(&format!("Request failed: {e}"), Some(key)))?,
    };

    if !resp.status().is_success() {
        let status = resp.status();
        let retry_after_hdr = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let reset_hdr = resp
            .headers()
            .get("anthropic-ratelimit-requests-reset")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let text = resp.text().await.unwrap_or_default();
        let message = redact_secret(
            &format!("HTTP {status}: {}", text.chars().take(200).collect::<String>()),
            Some(key),
        );
        if status.as_u16() == 429 {
            let wait_ms = rate_limit_wait_ms(
                &runtime.provider_id,
                retry_after_hdr.as_deref(),
                reset_hdr.as_deref(),
                &text,
            );
            return Err(StreamError::RateLimited {
                message,
                retry_after_ms: wait_ms,
            });
        }
        return Err(StreamError::Other(message));
    }

    if runtime.rate_limit.prevent {
        let rem = resp
            .headers()
            .get("anthropic-ratelimit-requests-remaining")
            .and_then(|v| v.to_str().ok());
        let reset = resp
            .headers()
            .get("anthropic-ratelimit-requests-reset")
            .and_then(|v| v.to_str().ok());
        note_response_headers(&runtime.provider_id, rem, reset);
    }

    let mut byte_stream = resp.bytes_stream();
    let mut parser = SseParser::default();
    let mut blocks: BTreeMap<usize, PartialBlock> = BTreeMap::new();
    let mut usage = Usage::default();
    let mut utf8_buf: Vec<u8> = Vec::new();

    loop {
        let next_chunk = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            item = byte_stream.next() => item,
        };
        let Some(chunk_res) = next_chunk else {
            break;
        };
        let chunk = chunk_res
            .map_err(|e| redact_secret(&format!("Stream error: {e}"), Some(key)))?;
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
                utf8_buf = utf8_buf[valid_up_to..].to_vec();
                s
            }
        };

        for payload in parser.push_str(&text) {
            process_payload(&payload, &mut blocks, &mut usage, &tx)?;
        }
    }

    for payload in parser.finish() {
        process_payload(&payload, &mut blocks, &mut usage, &tx)?;
    }

    if !usage.is_zero() {
        let _ = tx.send(StreamDelta::Usage(usage));
    }
    let _ = tx.send(StreamDelta::Done);
    Ok(())
}

fn process_payload(
    payload: &str,
    blocks: &mut BTreeMap<usize, PartialBlock>,
    usage: &mut Usage,
    tx: &mpsc::UnboundedSender<StreamDelta>,
) -> Result<(), String> {
    let val: Value = match serde_json::from_str(payload.trim()) {
        Ok(v) => v,
        Err(_) => return Ok(()),
    };

    let event_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match event_type {
        "error" => {
            let msg = val
                .pointer("/error/message")
                .and_then(|v| v.as_str())
                .unwrap_or("Anthropic stream error");
            return Err(msg.to_string());
        }
        "message_start" => {
            if let Some(in_tok) = val
                .pointer("/message/usage/input_tokens")
                .and_then(|v| v.as_u64())
            {
                usage.input_tokens = in_tok;
            }
        }
        "message_delta" => {
            if let Some(out_tok) = val
                .pointer("/usage/output_tokens")
                .and_then(|v| v.as_u64())
            {
                usage.output_tokens = out_tok;
            }
        }
        "content_block_start" => {
            let idx = val.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(cb) = val.get("content_block") {
                let kind = cb.get("type").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let id = cb.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let name = cb.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                blocks.insert(
                    idx,
                    PartialBlock {
                        kind,
                        id,
                        name,
                        input_json: String::new(),
                    },
                );
            }
        }
        "content_block_delta" => {
            let idx = val.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(delta) = val.get("delta") {
                match delta.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                    "text_delta" => {
                        if let Some(t) = delta.get("text").and_then(|v| v.as_str()) {
                            let _ = tx.send(StreamDelta::Text(t.to_string()));
                        }
                    }
                    "thinking_delta" => {
                        if let Some(t) = delta.get("thinking").and_then(|v| v.as_str()) {
                            let _ = tx.send(StreamDelta::Thinking(t.to_string()));
                        }
                    }
                    "input_json_delta" => {
                        if let Some(pj) = delta.get("partial_json").and_then(|v| v.as_str()) {
                            if let Some(block) = blocks.get_mut(&idx) {
                                block.input_json.push_str(pj);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        "content_block_stop" => {
            let idx = val.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(block) = blocks.remove(&idx) {
                if block.kind == "tool_use" && !block.name.is_empty() {
                    let _ = tx.send(StreamDelta::ToolCallComplete(ToolCall {
                        id: if block.id.is_empty() {
                            format!("tool_{idx}")
                        } else {
                            block.id
                        },
                        name: block.name,
                        arguments: if block.input_json.trim().is_empty() {
                            "{}".to_string()
                        } else {
                            block.input_json
                        },
                    }));
                }
            }
        }
        _ => {}
    }

    Ok(())
}

pub async fn fetch_models(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<ModelInfo>, String> {
    let key = api_key.filter(|s| !s.is_empty());
    if let Some(k) = key {
        let url = format!("{}/models", base_url.trim_end_matches('/'));
        if let Ok(resp) = client
            .get(&url)
            .header("x-api-key", k)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<Value>().await {
                    if let Some(arr) = val.get("data").and_then(|d| d.as_array()) {
                        let list: Vec<ModelInfo> = arr
                            .iter()
                            .filter_map(|item| {
                                let id = item.get("id")?.as_str()?.to_string();
                                let label = item
                                    .get("display_name")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string());
                                Some(ModelInfo { id, label })
                            })
                            .collect();
                        if !list.is_empty() {
                            return Ok(list);
                        }
                    }
                }
            }
        }
    }

    let fallback = find_preset("anthropic")
        .map(|p| {
            p.fallback_models
                .iter()
                .map(|id| ModelInfo {
                    id: (*id).to_string(),
                    label: None,
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(fallback)
}

pub async fn ping(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
    model: &str,
) -> Result<(), String> {
    let key = api_key
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "API key is required for Anthropic.".to_string())?;
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .header("x-api-key", key)
        .header("anthropic-version", ANTHROPIC_VERSION)
        .send()
        .await
        .map_err(|e| redact_secret(&format!("Connection failed: {e}"), Some(key)))?;
    if resp.status().is_success() {
        return Ok(());
    }
    let _ = model;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    Err(redact_secret(
        &format!("HTTP {status}: {}", body.chars().take(160).collect::<String>()),
        Some(key),
    ))
}
