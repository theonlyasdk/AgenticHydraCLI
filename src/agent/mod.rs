pub mod compact;
pub mod git_commit;
pub mod hooks;
pub mod llm;
pub mod mcp;
pub mod memory;
pub mod message;
pub mod prompt;
pub mod rate_limits;
pub mod scrub;
pub mod snapshots;
pub mod tools;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::agent::compact::{compact_history, should_auto_compact, DEFAULT_KEEP_TAIL};
use crate::agent::hooks::{
    run_post_tool_hooks, run_pre_tool_hooks, spawn_turn_complete_hooks, HooksConfig,
};
use crate::agent::llm::{build_http_client, stream_chat, ProviderRuntime, StreamDelta, StreamError, ToolSpec};
use crate::agent::mcp::{McpServerConfig, McpToolInfo};
use crate::agent::message::{
    estimate_context_tokens, estimate_tokens_from_chars, ChatMessage, ToolCall, ToolStatus, Usage,
};
use crate::agent::rate_limits::{acquire as pace_acquire, note_rate_limited};
use crate::agent::scrub::scrub_secrets;
use crate::agent::tools::{
    all_tool_specs, execute_tool, format_args_preview, is_dangerous_command, is_mutating_tool,
    read_only_tool_specs, ToolExecutionOutput,
};
use crate::config::project::ProjectSettings;
use crate::config::PermissionMode;
use crate::events::{AgentEvent, AppEvent, PermissionDecision, PermissionRequest};

pub const MAX_AGENT_STEPS: usize = 24;
const MAX_SUBAGENT_STEPS: usize = 8;

pub struct AgentTurnParams {
    pub _turn_id: u64,
    pub runtime: ProviderRuntime,
    pub fast_model: Option<String>,
    pub cwd: PathBuf,
    pub mode: PermissionMode,
    pub history: Vec<ChatMessage>,
    pub session_allowed_tools: HashSet<String>,
    pub cancel: CancellationToken,
    pub mcp_servers: Vec<McpServerConfig>,
    pub mcp_tools: Vec<McpToolInfo>,
    pub hooks: HooksConfig,
    pub project_settings: Option<ProjectSettings>,
    pub project_trusted: bool,
    pub scrub_secrets: bool,
    pub auto_compact: bool,
    pub auto_compact_threshold: u8,
    pub context_window: u64,
    pub max_steps: usize,
}

impl Default for AgentTurnParams {
    fn default() -> Self {
        Self {
            _turn_id: 0,
            runtime: ProviderRuntime {
                provider_id: "nvidia_nim".into(),
                api_style: crate::config::providers::ApiStyle::OpenAiCompat,
                base_url: String::new(),
                api_key: None,
                model: String::new(),
                max_output_tokens: 4096,
                thinking_enabled: false,
                rate_limit: crate::agent::rate_limits::RateLimitPolicy::for_provider("nvidia_nim", true, true, 0),
            },
            fast_model: None,
            cwd: PathBuf::from("."),
            mode: PermissionMode::Ask,
            history: Vec::new(),
            session_allowed_tools: HashSet::new(),
            cancel: CancellationToken::new(),
            mcp_servers: Vec::new(),
            mcp_tools: Vec::new(),
            hooks: HooksConfig::default(),
            project_settings: None,
            project_trusted: false,
            scrub_secrets: true,
            auto_compact: true,
            auto_compact_threshold: 80,
            context_window: 128_000,
            max_steps: MAX_AGENT_STEPS,
        }
    }
}

