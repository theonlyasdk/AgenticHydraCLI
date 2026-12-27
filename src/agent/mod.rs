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
pub mod skills;
pub mod snapshots;
pub mod tools;
pub mod worktree;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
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
    read_only_tool_specs, resolve_path, ToolExecutionOutput,
};
use crate::config::project::ProjectSettings;
use crate::config::PermissionMode;
use crate::events::{AgentEvent, AppEvent, PermissionDecision, PermissionRequest};

pub const MAX_AGENT_STEPS: usize = 24;
const MAX_SUBAGENT_STEPS: usize = 8;

pub struct AgentTurnParams {
    pub _turn_id: u64,
    pub runtime: ProviderRuntime,
    pub fallback_runtimes: Vec<ProviderRuntime>,
    pub fast_model: Option<String>,
    pub cwd: PathBuf,
    pub mode: PermissionMode,
    /// Optional live channel so mid-task permission changes (`/mode`, `Shift+Tab`, `/config`)
    /// apply immediately to running tool calls and pending permission prompts.
    pub live_mode: Option<tokio::sync::watch::Receiver<PermissionMode>>,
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
    pub session_token_budget: u64,
    pub session_tokens_used: u64,
    pub delegate_token_budget: u64,
    pub allow_outside_cwd: bool,
    pub skills: Vec<crate::agent::skills::SkillMeta>,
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
                prompt_cache_enabled: true,
                rate_limit: crate::agent::rate_limits::RateLimitPolicy::for_provider("nvidia_nim", true, true, 0),
            },
            fallback_runtimes: Vec::new(),
            fast_model: None,
            cwd: PathBuf::from("."),
            mode: PermissionMode::Ask,
            live_mode: None,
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
            session_token_budget: 0,
            session_tokens_used: 0,
            delegate_token_budget: 0,
            allow_outside_cwd: false,
            skills: Vec::new(),
        }
    }
}

/// Detects consecutive identical tool calls to prevent runaway loops.
#[derive(Default)]
struct LoopDetector {
    last_signature: Option<String>,
    repeat_count: usize,
}

#[derive(Debug, PartialEq, Eq)]
enum LoopAction {
    Allow,
    Warn,
    Abort,
}

impl LoopDetector {
    fn record_batch(&mut self, calls: &[ToolCall]) -> LoopAction {
        if calls.is_empty() {
            self.last_signature = None;
            self.repeat_count = 0;
            return LoopAction::Allow;
        }
        let sig = calls
            .iter()
            .map(|c| format!("{}:{}", c.name, c.arguments.trim()))
            .collect::<Vec<_>>()
            .join("||");
        if self.last_signature.as_deref() == Some(sig.as_str()) {
            self.repeat_count += 1;
        } else {
            self.last_signature = Some(sig);
            self.repeat_count = 1;
        }
        match self.repeat_count {
            0..=2 => LoopAction::Allow,
            3 => LoopAction::Warn,
            _ => LoopAction::Abort,
        }
    }
}

