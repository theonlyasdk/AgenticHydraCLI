mod agent;
mod app;
mod commands;
mod config;
mod events;
mod tui;

use std::path::PathBuf;

use anyhow::Result;
use tokio::sync::mpsc;

use crate::app::App;
use crate::config::{log_dir, AppConfig, PermissionMode, Verbosity};
use crate::tui::{init_terminal, install_panic_hook, restore_terminal, run_loop};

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

fn apply_cli_overrides(cfg: &mut AppConfig, cwd: &mut PathBuf) -> bool {
    let mut continue_last = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--continue" | "-c" => {
                continue_last = true;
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
                       --cwd <DIR>            Workspace directory (default: current dir)\n\
                       --provider <ID>        Active provider (nvidia_nim, openrouter, openai, gemini, groq, anthropic, custom)\n\
                       --model <MODEL>        Override active model\n\
                       --verbosity <high|medium|low> Tool call verbosity\n\
                       --mode <ask|auto|turbo|plan> Permission mode\n\
                       --import <FILE>        Import a Hydra mobile config JSON file\n\
                       -c, --continue         Resume the most recent saved session\n\
                       -h, --help             Print this help\n\
                       -V, --version          Print version\n",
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
    continue_last
}

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();
    let mut cfg = AppConfig::load();
    let mut cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let continue_last = apply_cli_overrides(&mut cfg, &mut cwd);

    install_panic_hook();
    let mut terminal = init_terminal()?;

    let (app_tx, app_rx) = mpsc::unbounded_channel();
    let mut app = App::new(cwd, cfg, app_tx);
    if continue_last {
        app.resume_latest_session();
    }

    let res = run_loop(&mut terminal, &mut app, app_rx).await;
    restore_terminal();
    res
}