pub fn spawn_agent_turn(params: AgentTurnParams, app_tx: mpsc::UnboundedSender<AppEvent>) {
    tokio::spawn(async move {
        let client = build_http_client();
        let specs = all_tool_specs(&params.mcp_tools);
        let cancel = params.cancel.clone();
        let mut messages = params.history;
        let mut allowed_tools = params.session_allowed_tools;
        let max_steps = params.max_steps.clamp(1, 64);

        let mut effective_hooks = params.hooks.clone();
        if params.project_trusted {
            if let Some(ref proj) = params.project_settings {
                effective_hooks.merge_from(&proj.hooks);
            }
        }

        let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnStarted));

        for _step in 0..max_steps {
            if cancel.is_cancelled() {
                spawn_turn_complete_hooks(&effective_hooks, "cancelled", &params.cwd);
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnFinished {
                    cancelled: true,
                    history: messages,
                    allowed_tools,
                }));
                return;
            }

            // Automatic context compaction before crossing the configured threshold
            if params.auto_compact {
                let est = estimate_context_tokens(&messages);
                if should_auto_compact(est, params.context_window, params.auto_compact_threshold) {
                    let (compacted, before, after) = compact_history(&messages, DEFAULT_KEEP_TAIL);
                    if after < before {
                        messages = compacted;
                        let _ = app_tx.send(AppEvent::Agent(AgentEvent::Compacted {
                            before,
                            after,
                            auto: true,
                        }));
                    }
                }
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
                        if !params.runtime.rate_limit.prevent {
                            tokio::select! {
                                _ = cancel.cancelled() => break Ok(()),
                                _ = tokio::time::sleep(Duration::from_millis(retry_after_ms)) => {}
                            }
                        }
                    }
                    Err(StreamError::Other(msg)) => break Err(msg),
                }
            };

            if cancel.is_cancelled() {
                spawn_turn_complete_hooks(&effective_hooks, "cancelled", &params.cwd);
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnFinished {
                    cancelled: true,
                    history: messages,
                    allowed_tools,
                }));
                return;
            }

            if let Err(err) = stream_res {
                spawn_turn_complete_hooks(&effective_hooks, "error", &params.cwd);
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
                spawn_turn_complete_hooks(&effective_hooks, "ok", &params.cwd);
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnFinished {
                    cancelled: false,
                    history: messages,
                    allowed_tools,
                }));
                return;
            }

            for tc in tool_calls {
                if cancel.is_cancelled() {
                    spawn_turn_complete_hooks(&effective_hooks, "cancelled", &params.cwd);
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

                // 1. Project deny rules (.hydra/settings.toml)
                if let Some(ref proj) = params.project_settings {
                    if proj.is_tool_denied(&tc.name) {
                        let msg = format!("Blocked by project settings (.hydra/settings.toml): {} is denied.", tc.name);
                        let _ = app_tx.send(AppEvent::Agent(AgentEvent::ToolFinished {
                            call_id: tc.id.clone(),
                            status: ToolStatus::Denied,
                            output: msg.clone(),
                            diff: None,
                            elapsed: Duration::ZERO,
                        }));
                        messages.push(ChatMessage::tool_result(tc.id, tc.name, msg));
                        continue;
                    }
                    if tc.name == "Bash" {
                        let cmd = serde_json::from_str::<Value>(&tc.arguments)
                            .ok()
                            .and_then(|v| v.get("command").and_then(|c| c.as_str()).map(String::from))
                            .unwrap_or_default();
                        if let Some(pat) = proj.matching_denied_command(&cmd) {
                            let msg = format!("Blocked by project deny_commands rule matching \"{pat}\".");
                            let _ = app_tx.send(AppEvent::Agent(AgentEvent::ToolFinished {
                                call_id: tc.id.clone(),
                                status: ToolStatus::Denied,
                                output: msg.clone(),
                                diff: None,
                                elapsed: Duration::ZERO,
                            }));
                            messages.push(ChatMessage::tool_result(tc.id, tc.name, msg));
                            continue;
                        }
                    }
                }

                // 2. Plan mode read-only guard
                let mutating = is_mutating_tool(&tc.name);
                if params.mode == PermissionMode::Plan && mutating {
                    let msg = format!("Blocked by plan mode (read-only): {} is disabled.", tc.name);
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::ToolFinished {
                        call_id: tc.id.clone(),
                        status: ToolStatus::Denied,
                        output: msg.clone(),
                        diff: None,
                        elapsed: Duration::ZERO,
                    }));
                    messages.push(ChatMessage::tool_result(tc.id, tc.name, msg));
                    continue;
                }

                // 3. Permission check (honoring project allow_tools)
                let project_allowed = params
                    .project_settings
                    .as_ref()
                    .map(|p| p.is_tool_allowed(&tc.name))
                    .unwrap_or(false);
                let needs_prompt = match params.mode {
                    PermissionMode::Turbo | PermissionMode::Plan => false,
                    PermissionMode::Auto => {
                        if tc.name == "Bash" {
                            let cmd = serde_json::from_str::<Value>(&tc.arguments)
                                .ok()
                                .and_then(|v| v.get("command").and_then(|c| c.as_str()).map(String::from))
                                .unwrap_or_default();
                            is_dangerous_command(&cmd) && !allowed_tools.contains(&tc.name)
                        } else {
                            false
                        }
                    }
                    PermissionMode::Ask => {
                        mutating && !allowed_tools.contains(&tc.name) && !project_allowed
                    }
                };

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
                                elapsed: Duration::ZERO,
                            }));
                            messages.push(ChatMessage::tool_result(tc.id, tc.name, msg));
                            continue;
                        }
                    }
                }

                // 4. PreToolUse hooks
                if let Some(block_reason) =
                    run_pre_tool_hooks(&effective_hooks, &tc.name, &tc.arguments, &params.cwd).await
                {
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::ToolFinished {
                        call_id: tc.id.clone(),
                        status: ToolStatus::Denied,
                        output: block_reason.clone(),
                        diff: None,
                        elapsed: Duration::ZERO,
                    }));
                    messages.push(ChatMessage::tool_result(tc.id, tc.name, block_reason));
                    continue;
                }

                // 5. Execute tool (special handling for `Delegate` subagent)
                let start = Instant::now();
                let (res, maybe_snap) = if tc.name == "Delegate" {
                    let out = run_delegate_subagent(
                        &client,
                        &params.runtime,
                        params.fast_model.as_deref(),
                        &tc.arguments,
                        &params.cwd,
                        cancel.clone(),
                        &params.mcp_servers,
                        &params.mcp_tools,
                    )
                    .await;
                    (out, None)
                } else {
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

                    let out = execute_tool(
                        &tc.name,
                        &tc.arguments,
                        &params.cwd,
                        cancel.clone(),
                        Some(line_tx),
                        &params.mcp_servers,
                        &params.mcp_tools,
                    )
                    .await;
                    let _ = forward_task.await;
                    out
                };

                if let Some(snap) = maybe_snap {
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::SnapshotCreated(snap)));
                }
                let elapsed = start.elapsed();
                let status = if res.success {
                    ToolStatus::Success
                } else {
                    ToolStatus::Error
                };

                // 6. PostToolUse hooks
                run_post_tool_hooks(&effective_hooks, &tc.name, &tc.arguments, res.success, &params.cwd).await;

                // 7. Secret scrubbing before sending tool output back to LLM
                let (final_output, redacted) = if params.scrub_secrets {
                    scrub_secrets(&res.output)
                } else {
                    (res.output, 0)
                };
                if redacted > 0 {
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::SecretsScrubbed {
                        count: redacted,
                    }));
                }

                let _ = app_tx.send(AppEvent::Agent(AgentEvent::ToolFinished {
                    call_id: tc.id.clone(),
                    status,
                    output: final_output.clone(),
                    diff: res.diff,
                    elapsed,
                }));

                messages.push(ChatMessage::tool_result(tc.id, tc.name, final_output));
            }
        }

        spawn_turn_complete_hooks(&effective_hooks, "max_steps", &params.cwd);
        let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnFinished {
            cancelled: false,
            history: messages,
            allowed_tools,
        }));
    });
}

