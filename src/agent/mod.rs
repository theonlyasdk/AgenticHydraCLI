pub mod git_commit;
pub mod llm;
pub mod mcp;
pub mod memory;
pub mod message;
pub mod prompt;
pub mod rate_limits;
pub mod snapshots;
pub mod tools;

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::agent::llm::{build_http_client, stream_chat, ProviderRuntime, StreamDelta, StreamError};
use crate::agent::message::{
    estimate_tokens_from_chars, ChatMessage, ToolCall, ToolStatus, Usage,
};
use crate::agent::rate_limits::{acquire as pace_acquire, note_rate_limited};
use crate::agent::tools::{
    execute_tool, format_args_preview, is_dangerous_command, is_mutating_tool, tool_specs,
};
use crate::config::PermissionMode;
use crate::events::{AgentEvent, AppEvent, PermissionDecision, PermissionRequest};

const MAX_AGENT_STEPS: usize = 24;

pub struct AgentTurnParams {
    pub _turn_id: u64,
    pub runtime: ProviderRuntime,
    pub cwd: PathBuf,
    pub mode: PermissionMode,
    pub history: Vec<ChatMessage>,
    pub session_allowed_tools: HashSet<String>,
    pub cancel: CancellationToken,
}

pub fn spawn_agent_turn(params: AgentTurnParams, app_tx: mpsc::UnboundedSender<AppEvent>) {
    tokio::spawn(async move {
        let client = build_http_client();
        let specs = tool_specs();
        let turn_id = params._turn_id;
        let _ = turn_id;
        let cancel = params.cancel.clone();
        let mut messages = params.history;
        let mut allowed_tools = params.session_allowed_tools;

        let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnStarted));

        for _step in 0..MAX_AGENT_STEPS {
            if cancel.is_cancelled() {
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnFinished {
                    cancelled: true,
                    history: messages,
                    allowed_tools,
                }));
                return;
            }

            let mut assistant_text = String::new();
            let mut thinking_text = String::new();
            let mut tool_calls: Vec<ToolCall> = Vec::new();
            let mut step_usage = Usage::default();
            let mut attempts: u32 = 0;
            let mut waited_for_limit = false;

            let stream_res: Result<(), String> = loop {
                attempts += 1;
                if params.runtime.rate_limit.prevent
                    && !pace_acquire(
                        &params.runtime.provider_id,
                        params.runtime.rate_limit.rpm,
                        &cancel,
                    )
                    .await
                {
                    break Ok(());
                }

                let (delta_tx, mut delta_rx) = mpsc::unbounded_channel();
                let runtime_clone = params.runtime.clone();
                let msgs_clone = messages.clone();
                let specs_clone = specs.clone();
                let client_clone = client.clone();
                let cancel_clone = cancel.clone();

                let stream_task = tokio::spawn(async move {
                    stream_chat(
                        &client_clone,
                        &runtime_clone,
                        &msgs_clone,
                        &specs_clone,
                        delta_tx,
                        cancel_clone,
                    )
                    .await
                });

                assistant_text.clear();
                thinking_text.clear();
                tool_calls.clear();
                step_usage = Usage::default();
                let mut thinking_started: Option<Instant> = None;

                while let Some(delta) = delta_rx.recv().await {
                    match delta {
                        StreamDelta::Thinking(chunk) => {
                            if thinking_started.is_none() {
                                thinking_started = Some(Instant::now());
                            }
                            thinking_text.push_str(&chunk);
                            if params.runtime.thinking_enabled {
                                let _ = app_tx.send(AppEvent::Agent(AgentEvent::ThinkingDelta {
                                    text: chunk,
                                }));
                            }
                        }
                        StreamDelta::Text(chunk) => {
                            if let Some(started) = thinking_started.take() {
                                let est_tokens = estimate_tokens_from_chars(thinking_text.len());
                                if params.runtime.thinking_enabled {
                                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::ThinkingDone {
                                        elapsed: started.elapsed(),
                                        tokens: est_tokens,
                                    }));
                                }
                            }
                            assistant_text.push_str(&chunk);
                            let _ = app_tx.send(AppEvent::Agent(AgentEvent::TextDelta { text: chunk }));
                        }
                        StreamDelta::ToolCallComplete(tc) => {
                            tool_calls.push(tc);
                        }
                        StreamDelta::Usage(u) => {
                            step_usage.add_assign(u);
                        }
                        StreamDelta::Done => {}
                    }
                }

                if let Some(started) = thinking_started.take() {
                    let est_tokens = estimate_tokens_from_chars(thinking_text.len());
                    if params.runtime.thinking_enabled {
                        let _ = app_tx.send(AppEvent::Agent(AgentEvent::ThinkingDone {
                            elapsed: started.elapsed(),
                            tokens: est_tokens,
                        }));
                    }
                }

                let attempt_res = stream_task
                    .await
                    .unwrap_or_else(|e| Err(StreamError::Other(format!("Stream task panicked: {e}"))));

                match attempt_res {
                    Ok(()) => {
                        if waited_for_limit {
                            let _ = app_tx.send(AppEvent::Agent(AgentEvent::RateLimitCleared));
                        }
                        break Ok(());
                    }
                    Err(StreamError::RateLimited { message, retry_after_ms }) => {
                        note_rate_limited(&params.runtime.provider_id, retry_after_ms);
                        if !params.runtime.rate_limit.resume
                            || attempts > params.runtime.rate_limit.max_retries
                        {
                            break Err(format!(
                                "{message} (retries exhausted after {} attempts)",
                                attempts.saturating_sub(1)
                            ));
                        }
                        waited_for_limit = true;
                        let _ = app_tx.send(AppEvent::Agent(AgentEvent::RateLimitWait {
                            wait_ms: retry_after_ms,
                        }));
                        // When prevention pacing is off, sleep explicitly here; otherwise acquire() enforces blocked_until.
                        if !params.runtime.rate_limit.prevent {
                            tokio::select! {
                                _ = cancel.cancelled() => break Ok(()),
                                _ = tokio::time::sleep(std::time::Duration::from_millis(retry_after_ms)) => {}
                            }
                        }
                    }
                    Err(StreamError::Other(msg)) => break Err(msg),
                }
            };

            if cancel.is_cancelled() {
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnFinished {
                    cancelled: true,
                    history: messages,
                    allowed_tools,
                }));
                return;
            }

            if let Err(err) = stream_res {
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnError {
                    message: err,
                    history: messages,
                    allowed_tools,
                }));
                return;
            }

            if !step_usage.is_zero() {
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::UsageUpdate { usage: step_usage }));
            } else if !assistant_text.is_empty() || !thinking_text.is_empty() {
                let est_out = estimate_tokens_from_chars(assistant_text.len());
                let est_think = estimate_tokens_from_chars(thinking_text.len());
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::UsageUpdate {
                    usage: Usage {
                        input_tokens: 0,
                        output_tokens: est_out,
                        thinking_tokens: est_think,
                    },
                }));
            }

            messages.push(ChatMessage::assistant(assistant_text, tool_calls.clone()));

            if tool_calls.is_empty() {
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnFinished {
                    cancelled: false,
                    history: messages,
                    allowed_tools,
                }));
                return;
            }

            for tc in tool_calls {
                if cancel.is_cancelled() {
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnFinished {
                        cancelled: true,
                        history: messages,
                        allowed_tools,
                    }));
                    return;
                }

                let preview = format_args_preview(&tc.name, &tc.arguments, &params.cwd, 72);
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::ToolStarted {
                    call_id: tc.id.clone(),
                    tool_name: tc.name.clone(),
                    args_preview: preview.clone(),
                    args_raw: tc.arguments.clone(),
                }));

                // Permission check
                let mutating = is_mutating_tool(&tc.name);
                let needs_prompt = match params.mode {
                    PermissionMode::Turbo => false,
                    PermissionMode::Plan => false, // handled as denied below
                    PermissionMode::Auto => {
                        if tc.name == "Bash" {
                            let cmd = serde_json::from_str::<serde_json::Value>(&tc.arguments)
                                .ok()
                                .and_then(|v| v.get("command").and_then(|c| c.as_str()).map(String::from))
                                .unwrap_or_default();
                            is_dangerous_command(&cmd) && !allowed_tools.contains(&tc.name)
                        } else {
                            false
                        }
                    }
                    PermissionMode::Ask => mutating && !allowed_tools.contains(&tc.name),
                };

                if params.mode == PermissionMode::Plan && mutating {
                    let msg = format!("Blocked by plan mode (read-only): {} is disabled.", tc.name);
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::ToolFinished {
                        call_id: tc.id.clone(),
                        status: ToolStatus::Denied,
                        output: msg.clone(),
                        diff: None,
                        elapsed: std::time::Duration::ZERO,
                    }));
                    messages.push(ChatMessage::tool_result(tc.id, tc.name, msg));
                    continue;
                }

                if needs_prompt {
                    let (resp_tx, resp_rx) = oneshot::channel();
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::PermissionNeeded(
                        PermissionRequest {
                            tool_name: tc.name.clone(),
                            preview: preview.clone(),
                            respond_to: resp_tx,
                        },
                    )));

                    let decision = tokio::select! {
                        _ = cancel.cancelled() => PermissionDecision::Deny,
                        res = resp_rx => res.unwrap_or(PermissionDecision::Deny),
                    };

                    match decision {
                        PermissionDecision::AllowOnce => {}
                        PermissionDecision::AllowSession => {
                            allowed_tools.insert(tc.name.clone());
                        }
                        PermissionDecision::Deny => {
                            let msg = "Permission denied by user.".to_string();
                            let _ = app_tx.send(AppEvent::Agent(AgentEvent::ToolFinished {
                                call_id: tc.id.clone(),
                                status: ToolStatus::Denied,
                                output: msg.clone(),
                                diff: None,
                                elapsed: std::time::Duration::ZERO,
                            }));
                            messages.push(ChatMessage::tool_result(tc.id, tc.name, msg));
                            continue;
                        }
                    }
                }

                let start = Instant::now();
                let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
                let app_tx_lines = app_tx.clone();
                let call_id_lines = tc.id.clone();
                let forward_task = tokio::spawn(async move {
                    while let Some(line) = line_rx.recv().await {
                        let _ = app_tx_lines.send(AppEvent::Agent(AgentEvent::ToolOutputLine {
                            call_id: call_id_lines.clone(),
                            line,
                        }));
                    }
                });

                let (res, maybe_snap) =
                    execute_tool(&tc.name, &tc.arguments, &params.cwd, cancel.clone(), Some(line_tx))
                        .await;
                let _ = forward_task.await;
                if let Some(snap) = maybe_snap {
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::SnapshotCreated(snap)));
                }
                let elapsed = start.elapsed();
                let status = if res.success {
                    ToolStatus::Success
                } else {
                    ToolStatus::Error
                };

                let _ = app_tx.send(AppEvent::Agent(AgentEvent::ToolFinished {
                    call_id: tc.id.clone(),
                    status,
                    output: res.output.clone(),
                    diff: res.diff,
                    elapsed,
                }));

                messages.push(ChatMessage::tool_result(tc.id, tc.name, res.output));
            }
        }

        let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnFinished {
            cancelled: false,
            history: messages,
            allowed_tools,
        }));
    });
}

