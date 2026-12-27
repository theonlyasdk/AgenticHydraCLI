use super::*;

impl App {
    pub fn execute_slash(&mut self, raw: &str) {
        let mut parts = raw.trim().splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("").to_lowercase();
        let arg = parts.next().unwrap_or("").trim();

        match cmd.as_str() {
            "/providers" | "/keys" | "/api" => {
                self.open_providers_modal(None);
            }
            "/import" => {
                let target_path = if !arg.is_empty() {
                    Some(PathBuf::from(crate::config::import::strip_quotes(arg)))
                } else {
                    crate::config::import::find_latest_downloads_config()
                };
                match target_path {
                    Some(path) => {
                        match crate::config::import::import_hydra_mobile_config(&mut self.config, &path) {
                            Ok(summary) => {
                                let _ = self.config.save();
                                self.provider_modal = ProviderModalState::new(&self.config);
                                let msg = format!("Imported {} ({})", path.file_name().unwrap_or_default().to_string_lossy(), summary.format_short());
                                self.log_slash_echo("/import", msg);
                                self.anim.show_toast(
                                    format!("Imported {} keys → {}", summary.imported_keys.len(), summary.active_model),
                                    ToastLevel::Success,
                                    Duration::from_secs(3),
                                );
                            }
                            Err(e) => {
                                self.log_slash_echo("/import", format!("Import failed: {e}"));
                                self.anim.show_toast("Import failed", ToastLevel::Error, Duration::from_secs(3));
                            }
                        }
                    }
                    None => {
                        self.log_slash_echo(
                            "/import",
                            "Usage: /import \"C:\\path\\to\\hydra-config.json\" (no hydra-config*.json found in Downloads)",
                        );
                    }
                }
            }
            "/model" | "/models" => {
                match arg.to_lowercase().as_str() {
                    "test" | "ping" | "check" => {
                        self.open_model_modal();
                        self.trigger_test_all_models();
                    }
                    "show-hidden" | "all" => {
                        self.open_model_modal();
                        self.model_modal.show_hidden = true;
                    }
                    "reset-hidden" | "unhide" => {
                        self.unhide_all_models();
                        self.open_model_modal();
                    }
                    "" => {
                        self.open_model_modal();
                    }
                    _ => {
                        let prev = self.active_model();
                        let pid = self.config.active_provider.clone();
                        self.config.set_provider_model(&pid, arg.to_string());
                        let _ = self.config.save();
                        if prev == arg {
                            self.log_slash_echo(raw, format!("Already using model {arg}"));
                            self.anim.show_toast(format!("Model: {arg}"), ToastLevel::Info, Duration::from_secs(2));
                        } else {
                            self.log_slash_echo(raw, format!("Switched model from {prev} to {arg}"));
                            self.anim.show_toast(format!("{prev} → {arg}"), ToastLevel::Success, Duration::from_secs(2));
                        }
                    }
                }
            }
            "/config" | "/settings" => {
                self.config_search.clear();
                self.config_selected_idx = 0;
                self.modal = ActiveModal::Config;
                self.last_slash_opened = Some("/config".into());
                self.anim.trigger_modal_open();
            }
            "/verbosity" | "/v" => {
                self.config.verbosity = match arg.to_lowercase().as_str() {
                    "high" | "verbose" | "full" => Verbosity::High,
                    "med" | "medium" | "summary" => Verbosity::Medium,
                    "low" | "compact" | "quiet" => Verbosity::Low,
                    _ => self.config.verbosity.toggle(),
                };
                let _ = self.config.save();
                self.log_slash_echo(
                    "/verbosity",
                    format!("Verbosity set to {}", self.config.verbosity.label()),
                );
            }
            "/mode" | "/perm" | "/permissions" => {
                self.config.permission_mode = match arg.to_lowercase().as_str() {
                    "ask" => PermissionMode::Ask,
                    "auto" => PermissionMode::Auto,
                    "turbo" => PermissionMode::Turbo,
                    "plan" => PermissionMode::Plan,
                    _ => self.config.permission_mode.next(),
                };
                let _ = self.config.save();
                self.sync_live_permission_mode();
                let suffix = if self.is_working { " · applied live" } else { "" };
                self.log_slash_echo(
                    "/mode",
                    format!(
                        "Permission mode → {} ({}){suffix}",
                        self.config.permission_mode.label(),
                        self.config.permission_mode.description()
                    ),
                );
            }
            "/thinking" => {
                self.config.thinking_enabled = !self.config.thinking_enabled;
                let _ = self.config.save();
                self.log_slash_echo(
                    "/thinking",
                    if self.config.thinking_enabled {
                        "Thinking blocks enabled"
                    } else {
                        "Thinking blocks hidden"
                    },
                );
            }
            "/sessions" | "/resume" | "/history" => {
                self.sessions_cache = list_sessions();
                self.sessions_query.clear();
                self.sessions_selected = 0;
                self.modal = ActiveModal::Sessions;
                self.last_slash_opened = Some("/sessions".into());
                self.anim.trigger_modal_open();
            }
            "/diff" | "/changes" => {
                self.diff_selected = self.snapshots.len().saturating_sub(1);
                self.modal = ActiveModal::Diff;
                self.last_slash_opened = Some("/diff".into());
                self.anim.trigger_modal_open();
            }
            "/undo" | "/revert" => {
                if let Some(idx) = self.snapshots.iter().rposition(|s| !s.reverted) {
                    self.undo_snapshot_at(idx);
                } else {
                    self.log_slash_echo("/undo", "No unreverted edits to undo.");
                }
            }
            "/tasks" | "/jobs" => {
                self.tasks_selected = self.shell_tasks.len().saturating_sub(1);
                self.modal = ActiveModal::Tasks;
                self.last_slash_opened = Some("/tasks".into());
                self.anim.trigger_modal_open();
            }
            "/context" | "/ctx" => {
                self.modal = ActiveModal::Context;
                self.last_slash_opened = Some("/context".into());
                self.anim.trigger_modal_open();
            }
            "/palette" | "/cmd" => {
                self.open_palette_modal();
            }
            "/usage" | "/quota" => {
                self.modal = ActiveModal::Usage;
                self.last_slash_opened = Some("/usage".into());
                self.anim.trigger_modal_open();
            }
            "/commit" => {
                self.open_commit_modal();
            }
            "/plan" => {
                if arg.is_empty() {
                    self.modal = ActiveModal::Plan;
                    self.last_slash_opened = Some("/plan".into());
                    self.anim.trigger_modal_open();
                } else {
                    self.config.permission_mode = PermissionMode::Plan;
                    self.awaiting_plan_capture = true;
                    self.plan_steps.clear();
                    let plan_prompt = format!(
                        "Create a concise numbered implementation checklist (3-8 short steps, formatted as `1. Step...`) for this goal without editing any files:\n\n{arg}"
                    );
                    self.send_programmatic_prompt(plan_prompt);
                }
            }
            "/fork" | "/branch" => {
                self.fork_current_session(None);
            }
            "/rewind" | "/checkpoint" => {
                self.rewind_selected = self.checkpoints.len().saturating_sub(1);
                self.modal = ActiveModal::Rewind;
                self.last_slash_opened = Some("/rewind".into());
                self.anim.trigger_modal_open();
            }
            "/mcp" => {
                self.modal = ActiveModal::Mcp;
                self.last_slash_opened = Some("/mcp".into());
                self.anim.trigger_modal_open();
                self.trigger_mcp_probe();
            }
            "/verify" => {
                if !arg.is_empty() {
                    self.config.verify_command = Some(arg.to_string());
                    self.config.verify_enabled = true;
                    let _ = self.config.save();
                    self.log_slash_echo("/verify", format!("Enabled auto-verify: `{arg}`"));
                } else {
                    self.config.verify_enabled = !self.config.verify_enabled;
                    let _ = self.config.save();
                    let cmd = self.detect_verify_command().unwrap_or_else(|| "none detected".into());
                    self.log_slash_echo(
                        "/verify",
                        if self.config.verify_enabled {
                            format!("Auto-verify ON ({cmd})")
                        } else {
                            "Auto-verify OFF".to_string()
                        },
                    );
                }
            }
            "/export" => {
                let fmt = if arg.is_empty() { "md" } else { arg };
                match export_session(
                    &self.cwd,
                    &self.session_id,
                    &self.active_model(),
                    &self.transcript,
                    fmt,
                ) {
                    Ok(path) => {
                        self.log_slash_echo("/export", format!("Exported → {}", path.display()));
                        self.anim.show_toast("Exported session", ToastLevel::Success, Duration::from_secs(2));
                    }
                    Err(e) => {
                        self.log_slash_echo("/export", format!("Export failed: {e}"));
                    }
                }
            }
            "/split" | "/pane" => {
                self.split_pane = match arg.to_lowercase().as_str() {
                    "diff" => SplitPaneMode::Diff,
                    "tasks" => SplitPaneMode::Tasks,
                    "context" | "ctx" => SplitPaneMode::Context,
                    "off" | "close" | "none" => SplitPaneMode::Off,
                    _ => self.split_pane.next(),
                };
                self.log_slash_echo("/split", format!("Side pane → {}", self.split_pane.label()));
            }
            "/init" => {
                let target = self.cwd.join("HYDRA.md");
                let content = generate_hydra_md(&self.cwd);
                match std::fs::write(&target, &content) {
                    Ok(()) => {
                        self.project_memory = load_project_memory(&self.cwd);
                        self.log_slash_echo("/init", format!("Created {}", target.display()));
                        self.anim.show_toast("Generated HYDRA.md", ToastLevel::Success, Duration::from_secs(2));
                    }
                    Err(e) => {
                        self.log_slash_echo("/init", format!("Failed: {e}"));
                    }
                }
            }
            "/btw" | "/side" => {
                if arg.is_empty() {
                    self.log_slash_echo("/btw", "Usage: /btw <quick side question>");
                } else {
                    let preset = self.active_provider_preset();
                    let (api_key, _) = resolve_key(&self.config, preset.id);
                    if preset.requires_key && api_key.is_none() {
                        self.open_providers_modal(Some("Add an API key first.".into()));
                    } else {
                        let model = self
                            .config
                            .fast_model
                            .clone()
                            .unwrap_or_else(|| self.active_model());
                        self.btw = Some(BtwState {
                            question: arg.to_string(),
                            answer: String::new(),
                            loading: true,
                            error: false,
                        });
                        let runtime = ProviderRuntime {
                            provider_id: preset.id.to_string(),
                            api_style: preset.api_style,
                            base_url: self.config.effective_base_url(preset.id),
                            api_key,
                            model,
                            max_output_tokens: 512,
                            thinking_enabled: false,
                            prompt_cache_enabled: self.config.prompt_cache_enabled,
                            rate_limit: RateLimitPolicy::for_provider(
                                preset.id,
                                self.config.prevent_rate_limits,
                                self.config.resume_on_rate_limit,
                                self.config.requests_per_minute,
                            ),
                        };
                        spawn_btw_query(runtime, arg.to_string(), self.app_tx.clone());
                    }
                }
            }
            "/clear" | "/new" | "/reset" => {
                self.cancel_turn();
                self.transcript.clear();
                self.history.clear();
                self.snapshots.clear();
                self.session_id = new_session_id();
                self.session_title.clear();
                self.total_usage = Usage::default();
                self.last_turn_usage = Usage::default();
                self.context_tokens = 0;
                self.scroll_from_bottom = 0;
                self.view = ViewMode::Startup;
                self.anim.show_toast("Cleared conversation", ToastLevel::Info, Duration::from_secs(2));
            }
            "/compact" => {
                if arg.eq_ignore_ascii_case("fast") {
                    let (compacted, before, after) = compact_history(&self.history, DEFAULT_KEEP_TAIL);
                    if after >= before {
                        self.log_slash_echo("/compact", "Nothing to compact yet.");
                    } else {
                        self.history = compacted;
                        self.context_tokens = after;
                        self.log_slash_echo(
                            "/compact",
                            format!("Compacted context (fast): {before} → {after} est. tokens"),
                        );
                    }
                } else {
                    self.trigger_llm_compact();
                }
            }
            "/find" | "/search" => {
                self.open_find_modal();
            }
            "/enhance" | "/polish" => {
                self.trigger_enhance_prompt();
            }
            "/copy" | "/cp" => {
                let lower_arg = arg.to_lowercase();
                if lower_arg == "code" || lower_arg.starts_with("code ") {
                    let idx_1based: usize = lower_arg
                        .split_whitespace()
                        .nth(1)
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(1);
                    self.copy_last_code_block(idx_1based);
                } else if let Ok(idx_1based) = lower_arg.parse::<usize>() {
                    self.copy_last_code_block(idx_1based);
                } else {
                    self.copy_last_assistant();
                }
            }
            "/edit" => {
                self.edit_last_prompt();
            }
            "/skills" => {
                self.skills = load_skills(&self.cwd, self.project_settings.as_ref());
                if !arg.is_empty() {
                    match crate::agent::skills::read_skill_body(&self.skills, arg) {
                        Ok(body) => {
                            let lines = body.lines().count();
                            let bytes = body.len();
                            self.log_slash_echo("/skills", format!("Loaded `{arg}` ({lines} lines, {bytes} B)"));
                        }
                        Err(e) => self.log_slash_echo("/skills", e),
                    }
                } else if self.skills.is_empty() {
                    self.log_slash_echo(
                        "/skills",
                        "No skills found. Add `.agents/skills/<name>/SKILL.md` or `.hydra/skills/<name>/SKILL.md`.",
                    );
                } else {
                    let listing: Vec<String> = self
                        .skills
                        .iter()
                        .map(|s| format!("{} [{}] ({} B) — {}", s.name, s.scope, s.body_bytes, s.description))
                        .collect();
                    self.log_slash_echo(
                        "/skills",
                        format!("{} skill(s):\n{}", self.skills.len(), listing.join("\n")),
                    );
                }
            }
            "/trust" => {
                self.config.trust_project(&self.cwd);
                let _ = self.config.save();
                self.project_settings = ProjectSettings::load(&self.cwd);
                self.skills = load_skills(&self.cwd, self.project_settings.as_ref());
                self.log_slash_echo(
                    "/trust",
                    format!("Trusted workspace {} for .hydra/settings.toml hooks", self.cwd.display()),
                );
                self.anim.show_toast("Workspace trusted", ToastLevel::Success, Duration::from_secs(2));
            }
            "/cwd" | "/cd" => {
                if arg.is_empty() {
                    self.log_slash_echo("/cd", self.cwd.display().to_string());
                } else {
                    let target = crate::tui::file_index::expand_cd_path(&self.cwd, arg);
                    let canonical = std::fs::canonicalize(&target).unwrap_or(target);
                    if canonical.is_dir() {
                        // Strip Windows verbatim prefix `\\?\` for clean display
                        let clean_str = canonical.to_string_lossy();
                        let clean_path = if let Some(stripped) = clean_str.strip_prefix(r"\\?\") {
                            PathBuf::from(stripped)
                        } else {
                            canonical
                        };
                        self.cwd = clean_path;
                        self.file_index = crate::tui::file_index::scan_workspace_files(&self.cwd);
                        self.project_memory = load_project_memory(&self.cwd);
                        self.custom_commands = load_custom_commands(&self.cwd);
                        self.project_settings = ProjectSettings::load(&self.cwd);
                        self.skills = load_skills(&self.cwd, self.project_settings.as_ref());
                        let mem_note = self
                            .project_memory
                            .as_ref()
                            .map(|m| format!(" (loaded {})", m.file_name))
                            .unwrap_or_default();
                        self.log_slash_echo(raw, format!("Workspace → {}{mem_note}", self.cwd.display()));
                        self.anim.show_toast(
                            format!("cd → {}", self.cwd.display()),
                            ToastLevel::Success,
                            Duration::from_secs(2),
                        );
                    } else {
                        self.log_slash_echo(raw, format!("Not a directory: {}", canonical.display()));
                    }
                }
            }
            "/status" | "/stats" => {
                let p = self.active_provider_preset();
                let src = self.active_key_status().badge();
                let note = format!(
                    "{} · {} · key:{src} · mode:{} · verbosity:{} · config:{}",
                    p.display_name,
                    self.active_model(),
                    self.config.permission_mode.label(),
                    self.config.verbosity.label(),
                    config_path().display()
                );
                self.log_slash_echo("/status", note);
            }
            "/help" | "/?" => {
                self.modal = ActiveModal::Help;
                self.last_slash_opened = Some("/help".into());
                self.anim.trigger_modal_open();
            }
            "/exit" | "/quit" | "/q" => {
                self.request_exit();
            }
            other => {
                // Check custom `.hydra/commands/*.md` prompt templates
                if let Some(custom) = self.custom_commands.iter().find(|c| c.name == other).cloned() {
                    let expanded = interpolate_template(&custom.template, arg, &self.cwd);
                    self.log_slash_echo(other, format!("Running {} template", custom.source_label));
                    self.send_programmatic_prompt(expanded);
                } else {
                    self.log_slash_echo(other, "Unknown command. Type /help for available commands.");
                }
            }
        }
    }

}
