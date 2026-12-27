use super::*;

impl App {
    pub fn handle_agent_event(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::TurnStarted => {
                self.is_working = true;
                self.anim.rotate_working_word();
            }
            AgentEvent::ThinkingDelta { text } => {
                if self.first_token_at.is_none() {
                    self.first_token_at = Some(Instant::now());
                }
                self.streamed_chars += text.len();
                if let Some(last) = self.transcript.last_mut() {
                    if let TranscriptKind::Thinking {
                        text: existing,
                        done: false,
                        ..
                    } = &mut last.kind
                    {
                        existing.push_str(&text);
                        last.touch();
                        return;
                    }
                }
                self.push_item(TranscriptKind::Thinking {
                    text,
                    started_at: Instant::now(),
                    elapsed: None,
                    tokens: 0,
                    expanded: true,
                    done: false,
                });
            }
            AgentEvent::ThinkingDone { elapsed, tokens } => {
                for item in self.transcript.iter_mut().rev() {
                    if let TranscriptKind::Thinking {
                        elapsed: el,
                        tokens: tok,
                        done,
                        ..
                    } = &mut item.kind
                    {
                        if !*done {
                            *el = Some(elapsed);
                            *tok = tokens;
                            *done = true;
                            item.touch();
                            break;
                        }
                    }
                }
            }
            AgentEvent::TextDelta { text } => {
                if self.first_token_at.is_none() {
                    self.first_token_at = Some(Instant::now());
                }
                self.streamed_chars += text.len();
                if let Some(last) = self.transcript.last_mut() {
                    if let TranscriptKind::AssistantText {
                        text: existing,
                        streaming: true,
                    } = &mut last.kind
                    {
                        existing.push_str(&text);
                        last.touch();
                        return;
                    }
                }
                self.push_item(TranscriptKind::AssistantText {
                    text,
                    streaming: true,
                });
            }
            AgentEvent::ToolStarted {
                call_id,
                tool_name,
                args_preview,
                args_raw,
            } => {
                // Close any currently streaming assistant text block
                if let Some(last) = self.transcript.last_mut() {
                    if let TranscriptKind::AssistantText { streaming, .. } = &mut last.kind {
                        if *streaming {
                            *streaming = false;
                            last.touch();
                        }
                    }
                }

                if tool_name == "Bash" {
                    self.shell_tasks.push(ShellTaskEntry {
                        call_id: call_id.clone(),
                        command: args_preview.clone(),
                        started_label: current_timestamp(),
                        started_at: Instant::now(),
                        elapsed: None,
                        running: true,
                        success: false,
                        lines: Vec::new(),
                    });
                }

                let entry = ToolCallEntry {
                    call_id,
                    tool_name,
                    args_preview,
                    args_raw,
                    status: ToolStatus::Running,
                    output: String::new(),
                    diff: None,
                    started_at: Instant::now(),
                    elapsed: None,
                };

                if let Some(last) = self.transcript.last_mut() {
                    if let TranscriptKind::ToolGroup { calls, .. } = &mut last.kind {
                        calls.push(entry);
                        last.touch();
                        return;
                    }
                }

                self.push_item(TranscriptKind::ToolGroup {
                    calls: vec![entry],
                    expanded: self.tools_expanded_default,
                });
            }
            AgentEvent::ToolOutputLine { call_id, line } => {
                if let Some(t) = self.shell_tasks.iter_mut().rev().find(|t| t.call_id == call_id) {
                    if t.lines.len() >= 500 {
                        t.lines.remove(0);
                    }
                    t.lines.push(line);
                }
            }
            AgentEvent::SnapshotCreated(snap) => {
                self.turn_edited_files = true;
                self.snapshots.push(snap);
            }
            AgentEvent::ToolFinished {
                call_id,
                status,
                output,
                diff,
                elapsed,
            } => {
                if let Some(t) = self.shell_tasks.iter_mut().rev().find(|t| t.call_id == call_id) {
                    t.running = false;
                    t.success = status == ToolStatus::Success;
                    t.elapsed = Some(elapsed);
                    if !t.success {
                        self.last_failed_bash_output = Some(output.clone());
                    }
                }
                for item in self.transcript.iter_mut().rev() {
                    if let TranscriptKind::ToolGroup { calls, .. } = &mut item.kind {
                        if let Some(c) = calls.iter_mut().find(|c| c.call_id == call_id) {
                            c.status = status;
                            c.output = output;
                            c.diff = diff;
                            c.elapsed = Some(elapsed);
                            item.touch();
                            break;
                        }
                    }
                }
            }
            AgentEvent::UsageUpdate { usage } => {
                self.total_usage.add_assign(usage);
                self.last_turn_usage.add_assign(usage);
                let total_in = usage
                    .input_tokens
                    .saturating_add(usage.cache_read_tokens)
                    .saturating_add(usage.cache_creation_tokens);
                if total_in > 0 {
                    self.context_tokens = total_in.saturating_add(usage.output_tokens);
                }
            }
            AgentEvent::RateLimitWait { wait_ms } => {
                let msg = rate_limit_notice(wait_ms);
                self.transcript.retain(|item| !matches!(&item.kind, TranscriptKind::Notice { text, .. } if is_rate_limit_notice(text)));
                self.push_item(TranscriptKind::Notice {
                    level: NoticeLevel::Warn,
                    text: msg.clone(),
                });
                self.anim.show_toast(msg, ToastLevel::Warn, Duration::from_millis(wait_ms.min(5000)));
            }
            AgentEvent::RateLimitCleared => {
                self.transcript.retain(|item| !matches!(&item.kind, TranscriptKind::Notice { text, .. } if is_rate_limit_notice(text)));
            }
            AgentEvent::Compacted { before, after, auto } => {
                let label = if auto { "Auto-compacted" } else { "Compacted" };
                let msg = format!("{label} context: {before} → {after} est. tokens");
                self.push_item(TranscriptKind::Notice {
                    level: NoticeLevel::Info,
                    text: msg.clone(),
                });
                self.anim.show_toast(msg, ToastLevel::Info, Duration::from_secs(2));
            }
            AgentEvent::SecretsScrubbed { count } => {
                self.anim.show_toast(
                    format!("Redacted {count} secret(s) before sending to LLM"),
                    ToastLevel::Warn,
                    Duration::from_secs(2),
                );
            }
            AgentEvent::ProviderFailover { from, to, reason } => {
                self.anim.show_toast(
                    format!("Failover: {from} → {to}"),
                    ToastLevel::Warn,
                    Duration::from_secs(4),
                );
                self.push_item(TranscriptKind::Notice {
                    level: NoticeLevel::Warn,
                    text: format!("Provider failover {from} → {to} ({reason})"),
                });
            }
            AgentEvent::TodoUpdated { items } => {
                let done = items.iter().filter(|(_, d)| *d).count();
                let total = items.len();
                self.plan_steps = items;
                self.anim.show_toast(
                    format!("Checklist updated ({done}/{total} done)"),
                    ToastLevel::Info,
                    Duration::from_secs(2),
                );
            }
            AgentEvent::PermissionNeeded(req) => {
                self.pending_permission = Some(req);
            }
            AgentEvent::TurnFinished {
                cancelled,
                history,
                allowed_tools,
                ..
            } => {
                let total_elapsed = self.turn_started_at.take().map(|s| s.elapsed());
                let gen_elapsed = self.first_token_at.take().map(|s| s.elapsed());
                self.history = history;
                self.allowed_tools = allowed_tools;
                if cancelled {
                    self.sync_partial_assistant_to_history();
                }
                self.finish_streaming_blocks();
                self.is_working = false;
                self.cancel_token = None;
                self.live_mode_tx = None;
                self.pending_permission = None;
                if self.context_tokens == 0 {
                    self.context_tokens = estimate_context_tokens(&self.history);
                }
                if cancelled {
                    self.push_item(TranscriptKind::Notice {
                        level: NoticeLevel::Warn,
                        text: if self.exit_requested {
                            "Exited while running — saved progress up to this point.".into()
                        } else {
                            "Turn cancelled.".into()
                        },
                    });
                    self.persist_current_session();
                    if self.exit_requested {
                        self.exit_deadline = None;
                        self.should_quit = true;
                    }
                } else {
                    if !self.last_turn_usage.is_zero() || total_elapsed.is_some() {
                        let out_tok = self.last_turn_usage.output_tokens + self.last_turn_usage.thinking_tokens;
                        let effective_out = if out_tok > 0 {
                            out_tok
                        } else {
                            estimate_tokens_from_chars(self.streamed_chars)
                        };
                        let tok_per_sec = gen_elapsed.or(total_elapsed).and_then(|d| {
                            let s = d.as_secs_f32();
                            if s >= 0.05 && effective_out > 0 {
                                Some(effective_out as f32 / s)
                            } else {
                                None
                            }
                        });
                        self.session_requests += 1;
                        self.usage_store.record(&self.active_model(), self.last_turn_usage);
                        self.push_item(TranscriptKind::UsageSummary {
                            usage: self.last_turn_usage,
                            elapsed: total_elapsed,
                            tok_per_sec,
                            timestamp: current_timestamp(),
                        });
                    }
                    if self.awaiting_plan_capture {
                        self.awaiting_plan_capture = false;
                        if let Some(last_text) = self.transcript.iter().rev().find_map(|i| match &i.kind {
                            TranscriptKind::AssistantText { text, .. } => Some(text.clone()),
                            _ => None,
                        }) {
                            let mut steps = Vec::new();
                            for line in last_text.lines() {
                                let t = line.trim();
                                if let Some((num, rest)) = t.split_once(". ") {
                                    if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                                        steps.push((rest.trim().to_string(), false));
                                    }
                                }
                            }
                            if !steps.is_empty() {
                                self.plan_steps = steps;
                                self.modal = ActiveModal::Plan;
                                self.anim.trigger_modal_open();
                            }
                        }
                    }
                    self.anim.flash_mood(MascotMood::Happy, Duration::from_millis(1200));
                    self.persist_current_session();
                    if self.config.verify_enabled && self.turn_edited_files && self.verify_retries < 3 {
                        if let Some(cmd) = self.detect_verify_command() {
                            self.verify_retries += 1;
                            self.turn_edited_files = false;
                            self.anim.show_toast(
                                format!("Auto-verify: {cmd}"),
                                ToastLevel::Info,
                                Duration::from_secs(2),
                            );
                            self.spawn_verify_check(cmd);
                        }
                    } else if !self.turn_edited_files {
                        self.verify_retries = 0;
                    }
                }
                self.streamed_chars = 0;
                if !cancelled && !self.is_working {
                    if let Some((q_text, q_imgs)) = self.queued_messages.pop_front() {
                        self.pending_images = q_imgs;
                        self.composer.text = q_text;
                        self.composer.cursor = self.composer.text.len();
                        self.submit_composer();
                    }
                }
            }
            AgentEvent::BtwDelta { text } => {
                if let Some(ref mut btw) = self.btw {
                    btw.answer.push_str(&text);
                }
            }
            AgentEvent::BtwDone => {
                if let Some(ref mut btw) = self.btw {
                    btw.loading = false;
                }
            }
            AgentEvent::BtwError { message } => {
                if let Some(ref mut btw) = self.btw {
                    btw.loading = false;
                    btw.error = true;
                    btw.answer = if self.config.streamer_mode {
                        crate::agent::scrub::redact_for_streamer(&message)
                    } else {
                        message
                    };
                }
            }
            AgentEvent::TurnError {
                message,
                history,
                allowed_tools,
                ..
            } => {
                self.history = history;
                self.allowed_tools = allowed_tools;
                self.sync_partial_assistant_to_history();
                self.finish_streaming_blocks();
                self.is_working = false;
                self.cancel_token = None;
                self.live_mode_tx = None;
                self.pending_permission = None;
                let display_msg = if self.config.streamer_mode {
                    crate::agent::scrub::redact_for_streamer(&message)
                } else {
                    message
                };
                self.push_item(TranscriptKind::Notice {
                    level: NoticeLevel::Error,
                    text: display_msg,
                });
                self.persist_current_session();
                if self.exit_requested {
                    self.exit_deadline = None;
                    self.should_quit = true;
                }
                self.anim.flash_mood(MascotMood::Error, Duration::from_millis(1800));
            }
        }
    }

    pub fn handle_provider_event(&mut self, event: ProviderEvent) {
        match event {
            ProviderEvent::ModelsFetched {
                provider_id,
                result,
            } => {
                self.provider_modal.fetching_models = false;
                self.model_modal.fetching = false;
                match result {
                    Ok(models) => {
                        let count = models.len();
                        let ids: Vec<String> = models.iter().map(|m| m.id.clone()).collect();
                        self.provider_modal
                            .fetched_models
                            .insert(provider_id.clone(), models);
                        if provider_id == self.provider_modal.current_preset().id {
                            self.provider_modal.model_picker_open = !ids.is_empty();
                            self.provider_modal.model_picker_idx = 0;
                            self.provider_modal.status_line =
                                Some((format!("Loaded {count} models. ↑/↓ Enter to pick."), true));
                        }
                        if provider_id == self.config.active_provider && !ids.is_empty() {
                            let prev_set: std::collections::HashSet<&str> = self
                                .model_modal
                                .models
                                .iter()
                                .map(String::as_str)
                                .collect();
                            let had_prev = !prev_set.is_empty();
                            let new_count = if had_prev {
                                ids.iter().filter(|id| !prev_set.contains(id.as_str())).count()
                            } else {
                                0
                            };
                            let prev_selected = self
                                .filtered_model_modal()
                                .get(self.model_modal.selected_idx)
                                .cloned()
                                .unwrap_or_else(|| self.active_model());
                            self.model_modal.models = ids;
                            let filtered = self.filtered_model_modal();
                            self.model_modal.selected_idx = filtered
                                .iter()
                                .position(|m| *m == prev_selected)
                                .or_else(|| filtered.iter().position(|m| *m == self.active_model()))
                                .unwrap_or(0);
                            if new_count > 0 && self.modal == ActiveModal::Models {
                                self.anim.show_toast(
                                    format!("+{new_count} new model(s) from API"),
                                    ToastLevel::Success,
                                    Duration::from_secs(3),
                                );
                            }
                        }
                    }
                    Err(e) => {
                        let e = if self.config.streamer_mode {
                            crate::agent::scrub::redact_for_streamer(&e)
                        } else {
                            e
                        };
                        self.provider_modal.status_line =
                            Some((format!("Model fetch failed: {e}"), false));
                        self.anim.show_toast(
                            format!("Fetch failed: {e}"),
                            ToastLevel::Error,
                            Duration::from_secs(3),
                        );
                    }
                }
            }
            ProviderEvent::TestFinished {
                provider_id,
                result,
            } => {
                if provider_id != self.provider_modal.current_preset().id {
                    return;
                }
                match result {
                    Ok(d) => {
                        let ms = d.as_millis();
                        self.provider_modal.test_state = ProviderTestState::Ok(d);
                        self.provider_modal.status_line =
                            Some((format!("Connection OK ({ms}ms). Press Enter to save."), true));
                    }
                    Err(e) => {
                        let e = if self.config.streamer_mode {
                            crate::agent::scrub::redact_for_streamer(&e)
                        } else {
                            e
                        };
                        self.provider_modal.test_state = ProviderTestState::Failed;
                        self.provider_modal.status_line = Some((format!("Test failed: {e}"), false));
                    }
                }
            }
            ProviderEvent::ModelProbeStarted { provider_id, model } => {
                if provider_id != self.config.active_provider {
                    return;
                }
                self.model_modal.probing_models.insert(model.clone());
                let visible = self.filtered_model_modal();
                if let Some(pos) = visible.iter().position(|m| m == &model) {
                    self.model_modal.selected_idx = pos;
                }
            }
            ProviderEvent::ModelProbeResult {
                provider_id,
                model,
                result,
            } => {
                if provider_id != self.config.active_provider {
                    return;
                }
                self.model_modal.probing_models.remove(&model);
                self.model_modal.probe_done = self.model_modal.probe_done.saturating_add(1);
                let mut changed = false;
                match &result {
                    crate::events::ModelProbeResult::Ok(_) => {
                        if self.config.is_model_hidden(&provider_id, &model) {
                            // A model that previously failed is now working again — unhide it.
                            self.config.set_model_hidden(&provider_id, &model, false);
                            changed = true;
                        }
                    }
                    crate::events::ModelProbeResult::Failed(_) => {
                        if !self.config.is_model_hidden(&provider_id, &model) {
                            self.config.set_model_hidden(&provider_id, &model, true);
                            changed = true;
                        }
                    }
                    crate::events::ModelProbeResult::RateLimited(_) => {
                        // Do not hide models that were merely rate-limited during the sweep.
                    }
                }
                if changed {
                    let _ = self.config.save();
                }
                self.model_modal.probe_results.insert(model, result);
            }
            ProviderEvent::ModelProbeFinished {
                provider_id,
                ok_count,
                failed_count,
                rate_limited_count,
            } => {
                if provider_id != self.config.active_provider {
                    return;
                }
                self.model_modal.testing = false;
                self.model_modal.probing_models.clear();
                self.model_modal.probe_cancel = None;
                let _ = self.config.save();
                let new_len = self.filtered_model_modal().len();
                if self.model_modal.selected_idx >= new_len && new_len > 0 {
                    self.model_modal.selected_idx = new_len - 1;
                }
                let summary = if rate_limited_count > 0 {
                    format!(
                        "Tested: {ok_count} OK · {failed_count} hidden · {rate_limited_count} rate-limited (Ctrl+H to show)"
                    )
                } else {
                    format!(
                        "Tested: {ok_count} OK · {failed_count} failed & hidden (Ctrl+H to show)"
                    )
                };
                self.anim.show_toast(
                    summary.clone(),
                    if ok_count > 0 { ToastLevel::Success } else { ToastLevel::Warn },
                    Duration::from_secs(4),
                );
                if self.modal != ActiveModal::Models {
                    self.log_slash_echo("/model test", summary);
                }
            }
        }
    }

    pub(crate) fn finish_streaming_blocks(&mut self) {
        for item in &mut self.transcript {
            match &mut item.kind {
                TranscriptKind::AssistantText { streaming, .. } if *streaming => {
                    *streaming = false;
                    item.touch();
                }
                TranscriptKind::Thinking { done, started_at, elapsed, .. } if !*done => {
                    *elapsed = Some(started_at.elapsed());
                    *done = true;
                    item.touch();
                }
                TranscriptKind::ToolGroup { calls, .. } => {
                    let mut touched = false;
                    for c in calls {
                        if c.status == ToolStatus::Running {
                            c.status = ToolStatus::Error;
                            c.elapsed = Some(c.started_at.elapsed());
                            touched = true;
                        }
                    }
                    if touched {
                        item.touch();
                    }
                }
                _ => {}
            }
        }
    }

}