/// Fires a lightweight parallel side question (`/btw`) with NO tools and NO impact on main conversation history.
pub fn spawn_btw_query(
    runtime: ProviderRuntime,
    question: String,
    app_tx: mpsc::UnboundedSender<AppEvent>,
) {
    tokio::spawn(async move {
        let client = build_http_client();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let msgs = vec![
            ChatMessage::system(
                "You are answering a brief side question (/btw). Be concise (1-4 short sentences or a tiny snippet).",
            ),
            ChatMessage::user(question),
        ];

        let tx_ev = app_tx.clone();
        let forward = tokio::spawn(async move {
            while let Some(delta) = rx.recv().await {
                if let StreamDelta::Text(t) = delta {
                    let _ = tx_ev.send(AppEvent::Agent(AgentEvent::BtwDelta { text: t }));
                }
            }
        });

        if runtime.rate_limit.prevent {
            let _ = pace_acquire(&runtime.provider_id, runtime.rate_limit.rpm, &cancel).await;
        }
        let res = stream_chat(&client, &runtime, &msgs, &[], tx, cancel).await;
        let _ = forward.await;
        match res {
            Ok(()) => {
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::BtwDone));
            }
            Err(e) => {
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::BtwError {
                    message: e.to_string(),
                }));
            }
        }
    });
}