#[allow(clippy::too_many_arguments)]
async fn run_delegate_subagent(
    client: &reqwest::Client,
    parent_runtime: &ProviderRuntime,
    fast_model: Option<&str>,
    args_raw: &str,
    cwd: &Path,
    cancel: CancellationToken,
    mcp_servers: &[McpServerConfig],
    mcp_tools: &[McpToolInfo],
) -> ToolExecutionOutput {
    let args: Value = match serde_json::from_str(args_raw) {
        Ok(v) => v,
        Err(e) => return ToolExecutionOutput::err(format!("Invalid Delegate args: {e}")),
    };
    let Some(task) = args.get("task").and_then(|v| v.as_str()).map(str::trim) else {
        return ToolExecutionOutput::err("Missing required argument: task");
    };
    if task.is_empty() {
        return ToolExecutionOutput::err("task must not be empty");
    }
    let read_only = args.get("read_only").and_then(|v| v.as_bool()).unwrap_or(true);

    let mut sub_runtime = parent_runtime.clone();
    if let Some(fm) = fast_model.filter(|s| !s.trim().is_empty()) {
        sub_runtime.model = fm.to_string();
    }
    sub_runtime.thinking_enabled = false;
    sub_runtime.max_output_tokens = sub_runtime.max_output_tokens.min(2048);

    let sub_specs: Vec<ToolSpec> = if read_only {
        read_only_tool_specs()
    } else {
        all_tool_specs(mcp_tools)
            .into_iter()
            .filter(|s| s.name != "Delegate")
            .collect()
    };

    let mut sub_history = vec![
        ChatMessage::system(format!(
            "You are a focused subagent working in {}. Complete the delegated task concisely and return only the verified findings or summary.",
            cwd.display()
        )),
        ChatMessage::user(task),
    ];

    for _ in 0..MAX_SUBAGENT_STEPS {
        if cancel.is_cancelled() {
            return ToolExecutionOutput::err("Subagent cancelled.");
        }
        if sub_runtime.rate_limit.prevent
            && !pace_acquire(&sub_runtime.provider_id, sub_runtime.rate_limit.rpm, &cancel).await
        {
            return ToolExecutionOutput::err("Subagent cancelled while pacing.");
        }

        let (tx, mut rx) = mpsc::unbounded_channel();
        let rc = sub_runtime.clone();
        let hc = sub_history.clone();
        let sc = sub_specs.clone();
        let cc = client.clone();
        let tok = cancel.clone();
        let handle = tokio::spawn(async move { stream_chat(&cc, &rc, &hc, &sc, tx, tok).await });

        let mut text = String::new();
        let mut calls = Vec::new();
        while let Some(delta) = rx.recv().await {
            match delta {
                StreamDelta::Text(t) => text.push_str(&t),
                StreamDelta::ToolCallComplete(tc) => calls.push(tc),
                _ => {}
            }
        }
        match handle.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return ToolExecutionOutput::err(format!("Subagent error: {e}")),
            Err(e) => return ToolExecutionOutput::err(format!("Subagent panicked: {e}")),
        }

        sub_history.push(ChatMessage::assistant(text.clone(), calls.clone()));
        if calls.is_empty() {
            return ToolExecutionOutput::ok(if text.trim().is_empty() {
                "Subagent finished with no summary.".to_string()
            } else {
                text
            });
        }

        for tc in calls {
            let (out, _) = execute_tool(
                &tc.name,
                &tc.arguments,
                cwd,
                cancel.clone(),
                None,
                mcp_servers,
                mcp_tools,
            )
            .await;
            let (clean, _) = scrub_secrets(&out.output);
            sub_history.push(ChatMessage::tool_result(tc.id, tc.name, clean));
        }
    }

    ToolExecutionOutput::ok("Subagent reached max step limit before producing a final summary.")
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