pub fn spawn_agent_turn(params: AgentTurnParams, app_tx: mpsc::UnboundedSender<AppEvent>) {
    tokio::spawn(async move {
        let client = build_http_client();
        // Filter MCP tools/servers by per-project `.hydra/settings.toml` toggles.
        let (mcp_servers, mcp_tools): (Vec<McpServerConfig>, Vec<McpToolInfo>) =
            if let Some(ref proj) = params.project_settings {
                (
                    params
                        .mcp_servers
                        .iter()
                        .filter(|s| proj.is_mcp_server_enabled(&s.name))
                        .cloned()
                        .collect(),
                    params
                        .mcp_tools
                        .iter()
                        .filter(|t| proj.is_mcp_server_enabled(&t.server_name))
                        .cloned()
                        .collect(),
                )
            } else {
                (params.mcp_servers.clone(), params.mcp_tools.clone())
            };
        let specs = all_tool_specs(&mcp_tools);
        let cancel = params.cancel.clone();
        let mut messages = params.history;
        let mut allowed_tools = params.session_allowed_tools;
        let max_steps = params.max_steps.clamp(1, 64);

        let mut runtimes = Vec::with_capacity(1 + params.fallback_runtimes.len());
        runtimes.push(params.runtime);
        runtimes.extend(params.fallback_runtimes);
        let mut runtime_idx = 0usize;

        let mut loop_detector = LoopDetector::default();
        let mut turn_tokens_used = 0u64;
        let effective_budget = params
            .project_settings
            .as_ref()
            .and_then(|p| p.budget_tokens)
            .unwrap_or(params.session_token_budget);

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

            // Hard session/repo token budget guard
            if effective_budget > 0 {
                let total_used = params.session_tokens_used.saturating_add(turn_tokens_used);
                if total_used >= effective_budget {
                    spawn_turn_complete_hooks(&effective_hooks, "budget_exceeded", &params.cwd);
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnError {
                        message: format!(
                            "Token budget cap reached ({total_used} / {effective_budget} tokens). Increase `session_token_budget` in config.toml or start a new session."
                        ),
                        history: messages,
                        allowed_tools,
                    }));
                    return;
                }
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
                let active_runtime = &runtimes[runtime_idx];
                attempts += 1;
                if active_runtime.rate_limit.prevent
                    && !pace_acquire(
                        &active_runtime.provider_id,
                        active_runtime.rate_limit.rpm,
                        &cancel,
                    )
                    .await
                {
                    break Ok(());
                }

                let (delta_tx, mut delta_rx) = mpsc::unbounded_channel();
                let runtime_clone = active_runtime.clone();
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
                            if active_runtime.thinking_enabled {
                                let _ = app_tx.send(AppEvent::Agent(AgentEvent::ThinkingDelta {
                                    text: chunk,
                                }));
                            }
                        }
                        StreamDelta::Text(chunk) => {
                            if let Some(started) = thinking_started.take() {
                                let est_tokens = estimate_tokens_from_chars(thinking_text.len());
                                if active_runtime.thinking_enabled {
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
                            if let Some(started) = thinking_started.take() {
                                let est_tokens = estimate_tokens_from_chars(thinking_text.len());
                                if active_runtime.thinking_enabled {
                                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::ThinkingDone {
                                        elapsed: started.elapsed(),
                                        tokens: est_tokens,
                                    }));
                                }
                            }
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
                    if active_runtime.thinking_enabled {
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
                        note_rate_limited(&active_runtime.provider_id, retry_after_ms);
                        if !active_runtime.rate_limit.resume
                            || attempts > active_runtime.rate_limit.max_retries
                        {
                            // Automatic failover to next backup provider if configured.
                            if runtime_idx + 1 < runtimes.len() {
                                let from = active_runtime.provider_id.clone();
                                runtime_idx += 1;
                                attempts = 0;
                                let to = runtimes[runtime_idx].provider_id.clone();
                                let _ = app_tx.send(AppEvent::Agent(AgentEvent::ProviderFailover {
                                    from,
                                    to,
                                    reason: message,
                                }));
                                continue;
                            }
                            break Err(format!(
                                "{message} (retries exhausted after {} attempts)",
                                attempts.saturating_sub(1)
                            ));
                        }
                        waited_for_limit = true;
                        let _ = app_tx.send(AppEvent::Agent(AgentEvent::RateLimitWait {
                            wait_ms: retry_after_ms,
                        }));
                        if !active_runtime.rate_limit.prevent {
                            tokio::select! {
                                _ = cancel.cancelled() => break Ok(()),
                                _ = tokio::time::sleep(Duration::from_millis(retry_after_ms)) => {}
                            }
                        }
                    }
                    Err(StreamError::Other(msg)) => {
                        let lower = msg.to_lowercase();
                        let failover_worthy = lower.contains("500")
                            || lower.contains("502")
                            || lower.contains("503")
                            || lower.contains("504")
                            || lower.contains("stalled")
                            || lower.contains("timed out")
                            || lower.contains("connection dropped");
                        if failover_worthy && runtime_idx + 1 < runtimes.len() {
                            let from = active_runtime.provider_id.clone();
                            runtime_idx += 1;
                            attempts = 0;
                            let to = runtimes[runtime_idx].provider_id.clone();
                            let _ = app_tx.send(AppEvent::Agent(AgentEvent::ProviderFailover {
                                from,
                                to,
                                reason: msg,
                            }));
                            continue;
                        }
                        break Err(msg);
                    }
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

            let recorded_usage = if !step_usage.is_zero() {
                step_usage
            } else if !assistant_text.is_empty() || !thinking_text.is_empty() {
                Usage {
                    input_tokens: 0,
                    output_tokens: estimate_tokens_from_chars(assistant_text.len()),
                    thinking_tokens: estimate_tokens_from_chars(thinking_text.len()),
                    cache_read_tokens: 0,
                    cache_creation_tokens: 0,
                }
            } else {
                Usage::default()
            };
            if !recorded_usage.is_zero() {
                turn_tokens_used = turn_tokens_used.saturating_add(recorded_usage.total_tokens());
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::UsageUpdate {
                    usage: recorded_usage,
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

            // Loop detection: break out of repeated identical tool calls.
            match loop_detector.record_batch(&tool_calls) {
                LoopAction::Allow => {}
                LoopAction::Warn => {
                    for tc in tool_calls {
                        let msg = format!(
                            "Loop guard: skipped repeating identical `{}` call (3rd consecutive time). Diagnose why the previous attempt did not resolve the task and try a different approach.",
                            tc.name
                        );
                        let _ = app_tx.send(AppEvent::Agent(AgentEvent::ToolStarted {
                            call_id: tc.id.clone(),
                            tool_name: tc.name.clone(),
                            args_preview: "loop-guard".into(),
                            args_raw: tc.arguments.clone(),
                        }));
                        let _ = app_tx.send(AppEvent::Agent(AgentEvent::ToolFinished {
                            call_id: tc.id.clone(),
                            status: ToolStatus::Denied,
                            output: msg.clone(),
                            diff: None,
                            elapsed: Duration::ZERO,
                        }));
                        messages.push(ChatMessage::tool_result(tc.id, tc.name, msg));
                    }
                    continue;
                }
                LoopAction::Abort => {
                    spawn_turn_complete_hooks(&effective_hooks, "loop_detected", &params.cwd);
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnError {
                        message: "Loop detected: the model repeated the exact same tool call 4 times in a row. Stopped to prevent wasted tokens.".into(),
                        history: messages,
                        allowed_tools,
                    }));
                    return;
                }
            }

            // Phase 1: Announce all tool calls immediately and run policy/permission/hook gates sequentially.
            let mut results: Vec<Option<(String, String, String)>> = vec![None; tool_calls.len()];
            let mut approved: Vec<(usize, ToolCall)> = Vec::new();

            for (idx, tc) in tool_calls.into_iter().enumerate() {
                if cancel.is_cancelled() {
                    spawn_turn_complete_hooks(&effective_hooks, "cancelled", &params.cwd);
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::TurnFinished {
                        cancelled: true,
                        history: messages,
                        allowed_tools,
                    }));
                    return;
                }

                let preview = format_args_preview(&tc.name, &tc.arguments, &params.cwd, 240);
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
                        results[idx] = Some((tc.id, tc.name, msg));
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
                            results[idx] = Some((tc.id, tc.name, msg));
                            continue;
                        }
                    }
                }

                let mut active_mode = params
                    .live_mode
                    .as_ref()
                    .map(|r| *r.borrow())
                    .unwrap_or(params.mode);

                // 2. Plan mode read-only guard
                let mutating = is_mutating_tool(&tc.name);
                if active_mode == PermissionMode::Plan && mutating {
                    let msg = format!("Blocked by plan mode (read-only): {} is disabled.", tc.name);
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::ToolFinished {
                        call_id: tc.id.clone(),
                        status: ToolStatus::Denied,
                        output: msg.clone(),
                        diff: None,
                        elapsed: Duration::ZERO,
                    }));
                    results[idx] = Some((tc.id, tc.name, msg));
                    continue;
                }

                // 3. Permission check (honoring project allow_tools)
                let project_allowed = params
                    .project_settings
                    .as_ref()
                    .map(|p| p.is_tool_allowed(&tc.name))
                    .unwrap_or(false);
                let bash_is_dangerous = if tc.name == "Bash" {
                    let cmd = serde_json::from_str::<Value>(&tc.arguments)
                        .ok()
                        .and_then(|v| v.get("command").and_then(|c| c.as_str()).map(String::from))
                        .unwrap_or_default();
                    is_dangerous_command(&cmd)
                } else {
                    false
                };
                let needs_prompt_for = |m: PermissionMode| match m {
                    PermissionMode::Turbo | PermissionMode::Plan => false,
                    PermissionMode::Auto => {
                        tc.name == "Bash" && bash_is_dangerous && !allowed_tools.contains(&tc.name)
                    }
                    PermissionMode::Ask => {
                        mutating && !allowed_tools.contains(&tc.name) && !project_allowed
                    }
                };

                if needs_prompt_for(active_mode) {
                    let (resp_tx, mut resp_rx) = oneshot::channel();
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::PermissionNeeded(
                        PermissionRequest {
                            tool_name: tc.name.clone(),
                            preview: preview.clone(),
                            respond_to: resp_tx,
                        },
                    )));

                    let mut mode_rx = params.live_mode.clone();
                    let decision = loop {
                        if let Some(ref mut rx) = mode_rx {
                            tokio::select! {
                                _ = cancel.cancelled() => break PermissionDecision::Deny,
                                res = &mut resp_rx => break res.unwrap_or(PermissionDecision::Deny),
                                changed = rx.changed() => {
                                    if changed.is_ok() {
                                        active_mode = *rx.borrow();
                                        if active_mode == PermissionMode::Plan && mutating {
                                            break PermissionDecision::Deny;
                                        }
                                        if !needs_prompt_for(active_mode) {
                                            break PermissionDecision::AllowOnce;
                                        }
                                    } else {
                                        mode_rx = None;
                                    }
                                }
                            }
                        } else {
                            tokio::select! {
                                _ = cancel.cancelled() => break PermissionDecision::Deny,
                                res = &mut resp_rx => break res.unwrap_or(PermissionDecision::Deny),
                            }
                        }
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
                            results[idx] = Some((tc.id, tc.name, msg));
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
                    results[idx] = Some((tc.id, tc.name, block_reason));
                    continue;
                }

                approved.push((idx, tc));
            }

            // Phase 2: Execute all approved tool calls in parallel.
            // Mutating file writes targeting the exact same path are chained in call order so they never race.
            let mut file_chains: HashMap<PathBuf, oneshot::Receiver<()>> = HashMap::new();
            let mut tasks = Vec::with_capacity(approved.len());

            for (idx, tc) in approved {
                let (wait_prev, signal_done) = if matches!(tc.name.as_str(), "Create" | "Edit" | "MultiEdit") {
                    if let Some(raw) = serde_json::from_str::<Value>(&tc.arguments)
                        .ok()
                        .and_then(|v| v.get("path").and_then(|p| p.as_str()).map(String::from))
                    {
                        let resolved = resolve_path(&params.cwd, &raw);
                        let prev = file_chains.remove(&resolved);
                        let (done_tx, done_rx) = oneshot::channel();
                        file_chains.insert(resolved, done_rx);
                        (prev, Some(done_tx))
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };

                let client_c = client.clone();
                let runtime_c = runtimes[runtime_idx].clone();
                let fast_model_c = params.fast_model.clone();
                let cwd_c = params.cwd.clone();
                let cancel_c = cancel.clone();
                let mcp_servers_c = mcp_servers.clone();
                let mcp_tools_c = mcp_tools.clone();
                let hooks_c = effective_hooks.clone();
                let proj_c = params.project_settings.clone();
                let allowed_c = allowed_tools.clone();
                let mode_c = params
                    .live_mode
                    .as_ref()
                    .map(|r| *r.borrow())
                    .unwrap_or(params.mode);
                let allow_outside = params.allow_outside_cwd;
                let del_budget = params.delegate_token_budget;
                let skills_c = params.skills.clone();
                let scrub = params.scrub_secrets;
                let tx_c = app_tx.clone();

                tasks.push(tokio::spawn(async move {
                    if let Some(prev) = wait_prev {
                        let _ = prev.await;
                    }
                    let _signal_on_drop = signal_done;

                    let start = Instant::now();
                    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
                    let app_tx_lines = tx_c.clone();
                    let call_id_lines = tc.id.clone();
                    let forward_task = tokio::spawn(async move {
                        while let Some(line) = line_rx.recv().await {
                            let _ = app_tx_lines.send(AppEvent::Agent(AgentEvent::ToolOutputLine {
                                call_id: call_id_lines.clone(),
                                line,
                            }));
                        }
                    });

                    let (res, maybe_snap) = if tc.name == "Skill" {
                        let skill_name = serde_json::from_str::<Value>(&tc.arguments)
                            .ok()
                            .and_then(|v| v.get("name").and_then(|s| s.as_str()).map(String::from))
                            .unwrap_or_default();
                        let out = match crate::agent::skills::read_skill_body(&skills_c, &skill_name) {
                            Ok(body) => ToolExecutionOutput::ok(body),
                            Err(e) => ToolExecutionOutput::err(e),
                        };
                        (out, None)
                    } else if tc.name == "Todo" {
                        let out = match serde_json::from_str::<Value>(&tc.arguments)
                            .ok()
                            .and_then(|v| v.get("items").and_then(|a| a.as_array()).cloned())
                        {
                            Some(arr) => {
                                let items: Vec<(String, bool)> = arr
                                    .into_iter()
                                    .filter_map(|it| {
                                        let content = it.get("content")?.as_str()?.trim().to_string();
                                        if content.is_empty() {
                                            return None;
                                        }
                                        let done = it.get("done").and_then(|d| d.as_bool()).unwrap_or(false);
                                        Some((content, done))
                                    })
                                    .collect();
                                let count = items.len();
                                let done_n = items.iter().filter(|(_, d)| *d).count();
                                let _ = tx_c.send(AppEvent::Agent(AgentEvent::TodoUpdated { items }));
                                ToolExecutionOutput::ok(format!("Updated checklist ({done_n}/{count} done)."))
                            }
                            None => ToolExecutionOutput::err("Invalid Todo args: expected { items: [{ content, done? }] }"),
                        };
                        (out, None)
                    } else if tc.name == "Delegate" {
                        let out = run_delegate_subagent(
                            &client_c,
                            &runtime_c,
                            fast_model_c.as_deref(),
                            &tc.arguments,
                            &cwd_c,
                            mode_c,
                            &allowed_c,
                            proj_c.as_ref(),
                            &hooks_c,
                            allow_outside,
                            del_budget,
                            scrub,
                            &skills_c,
                            cancel_c,
                            &mcp_servers_c,
                            &mcp_tools_c,
                            Some(line_tx),
                            &tx_c,
                        )
                        .await;
                        (out, None)
                    } else {
                        execute_tool(
                            &tc.name,
                            &tc.arguments,
                            &cwd_c,
                            cancel_c,
                            Some(line_tx),
                            &mcp_servers_c,
                            &mcp_tools_c,
                            allow_outside,
                        )
                        .await
                    };
                    let _ = forward_task.await;

                    if let Some(snap) = maybe_snap {
                        let _ = tx_c.send(AppEvent::Agent(AgentEvent::SnapshotCreated(snap)));
                    }
                    let elapsed = start.elapsed();
                    let status = if res.success {
                        ToolStatus::Success
                    } else {
                        ToolStatus::Error
                    };

                    // PostToolUse hooks
                    run_post_tool_hooks(&hooks_c, &tc.name, &tc.arguments, res.success, &cwd_c).await;

                    // Secret scrubbing before sending tool output back to LLM
                    let (final_output, redacted) = if scrub {
                        scrub_secrets(&res.output)
                    } else {
                        (res.output, 0)
                    };
                    if redacted > 0 {
                        let _ = tx_c.send(AppEvent::Agent(AgentEvent::SecretsScrubbed {
                            count: redacted,
                        }));
                    }

                    let _ = tx_c.send(AppEvent::Agent(AgentEvent::ToolFinished {
                        call_id: tc.id.clone(),
                        status,
                        output: final_output.clone(),
                        diff: res.diff,
                        elapsed,
                    }));

                    (idx, tc.id, tc.name, final_output)
                }));
            }

            for joined in join_all(tasks).await {
                if let Ok((idx, id, name, out)) = joined {
                    results[idx] = Some((id, name, out));
                }
            }

            // Phase 3: Append results in original call order.
            for slot in results.into_iter().flatten() {
                messages.push(ChatMessage::tool_result(slot.0, slot.1, slot.2));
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
    mode: PermissionMode,
    session_allowed_tools: &HashSet<String>,
    project_settings: Option<&ProjectSettings>,
    hooks: &HooksConfig,
    allow_outside_cwd: bool,
    default_budget: u64,
    scrub: bool,
    skills: &[crate::agent::skills::SkillMeta],
    cancel: CancellationToken,
    mcp_servers: &[McpServerConfig],
    mcp_tools: &[McpToolInfo],
    progress_tx: Option<mpsc::UnboundedSender<String>>,
    app_tx: &mpsc::UnboundedSender<AppEvent>,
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
    let isolate_worktree = args
        .get("isolate_worktree")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let effort = args
        .get("effort")
        .and_then(|v| v.as_str())
        .unwrap_or("medium")
        .to_lowercase();
    let max_steps = match effort.as_str() {
        "low" => 4,
        "high" => 12,
        _ => MAX_SUBAGENT_STEPS,
    };
    let req_budget = args
        .get("budget_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let token_budget = match (default_budget, req_budget) {
        (0, r) => r,
        (d, 0) => d,
        (d, r) => d.min(r),
    };

    let mut sub_runtime = parent_runtime.clone();
    if let Some(fm) = fast_model.filter(|s| !s.trim().is_empty()) {
        sub_runtime.model = fm.to_string();
    }
    sub_runtime.thinking_enabled = effort == "high";
    sub_runtime.max_output_tokens = match effort.as_str() {
        "low" => sub_runtime.max_output_tokens.min(1024),
        "high" => sub_runtime.max_output_tokens.min(4096),
        _ => sub_runtime.max_output_tokens.min(2048),
    };

    let effective_read_only = read_only || mode == PermissionMode::Plan;
    let sub_specs: Vec<ToolSpec> = if effective_read_only {
        read_only_tool_specs()
    } else {
        all_tool_specs(mcp_tools)
            .into_iter()
            .filter(|s| s.name != "Delegate")
            .collect()
    };

    if let Some(ref ptx) = progress_tx {
        let _ = ptx.send(format!(
            "[subagent] model={} effort={} read_only={}{}",
            sub_runtime.model,
            effort,
            effective_read_only,
            if token_budget > 0 {
                format!(" budget={token_budget}")
            } else {
                String::new()
            }
        ));
    }

    let extra_copy = project_settings
        .map(|p| p.worktree_copy_files.clone())
        .unwrap_or_default();
    let wt_guard = if isolate_worktree {
        match crate::agent::worktree::WorktreeGuard::create(cwd, &extra_copy) {
            Ok(g) => {
                if let Some(ref ptx) = progress_tx {
                    let hyd = if g.hydrated_files().is_empty() {
                        String::new()
                    } else {
                        format!(" (hydrated: {})", g.hydrated_files().join(", "))
                    };
                    let _ = ptx.send(format!("[subagent] isolated worktree {}{hyd}", g.path().display()));
                }
                Some(g)
            }
            Err(e) => return ToolExecutionOutput::err(format!("Worktree isolation failed: {e}")),
        }
    } else {
        None
    };
    let work_cwd: &Path = wt_guard.as_ref().map(|g| g.path()).unwrap_or(cwd);

    let mut sub_history = vec![
        ChatMessage::system(format!(
            "You are a focused subagent working in {}. Complete the delegated task concisely and return only the verified findings or summary.",
            work_cwd.display()
        )),
        ChatMessage::user(task),
    ];
    let mut sub_tokens_used = 0u64;
    let mut loop_guard = LoopDetector::default();

    for _ in 0..max_steps {
        if cancel.is_cancelled() {
            return ToolExecutionOutput::err("Subagent cancelled.");
        }
        if token_budget > 0 && sub_tokens_used >= token_budget {
            return ToolExecutionOutput::ok(format!(
                "Subagent stopped at token budget ({sub_tokens_used}/{token_budget} tokens)."
            ));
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
        let mut step_usage = Usage::default();
        while let Some(delta) = rx.recv().await {
            match delta {
                StreamDelta::Text(t) => text.push_str(&t),
                StreamDelta::ToolCallComplete(tc) => calls.push(tc),
                StreamDelta::Usage(u) => step_usage.add_assign(u),
                _ => {}
            }
        }
        match handle.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return ToolExecutionOutput::err(format!("Subagent error: {e}")),
            Err(e) => return ToolExecutionOutput::err(format!("Subagent panicked: {e}")),
        }

        if !step_usage.is_zero() {
            sub_tokens_used = sub_tokens_used.saturating_add(step_usage.total_tokens());
            let _ = app_tx.send(AppEvent::Agent(AgentEvent::UsageUpdate { usage: step_usage }));
        } else if !text.is_empty() {
            let est = Usage {
                input_tokens: 0,
                output_tokens: estimate_tokens_from_chars(text.len()),
                thinking_tokens: 0,
                cache_read_tokens: 0,
                cache_creation_tokens: 0,
            };
            sub_tokens_used = sub_tokens_used.saturating_add(est.total_tokens());
            let _ = app_tx.send(AppEvent::Agent(AgentEvent::UsageUpdate { usage: est }));
        }

        sub_history.push(ChatMessage::assistant(text.clone(), calls.clone()));
        if calls.is_empty() {
            let mut final_text = if text.trim().is_empty() {
                "Subagent finished with no summary.".to_string()
            } else {
                text
            };
            if let Some(ref g) = wt_guard {
                if let Some(diff_sum) = g.diff_summary() {
                    final_text.push_str(&format!("\n\n--- Isolated worktree changes ---\n{diff_sum}"));
                }
            }
            return ToolExecutionOutput::ok(final_text);
        }

        match loop_guard.record_batch(&calls) {
            LoopAction::Allow => {}
            LoopAction::Warn => {
                for tc in calls {
                    sub_history.push(ChatMessage::tool_result(
                        tc.id,
                        tc.name,
                        "Loop guard: skipped repeated identical tool call. Try a different approach.",
                    ));
                }
                continue;
            }
            LoopAction::Abort => {
                return ToolExecutionOutput::err(
                    "Subagent aborted due to repeated identical tool calls (loop guard).",
                );
            }
        }

        for tc in calls {
            let preview = format_args_preview(&tc.name, &tc.arguments, work_cwd, 60);
            if let Some(ref ptx) = progress_tx {
                let _ = ptx.send(format!("[subagent] {}({})", tc.name, preview));
            }

            // Enforce nested Delegate ban, read-only mode, project deny/allow rules, and hooks.
            if tc.name == "Skill" {
                let sname = serde_json::from_str::<Value>(&tc.arguments)
                    .ok()
                    .and_then(|v| v.get("name").and_then(|s| s.as_str()).map(String::from))
                    .unwrap_or_default();
                let body = match crate::agent::skills::read_skill_body(skills, &sname) {
                    Ok(b) => b,
                    Err(e) => e,
                };
                sub_history.push(ChatMessage::tool_result(tc.id, tc.name, body));
                continue;
            }
            if tc.name == "Delegate" {
                sub_history.push(ChatMessage::tool_result(
                    tc.id,
                    tc.name,
                    "Blocked: nested Delegate calls are not allowed.",
                ));
                continue;
            }
            if let Some(proj) = project_settings {
                if proj.is_tool_denied(&tc.name) {
                    let msg = format!("Blocked by project settings: {} is denied.", tc.name);
                    sub_history.push(ChatMessage::tool_result(tc.id, tc.name, msg));
                    continue;
                }
                if tc.name == "Bash" {
                    let cmd = serde_json::from_str::<Value>(&tc.arguments)
                        .ok()
                        .and_then(|v| v.get("command").and_then(|c| c.as_str()).map(String::from))
                        .unwrap_or_default();
                    if let Some(pat) = proj.matching_denied_command(&cmd) {
                        sub_history.push(ChatMessage::tool_result(
                            tc.id,
                            tc.name,
                            format!("Blocked by project deny_commands rule matching \"{pat}\"."),
                        ));
                        continue;
                    }
                }
            }

            let mutating = is_mutating_tool(&tc.name);
            if effective_read_only && mutating {
                let msg = format!("Blocked: {} is disabled in read-only subagent mode.", tc.name);
                sub_history.push(ChatMessage::tool_result(tc.id, tc.name, msg));
                continue;
            }
            let project_allowed = project_settings
                .map(|p| p.is_tool_allowed(&tc.name))
                .unwrap_or(false);
            if mode == PermissionMode::Ask
                && mutating
                && !session_allowed_tools.contains(&tc.name)
                && !project_allowed
            {
                let msg = format!(
                    "Blocked in ask mode: subagent lacks pre-approved permission for {}.",
                    tc.name
                );
                sub_history.push(ChatMessage::tool_result(tc.id, tc.name, msg));
                continue;
            }
            if mode == PermissionMode::Auto && tc.name == "Bash" {
                let cmd = serde_json::from_str::<Value>(&tc.arguments)
                    .ok()
                    .and_then(|v| v.get("command").and_then(|c| c.as_str()).map(String::from))
                    .unwrap_or_default();
                if is_dangerous_command(&cmd) && !session_allowed_tools.contains(&tc.name) {
                    sub_history.push(ChatMessage::tool_result(
                        tc.id,
                        tc.name,
                        "Blocked: dangerous command rejected inside subagent.",
                    ));
                    continue;
                }
            }
            if let Some(reason) = run_pre_tool_hooks(hooks, &tc.name, &tc.arguments, work_cwd).await {
                sub_history.push(ChatMessage::tool_result(tc.id, tc.name, reason));
                continue;
            }

            let (out, maybe_snap) = execute_tool(
                &tc.name,
                &tc.arguments,
                work_cwd,
                cancel.clone(),
                None,
                mcp_servers,
                mcp_tools,
                allow_outside_cwd,
            )
            .await;
            // Only emit undo snapshots for edits made to the live workspace (not ephemeral worktrees).
            if wt_guard.is_none() {
                if let Some(snap) = maybe_snap {
                    let _ = app_tx.send(AppEvent::Agent(AgentEvent::SnapshotCreated(snap)));
                }
            }
            run_post_tool_hooks(hooks, &tc.name, &tc.arguments, out.success, work_cwd).await;
            let (clean, redacted) = if scrub {
                scrub_secrets(&out.output)
            } else {
                (out.output, 0)
            };
            if redacted > 0 {
                let _ = app_tx.send(AppEvent::Agent(AgentEvent::SecretsScrubbed {
                    count: redacted,
                }));
            }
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

/// Uses the configured fast/active model to sharpen a rough composer draft (`Alt+E`).
pub fn spawn_enhance_prompt(
    runtime: ProviderRuntime,
    draft: String,
    cwd: PathBuf,
    app_tx: mpsc::UnboundedSender<AppEvent>,
) {
    tokio::spawn(async move {
        let client = build_http_client();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let msgs = vec![
            ChatMessage::system(format!(
                "Rewrite the user's draft coding request into a crisp, specific, actionable prompt for an agentic coding CLI working in {}. \
                 Preserve every exact filename, symbol, constraint, and intent. \
                 Output ONLY the improved prompt text with no quotes, markdown fences, or preamble.",
                cwd.display()
            )),
            ChatMessage::user(draft),
        ];

        if runtime.rate_limit.prevent
            && !pace_acquire(&runtime.provider_id, runtime.rate_limit.rpm, &cancel).await
        {
            let _ = app_tx.send(AppEvent::PromptEnhanced(Err("Cancelled while pacing.".into())));
            return;
        }
        let collect = tokio::spawn(async move {
            let mut acc = String::new();
            while let Some(d) = rx.recv().await {
                if let StreamDelta::Text(t) = d {
                    acc.push_str(&t);
                }
            }
            acc
        });
        let res = stream_chat(&client, &runtime, &msgs, &[], tx, cancel).await;
        let text = collect.await.unwrap_or_default().trim().to_string();
        match res {
            Ok(()) if !text.is_empty() => {
                let _ = app_tx.send(AppEvent::PromptEnhanced(Ok(text)));
            }
            Ok(()) => {
                let _ = app_tx.send(AppEvent::PromptEnhanced(Err("Empty response.".into())));
            }
            Err(e) => {
                let _ = app_tx.send(AppEvent::PromptEnhanced(Err(e.to_string())));
            }
        }
    });
}

/// Runs LLM-assisted context compaction asynchronously via `fast_model` (falling back deterministically).
pub fn spawn_compact_llm(
    runtime: ProviderRuntime,
    history: Vec<ChatMessage>,
    app_tx: mpsc::UnboundedSender<AppEvent>,
) {
    tokio::spawn(async move {
        let (compacted, before, after, used_llm) =
            crate::agent::compact::compact_history_llm(&runtime, &history, DEFAULT_KEEP_TAIL).await;
        let _ = app_tx.send(AppEvent::CompactFinished {
            compacted,
            before,
            after,
            used_llm,
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_detector_warns_on_third_and_aborts_on_fourth_repeat() {
        let mut d = LoopDetector::default();
        let call = vec![ToolCall {
            id: "1".into(),
            name: "Read".into(),
            arguments: r#"{"path":"a.rs"}"#.into(),
        }];
        assert_eq!(d.record_batch(&call), LoopAction::Allow);
        assert_eq!(d.record_batch(&call), LoopAction::Allow);
        assert_eq!(d.record_batch(&call), LoopAction::Warn);
        assert_eq!(d.record_batch(&call), LoopAction::Abort);

        let other = vec![ToolCall {
            id: "2".into(),
            name: "Read".into(),
            arguments: r#"{"path":"b.rs"}"#.into(),
        }];
        assert_eq!(d.record_batch(&other), LoopAction::Allow);
    }
}
