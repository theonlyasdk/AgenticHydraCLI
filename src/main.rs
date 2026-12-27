mod agent;
mod app;
mod commands;
mod config;
mod events;
mod tui;

use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::agent::llm::ProviderRuntime;
use crate::agent::mcp::probe_mcp_server;
use crate::agent::memory::load_project_memory;
use crate::agent::message::{ChatMessage, ToolStatus, Usage};
use crate::agent::prompt::build_system_prompt;
use crate::agent::rate_limits::RateLimitPolicy;
use crate::agent::{spawn_agent_turn, AgentTurnParams, MAX_AGENT_STEPS};
use crate::app::App;
use crate::config::project::ProjectSettings;
use crate::config::providers::{find_preset, PROVIDER_PRESETS};
use crate::config::secrets::resolve_key;
use crate::config::{log_dir, AppConfig, PermissionMode, Verbosity};
use crate::events::{AgentEvent, AppEvent, PermissionDecision};
use crate::tui::{init_terminal, install_panic_hook, restore_terminal, run_loop};

#[derive(Debug, Default)]
struct CliOptions {
    continue_last: bool,
    force_new: bool,
    prompt: Option<String>,
    output_json: bool,
    max_steps: usize,
}

fn init_tracing() {
    let dir = log_dir();
    if std::fs::create_dir_all(&dir).is_ok() {
        let path = dir.join("hydra.log");
        if let Ok(file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(file)
                .with_env_filter("info")
                .try_init();
        }
    }
}

fn apply_cli_overrides(cfg: &mut AppConfig, cwd: &mut PathBuf) -> CliOptions {
    let mut opts = CliOptions {
        max_steps: MAX_AGENT_STEPS,
        ..Default::default()
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--continue" | "-c" => {
                opts.continue_last = true;
            }
            "--new" | "-n" => {
                opts.force_new = true;
            }
            "--prompt" | "-p" => {
                if let Some(p) = args.next() {
                    opts.prompt = Some(p);
                }
            }
            "--output-format" => {
                if let Some(fmt) = args.next() {
                    opts.output_json = fmt.eq_ignore_ascii_case("json");
                }
            }
            "--max-steps" => {
                if let Some(n) = args.next().and_then(|s| s.parse::<usize>().ok()) {
                    opts.max_steps = n.clamp(1, 64);
                }
            }
            "--cwd" => {
                if let Some(p) = args.next() {
                    let pb = PathBuf::from(p);
                    if pb.is_dir() {
                        *cwd = pb;
                    }
                }
            }
            "--provider" => {
                if let Some(p) = args.next() {
                    cfg.active_provider = p;
                }
            }
            "--model" => {
                if let Some(m) = args.next() {
                    let pid = cfg.active_provider.clone();
                    cfg.set_provider_model(&pid, m);
                }
            }
            "--verbosity" => {
                if let Some(v) = args.next() {
                    cfg.verbosity = match v.to_lowercase().as_str() {
                        "med" | "medium" => Verbosity::Medium,
                        "low" | "compact" => Verbosity::Low,
                        _ => Verbosity::High,
                    };
                }
            }
            "--mode" => {
                if let Some(m) = args.next() {
                    cfg.permission_mode = match m.to_lowercase().as_str() {
                        "auto" => PermissionMode::Auto,
                        "turbo" => PermissionMode::Turbo,
                        "plan" => PermissionMode::Plan,
                        _ => PermissionMode::Ask,
                    };
                }
            }
            "--import" => {
                if let Some(p) = args.next() {
                    let clean = crate::config::import::strip_quotes(&p);
                    match crate::config::import::import_hydra_mobile_config(cfg, std::path::Path::new(clean)) {
                        Ok(summary) => {
                            if let Err(e) = cfg.save() {
                                eprintln!("Warning: imported config could not be saved: {e}");
                            } else {
                                eprintln!("Imported Hydra mobile config: {}", summary.format_short());
                            }
                        }
                        Err(e) => {
                            eprintln!("Failed to import '{clean}': {e}");
                            std::process::exit(1);
                        }
                    }
                }
            }
            "--help" | "-h" => {
                println!(
                    "AgenticHydraCLI (hydra) v{}\n\n\
                     Usage: hydra [OPTIONS]\n\n\
                     Options:\n\
                       -p, --prompt <TEXT>            Run a single non-interactive prompt and exit\n\
                       --output-format <text|json>    Headless output format (default: text)\n\
                       --max-steps <N>                Max agent steps per turn (default: {MAX_AGENT_STEPS})\n\
                       --cwd <DIR>                    Workspace directory (default: current dir)\n\
                       --provider <ID>                Active provider (nvidia_nim, openrouter, openai, gemini, groq, anthropic, custom)\n\
                       --model <MODEL>                Override active model\n\
                       --verbosity <high|medium|low>  Tool call verbosity\n\
                       --mode <ask|auto|turbo|plan>   Permission mode\n\
                       --import <FILE>                Import a Hydra mobile config JSON file\n\
                       -c, --continue                 Resume the most recent saved session\n\
                       -n, --new                      Start a fresh session (skip auto-resume)\n\
                       -h, --help                     Print this help\n\
                       -V, --version                  Print version\n",
                    env!("CARGO_PKG_VERSION")
                );
                std::process::exit(0);
            }
            "--version" | "-V" => {
                println!("hydra {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            _ => {}
        }
    }
    opts
}

async fn run_headless(cfg: AppConfig, cwd: PathBuf, prompt: String, opts: CliOptions) -> i32 {
    let mut full_prompt = prompt;
    if !std::io::stdin().is_terminal() {
        let mut piped = String::new();
        if std::io::stdin().read_to_string(&mut piped).is_ok() && !piped.trim().is_empty() {
            const MAX_STDIN_BYTES: usize = 128 * 1024;
            let body = if piped.len() > MAX_STDIN_BYTES {
                &piped[..piped.floor_char_boundary(MAX_STDIN_BYTES)]
            } else {
                piped.as_str()
            };
            full_prompt.push_str("\n\n--- Stdin ---\n");
            full_prompt.push_str(body);
        }
    }

    let preset = find_preset(&cfg.active_provider).unwrap_or(&PROVIDER_PRESETS[0]);
    let (api_key, _) = resolve_key(&cfg, preset.id);
    if preset.requires_key && api_key.is_none() {
        let msg = format!(
            "Missing API key for {}. Set {} or run `hydra` and open /providers.",
            preset.display_name, preset.env_var
        );
        if opts.output_json {
            println!("{}", json!({ "ok": false, "error": msg }));
        } else {
            eprintln!("error: {msg}");
        }
        return 1;
    }

    let model = cfg.effective_model(preset.id);
    let memory = load_project_memory(&cwd);
    let project_settings = ProjectSettings::load(&cwd);
    let skills = crate::agent::skills::load_skills(&cwd, project_settings.as_ref());
    let project_trusted = cfg.is_project_trusted(&cwd);

    // Probe configured MCP servers once so headless mode can call MCP tools too.
    let mut mcp_tools = Vec::new();
    for s in &cfg.mcp_servers {
        let status = probe_mcp_server(s.clone()).await;
        if status.connected {
            mcp_tools.extend(status.tools);
        }
    }

    let effective_mode = project_settings
        .as_ref()
        .and_then(|p| {
            let branch = crate::config::project::current_git_branch(&cwd);
            p.mode_for_branch(branch.as_deref()).map(|(m, _)| m)
        })
        .unwrap_or(cfg.permission_mode);

    let sys = build_system_prompt(&cwd, effective_mode, &model, memory.as_ref(), &skills);
    let history = vec![ChatMessage::system(sys), ChatMessage::user(full_prompt)];

    let runtime = ProviderRuntime {
        provider_id: preset.id.to_string(),
        api_style: preset.api_style,
        base_url: cfg.effective_base_url(preset.id),
        api_key,
        model: model.clone(),
        max_output_tokens: cfg.max_output_tokens,
        thinking_enabled: cfg.thinking_enabled,
        prompt_cache_enabled: cfg.prompt_cache_enabled,
        rate_limit: RateLimitPolicy::for_provider(
            preset.id,
            cfg.prevent_rate_limits,
            cfg.resume_on_rate_limit,
            cfg.requests_per_minute,
        ),
    };

    let mut fallback_runtimes = Vec::new();
    for fb_id in &cfg.fallback_providers {
        if fb_id == preset.id {
            continue;
        }
        if let Some(fb_preset) = find_preset(fb_id) {
            let (fb_key, _) = resolve_key(&cfg, fb_preset.id);
            if fb_preset.requires_key && fb_key.is_none() {
                continue;
            }
            fallback_runtimes.push(ProviderRuntime {
                provider_id: fb_preset.id.to_string(),
                api_style: fb_preset.api_style,
                base_url: cfg.effective_base_url(fb_preset.id),
                api_key: fb_key,
                model: cfg.effective_model(fb_preset.id),
                max_output_tokens: cfg.max_output_tokens,
                thinking_enabled: cfg.thinking_enabled,
                prompt_cache_enabled: cfg.prompt_cache_enabled,
                rate_limit: RateLimitPolicy::for_provider(
                    fb_preset.id,
                    cfg.prevent_rate_limits,
                    cfg.resume_on_rate_limit,
                    cfg.requests_per_minute,
                ),
            });
        }
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let started = Instant::now();

    spawn_agent_turn(
        AgentTurnParams {
            _turn_id: 1,
            runtime,
            fallback_runtimes,
            fast_model: cfg.fast_model.clone(),
            cwd: cwd.clone(),
            mode: effective_mode,
            live_mode: None,
            history,
            session_allowed_tools: Default::default(),
            cancel: cancel.clone(),
            mcp_servers: cfg.mcp_servers.clone(),
            mcp_tools,
            hooks: cfg.hooks.clone(),
            project_settings,
            project_trusted,
            scrub_secrets: cfg.scrub_secrets,
            auto_compact: cfg.auto_compact,
            auto_compact_threshold: cfg.auto_compact_threshold,
            context_window: cfg.effective_context_window(&model),
            max_steps: opts.max_steps,
            session_token_budget: cfg.session_token_budget,
            session_tokens_used: 0,
            delegate_token_budget: cfg.delegate_token_budget,
            allow_outside_cwd: cfg.allow_outside_cwd,
            skills,
        },
        tx,
    );

    let mut collected_text = String::new();
    let mut tool_calls_log: Vec<serde_json::Value> = Vec::new();
    let mut total_usage = Usage::default();
    let mut exit_code = 0;
    let mut err_msg: Option<String> = None;

    let ctrl_c_cancel = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            ctrl_c_cancel.cancel();
        }
    });

    while let Some(ev) = rx.recv().await {
        match ev {
            AppEvent::Agent(AgentEvent::TextDelta { text }) => {
                if !opts.output_json {
                    print!("{text}");
                    let _ = std::io::stdout().flush();
                }
                collected_text.push_str(&text);
            }
            AppEvent::Agent(AgentEvent::ToolStarted {
                tool_name,
                args_preview,
                ..
            }) => {
                if !opts.output_json {
                    eprintln!("[tool] {tool_name}({args_preview})");
                }
                tool_calls_log.push(json!({ "tool": tool_name, "args": args_preview }));
            }
            AppEvent::Agent(AgentEvent::ToolFinished { status, .. }) => {
                if !opts.output_json && !matches!(status, ToolStatus::Success) {
                    eprintln!("[tool] status={status:?}");
                }
            }
            AppEvent::Agent(AgentEvent::PermissionNeeded(req)) => {
                // In headless mode, deny mutating prompts unless --mode auto/turbo was passed.
                let _ = req.respond_to.send(PermissionDecision::Deny);
                if !opts.output_json {
                    eprintln!(
                        "[permission] denied {} (pass --mode auto or --mode turbo in headless mode)",
                        req.tool_name
                    );
                }
            }
            AppEvent::Agent(AgentEvent::UsageUpdate { usage }) => {
                total_usage.add_assign(usage);
            }
            AppEvent::Agent(AgentEvent::RateLimitWait { wait_ms }) => {
                eprintln!("[rate-limit] waiting {:.1}s before resuming…", wait_ms as f64 / 1000.0);
            }
            AppEvent::Agent(AgentEvent::ProviderFailover { from, to, reason }) => {
                eprintln!("[failover] {from} → {to} ({reason})");
            }
            AppEvent::Agent(AgentEvent::TurnFinished { cancelled, .. }) => {
                if cancelled {
                    exit_code = 130;
                }
                break;
            }
            AppEvent::Agent(AgentEvent::TurnError { message, .. }) => {
                err_msg = Some(message);
                exit_code = 1;
                break;
            }
            _ => {}
        }
    }

    if opts.output_json {
        let payload = json!({
            "ok": exit_code == 0,
            "model": model,
            "text": collected_text,
            "tool_calls": tool_calls_log,
            "usage": {
                "input_tokens": total_usage.input_tokens,
                "output_tokens": total_usage.output_tokens,
                "thinking_tokens": total_usage.thinking_tokens,
                "cache_read_tokens": total_usage.cache_read_tokens,
                "cache_creation_tokens": total_usage.cache_creation_tokens,
            },
            "elapsed_ms": started.elapsed().as_millis(),
            "error": err_msg,
        });
        println!("{}", serde_json::to_string_pretty(&payload).unwrap_or_default());
    } else {
        if !collected_text.is_empty() && !collected_text.ends_with('\n') {
            println!();
        }
        if let Some(e) = err_msg {
            eprintln!("error: {e}");
        }
    }

    exit_code
}

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();
    let mut cfg = AppConfig::load();
    let mut cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let opts = apply_cli_overrides(&mut cfg, &mut cwd);

    if let Some(prompt) = opts.prompt.clone() {
        let code = run_headless(cfg, cwd, prompt, opts).await;
        std::process::exit(code);
    }

    install_panic_hook();
    let mut terminal = init_terminal()?;

    let (app_tx, app_rx) = mpsc::unbounded_channel();
    let mut app = App::new(cwd, cfg, app_tx);
    if !app.config.mcp_servers.is_empty() {
        app.trigger_mcp_probe();
    }
    if opts.continue_last {
        app.resume_latest_session();
    } else if app.config.auto_resume && !opts.force_new {
        app.resume_latest_session_for_cwd();
    }

    let res = run_loop(&mut terminal, &mut app, app_rx).await;
    if app.is_working {
        app.finish_interrupted_turn_and_persist();
    } else {
        app.persist_current_session();
    }
    restore_terminal();
    res
}
