pub mod anim;
pub mod clipboard;
pub mod file_index;
pub mod mascot;
pub mod syntax;
pub mod text_util;
pub mod theme;
pub mod widgets;
mod input;
pub use input::handle_crossterm_event;

use std::io::{stdout, BufWriter, Stdout, Write};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    EventStream,
};
use crossterm::style::ResetColor;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, BeginSynchronizedUpdate, Clear, ClearType,
    EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::{execute, queue};
use futures_util::StreamExt;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::{Frame, Terminal};
use tokio::sync::mpsc;

use crate::app::{ActiveModal, App, ViewMode};
use crate::events::AppEvent;
use crate::tui::widgets::composer::{composer_height, render_composer};
use crate::tui::widgets::config_modal::{render_config_modal, render_help_modal};
use crate::tui::widgets::header::{render_compact_header, render_startup_box};
use crate::tui::widgets::model_modal::render_model_modal;
use crate::tui::widgets::overlays::{
    render_btw_popup, render_context_modal, render_diff_modal, render_palette_modal,
    render_sessions_modal, render_tasks_modal,
};
use crate::tui::widgets::overlays2::{
    render_commit_modal, render_find_modal, render_mcp_modal, render_plan_modal,
    render_rewind_modal, render_split_pane, render_usage_modal,
};
use crate::tui::widgets::permission_bar::render_permission_bar;
use crate::tui::widgets::provider_modal::render_provider_modal;
use crate::tui::widgets::transcript::{render_transcript, TranscriptCache};

pub type TuiTerminal = Terminal<CrosstermBackend<BufWriter<Stdout>>>;

pub fn init_terminal() -> Result<TuiTerminal> {
    enable_raw_mode()?;
    let mut out = BufWriter::with_capacity(64 * 1024, stdout());
    execute!(
        out,
        EnterAlternateScreen,
        Clear(ClearType::All),
        MoveTo(0, 0),
        EnableMouseCapture,
        EnableBracketedPaste,
        Hide
    )?;
    let backend = CrosstermBackend::new(out);
    let mut term = Terminal::new(backend)?;
    term.hide_cursor()?;
    term.clear()?;
    Ok(term)
}

pub fn restore_terminal() {
    let _ = disable_raw_mode();
    let mut out = stdout();
    let _ = execute!(
        out,
        EndSynchronizedUpdate,
        ResetColor,
        Clear(ClearType::All),
        MoveTo(0, 0),
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableBracketedPaste,
        Show
    );
    let _ = out.flush();
}

pub fn install_panic_hook() {
    let original = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        original(info);
    }));
}

pub fn draw_frame(frame: &mut Frame, app: &mut App, cache: &mut TranscriptCache) {
    let area = frame.area();
    let comp_h = composer_height(app).min(area.height.saturating_sub(4));
    let perm_h = if app.pending_permission.is_some() { 4 } else { 0 };

    match app.view {
        ViewMode::Startup => {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(9),
                    Constraint::Length(perm_h),
                    Constraint::Length(comp_h),
                ])
                .split(area);

            render_startup_box(frame, chunks[0], app);
            if let Some(ref req) = app.pending_permission {
                render_permission_bar(frame, chunks[1], req);
            }
            render_composer(frame, chunks[2], app);
        }
        ViewMode::Chat => {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Min(3),
                    Constraint::Length(perm_h),
                    Constraint::Length(comp_h),
                ])
                .split(area);

            render_compact_header(frame, chunks[0], app);
            if app.split_pane != crate::app::SplitPaneMode::Off && chunks[1].width >= 80 {
                let split = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Percentage(64), Constraint::Percentage(36)])
                    .split(chunks[1]);
                render_transcript(frame, split[0], app, cache);
                render_split_pane(frame, split[1], app);
            } else {
                render_transcript(frame, chunks[1], app, cache);
            }
            if let Some(ref req) = app.pending_permission {
                render_permission_bar(frame, chunks[2], req);
            }
            render_composer(frame, chunks[3], app);
        }
    }

    // Track clickable row of media attachment strip above composer
    app.media_strip_row = if !app.pending_images.is_empty() {
        Some(area.height.saturating_sub(comp_h))
    } else {
        None
    };

    match app.modal {
        ActiveModal::None => {}
        ActiveModal::Providers => render_provider_modal(frame, area, app),
        ActiveModal::Models => render_model_modal(frame, area, app),
        ActiveModal::Config => render_config_modal(frame, area, app),
        ActiveModal::Help => render_help_modal(frame, area, app),
        ActiveModal::Sessions => render_sessions_modal(frame, area, app),
        ActiveModal::Diff => render_diff_modal(frame, area, app),
        ActiveModal::Tasks => render_tasks_modal(frame, area, app),
        ActiveModal::Context => render_context_modal(frame, area, app),
        ActiveModal::Palette => render_palette_modal(frame, area, app),
        ActiveModal::Usage => render_usage_modal(frame, area, app),
        ActiveModal::Commit => render_commit_modal(frame, area, app),
        ActiveModal::Plan => render_plan_modal(frame, area, app),
        ActiveModal::Rewind => render_rewind_modal(frame, area, app),
        ActiveModal::Mcp => render_mcp_modal(frame, area, app),
        ActiveModal::Find => render_find_modal(frame, area, app),
    }

    // Floating `/btw` popup stays visible even over active chat
    if app.modal == ActiveModal::None {
        render_btw_popup(frame, area, app);
    }
}

pub async fn run_loop(
    terminal: &mut TuiTerminal,
    app: &mut App,
    mut app_rx: mpsc::UnboundedReceiver<AppEvent>,
) -> Result<()> {
    let mut reader = EventStream::new();
    let mut cache = TranscriptCache::default();
    let mut dirty = true;

    loop {
        if dirty {
            // Atomic synchronized frame commit (DEC mode 2026) with 64KB BufWriter:
            // eliminates cursor jumping, tearing, and mid-frame flicker on Windows Terminal / ConPTY.
            let _ = queue!(terminal.backend_mut(), BeginSynchronizedUpdate, Hide);
            terminal.draw(|f| draw_frame(f, app, &mut cache))?;
            let _ = queue!(terminal.backend_mut(), EndSynchronizedUpdate);
            let _ = terminal.backend_mut().flush();
            dirty = false;
        }

        if app.exit_requested {
            if !app.is_working {
                app.should_quit = true;
            } else if let Some(deadline) = app.exit_deadline {
                if Instant::now() >= deadline {
                    app.finish_interrupted_turn_and_persist();
                    app.should_quit = true;
                }
            }
        }

        if app.should_quit {
            break;
        }

        let mut wake_after = app
            .anim
            .next_wake_delay(app.is_working, app.modal != ActiveModal::None);
        if app.exit_requested {
            if let Some(deadline) = app.exit_deadline {
                let rem = deadline.saturating_duration_since(Instant::now());
                wake_after = wake_after.min(rem.max(Duration::from_millis(16)));
            }
        }
        let sleep = tokio::time::sleep(wake_after);
        tokio::pin!(sleep);

        tokio::select! {
            _ = &mut sleep => {
                if app.anim.advance(Instant::now(), app.is_working) || app.is_working {
                    dirty = true;
                }
            }
            maybe_in = reader.next() => {
                match maybe_in {
                    Some(Ok(ev)) => {
                        handle_crossterm_event(app, ev);
                        dirty = true;
                    }
                    Some(Err(_)) => {}
                    None => break,
                }
            }
            Some(ev) = app_rx.recv() => {
                dispatch_app_event(app, ev);
                dirty = true;
            }
        }

        // Coalesce burst events (e.g. fast SSE token streams or paste) before drawing again
        while let Ok(ev) = app_rx.try_recv() {
            dispatch_app_event(app, ev);
            dirty = true;
        }
        // Only advance animation clock on tick/working frames, never needlessly after every keystroke
        if app.is_working && app.anim.advance(Instant::now(), app.is_working) {
            dirty = true;
        }
    }

    Ok(())
}

fn dispatch_app_event(app: &mut App, ev: AppEvent) {
    match ev {
        AppEvent::Agent(ae) => app.handle_agent_event(ae),
        AppEvent::Provider(pe) => app.handle_provider_event(pe),
        AppEvent::CommitGenerated(res) => {
            app.commit.loading = false;
            match res {
                Ok(msg) => {
                    app.commit.message = msg;
                    app.commit.error = None;
                }
                Err(e) => {
                    app.commit.error = Some(e);
                }
            }
        }
        AppEvent::McpProbed(statuses) => {
            app.mcp_probing = false;
            app.mcp_statuses = statuses;
        }
        AppEvent::VerifyFinished { passed, output, cmd } => {
            if passed {
                app.verify_retries = 0;
                app.anim.show_toast(
                    format!("✓ Verify passed: {cmd}"),
                    crate::tui::anim::ToastLevel::Success,
                    Duration::from_secs(2),
                );
                app.log_slash_echo("/verify", format!("✓ `{cmd}` passed"));
            } else {
                app.log_slash_echo("/verify", format!("✗ `{cmd}` failed — sending errors to agent"));
                let snippet: String = output.chars().take(3500).collect();
                app.send_programmatic_prompt(format!(
                    "Auto-verify command `{cmd}` failed with:\n```\n{snippet}\n```\nPlease fix the errors cleanly."
                ));
            }
        }
        AppEvent::CompactFinished {
            compacted,
            before,
            after,
            used_llm,
        } => {
            if after >= before {
                app.log_slash_echo("/compact", "Nothing to compact yet.");
            } else {
                app.history = compacted;
                app.context_tokens = after;
                let mode = if used_llm { "LLM" } else { "fast" };
                app.log_slash_echo(
                    "/compact",
                    format!("Compacted context ({mode}): {before} → {after} est. tokens"),
                );
                app.anim.show_toast(
                    format!("Compacted ({mode}): {before} → {after}"),
                    crate::tui::anim::ToastLevel::Success,
                    Duration::from_secs(2),
                );
            }
        }
        AppEvent::PromptEnhanced(res) => {
            app.enhancing_prompt = false;
            match res {
                Ok(better) => {
                    app.composer.text = better;
                    app.composer.cursor = app.composer.text.len();
                    app.anim.show_toast(
                        "Prompt enhanced (Alt+E)",
                        crate::tui::anim::ToastLevel::Success,
                        Duration::from_secs(2),
                    );
                }
                Err(e) => {
                    app.anim.show_toast(
                        format!("Enhance failed: {e}"),
                        crate::tui::anim::ToastLevel::Error,
                        Duration::from_secs(3),
                    );
                }
            }
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::message::{ToolCallEntry, ToolStatus, TranscriptKind, Usage};
    use crate::config::{AppConfig, Verbosity};
    use ratatui::backend::TestBackend;
    use std::path::PathBuf;

    fn make_test_app() -> App {
        let (tx, _rx) = mpsc::unbounded_channel();
        let cfg = AppConfig {
            animations_enabled: false,
            ..Default::default()
        };
        App::new(PathBuf::from(r"C:\Users\User\Documents\GitHub\AgenticHydraCLI"), cfg, tx)
    }

    fn buffer_text(term: &Terminal<TestBackend>) -> String {
        let buf = term.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_startup_box_and_agy_slash_dropdown() {
        let mut app = make_test_app();
        app.composer.insert_str("/");
        let backend = TestBackend::new(100, 30);
        let mut term = Terminal::new(backend).unwrap();
        let mut cache = TranscriptCache::default();
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();

        let text = buffer_text(&term);
        assert!(text.contains("AgenticHydraCLI"));
        assert!(text.contains("NVIDIA NIM"));
        assert!(text.contains("ctx 0%"));
        assert!(text.contains("/providers"));
        assert!(text.contains("↓ "));
        assert!(text.contains("Navigate"));
        assert!(text.contains("Complete"));
    }

    #[test]
    fn toggles_high_and_low_verbosity_tool_rendering() {
        let mut app = make_test_app();
        app.view = ViewMode::Chat;
        app.push_item(TranscriptKind::UserPrompt {
            text: "inspect repo".into(),
            timestamp: "1:02 AM".into(),
            attached_summary: None,
        });
        app.push_item(TranscriptKind::ToolGroup {
            calls: vec![
                ToolCallEntry {
                    call_id: "1".into(),
                    tool_name: "Read".into(),
                    args_preview: "src/main.rs".into(),
                    args_raw: "{}".into(),
                    status: ToolStatus::Success,
                    output: "fn main() {}".into(),
                    diff: None,
                    started_at: Instant::now(),
                    elapsed: Some(Duration::from_millis(120)),
                },
                ToolCallEntry {
                    call_id: "2".into(),
                    tool_name: "Read".into(),
                    args_preview: "src/app.rs".into(),
                    args_raw: "{}".into(),
                    status: ToolStatus::Success,
                    output: "struct App".into(),
                    diff: None,
                    started_at: Instant::now(),
                    elapsed: Some(Duration::from_millis(120)),
                },
                ToolCallEntry {
                    call_id: "3".into(),
                    tool_name: "Edit".into(),
                    args_preview: "src/main.rs".into(),
                    args_raw: "{}".into(),
                    status: ToolStatus::Success,
                    output: "ok".into(),
                    diff: None,
                    started_at: Instant::now(),
                    elapsed: Some(Duration::from_millis(200)),
                },
            ],
            expanded: false,
        });
        app.push_item(TranscriptKind::UsageSummary {
            usage: Usage {
                input_tokens: 12_400,
                output_tokens: 688,
                thinking_tokens: 469,
                cache_read_tokens: 0,
                cache_creation_tokens: 0,
            },
            elapsed: Some(Duration::from_millis(1800)),
            tok_per_sec: Some(64.2),
            timestamp: "1:02 AM".into(),
        });
        app.push_item(TranscriptKind::SlashEcho {
            command: "/config".into(),
            note: "Exited /config command".into(),
        });

        let backend = TestBackend::new(110, 30);
        let mut term = Terminal::new(backend).unwrap();
        let mut cache = TranscriptCache::default();

        // High verbosity: individual tool lines, NO timestamp in user prompt
        app.config.verbosity = Verbosity::High;
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let high = buffer_text(&term);
        assert!(high.contains("Read(src/main.rs)"));
        assert!(high.contains("Edit(src/main.rs)"));
        assert!(!high.contains("[1:02 AM] inspect repo"));

        // Medium verbosity: consolidated human-readable verbs ("2 Read, 1 Edited")
        app.config.verbosity = Verbosity::Medium;
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let med = buffer_text(&term);
        assert!(med.contains("2 Read, 1 Edited"));

        // Low verbosity: all tool calls inline on one single line + human-readable timestamp
        app.config.verbosity = Verbosity::Low;
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let low = buffer_text(&term);
        assert!(low.contains("Read(src/main.rs)"));
        assert!(low.contains("Edit(src/main.rs)"));
        assert!(low.contains("12.4k in | 688 out | 469 thinking | 64.2 tok/s | 2s | 1:02 AM"));
        assert!(low.contains("Exited /config command"));
    }

    #[test]
    fn renders_agy_config_dialog_and_media_strip() {
        let mut app = make_test_app();
        app.pending_images.push(crate::agent::message::ImageAttachment {
            id: 1,
            label: "[Image 1]".into(),
            source_desc: "clipboard".into(),
            mime_type: "image/png".into(),
            bytes_len: 93 * 1024,
            width: 1280,
            height: 720,
            base64_data: "AAAA".into(),
        });
        app.composer.insert_str("look at [Image 1]");

        let backend = TestBackend::new(100, 32);
        let mut term = Terminal::new(backend).unwrap();
        let mut cache = TranscriptCache::default();

        // Check media attachment strip & inline [Image 1] above composer
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let comp_text = buffer_text(&term);
        assert!(comp_text.contains("1 media attached (clipboard, 93 KB, image/png)"));
        assert!(comp_text.contains("[Image 1]"));

        // Check AGY Settings dialog
        app.modal = ActiveModal::Config;
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let modal_text = buffer_text(&term);
        assert!(modal_text.contains("Settings"));
        assert!(modal_text.contains("Search:"));
        assert!(modal_text.contains("Agent Mode"));
        assert!(modal_text.contains("Clear Search/Exit"));
    }

    #[test]
    fn renders_providers_modal_with_nvidia_nim() {
        let mut app = make_test_app();
        app.open_providers_modal(None);
        let backend = TestBackend::new(100, 32);
        let mut term = Terminal::new(backend).unwrap();
        let mut cache = TranscriptCache::default();
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();

        let text = buffer_text(&term);
        assert!(text.contains("Providers"));
        assert!(text.contains("NVIDIA NIM"));
        assert!(text.contains("NVIDIA_API_KEY"));
        assert!(text.contains("OpenRouter"));
        assert!(text.contains("Anthropic"));
    }

    #[test]
    fn renders_new_power_overlays_and_btw_popup() {
        let mut app = make_test_app();
        let backend = TestBackend::new(100, 32);
        let mut term = Terminal::new(backend).unwrap();
        let mut cache = TranscriptCache::default();

        // Command palette
        app.open_palette_modal();
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let pal = buffer_text(&term);
        assert!(pal.contains("Command Palette (Ctrl+K)"));
        assert!(pal.contains("/commit"));
        assert!(pal.contains("/usage"));
        assert!(pal.contains("/plan"));

        // Context breakdown
        app.modal = ActiveModal::Context;
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let ctx = buffer_text(&term);
        assert!(ctx.contains("Context Budget Breakdown"));
        assert!(ctx.contains("Free Budget"));

        // Floating /btw popup
        app.modal = ActiveModal::None;
        app.btw = Some(crate::app::BtwState {
            question: "what port?".into(),
            answer: "Port 11434 for Ollama.".into(),
            loading: false,
            error: false,
        });
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let btw = buffer_text(&term);
        assert!(btw.contains("/btw"));
        assert!(btw.contains("Port 11434"));

        // /usage modal + /split pane
        app.btw = None;
        app.split_pane = crate::app::SplitPaneMode::Context;
        app.modal = ActiveModal::Usage;
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let usage = buffer_text(&term);
        assert!(usage.contains("Usage & Quota Tracker"));
        assert!(usage.contains("7-Day Sparkline"));

        // /commit modal
        app.modal = ActiveModal::Commit;
        app.commit.message = "feat: add /usage and smart /commit".into();
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let commit = buffer_text(&term);
        assert!(commit.contains("Smart Commit"));
        assert!(commit.contains("feat: add /usage"));

        // Syntax highlighter sanity check
        let hi = crate::tui::syntax::highlight_code_line("fn main() { let x = 42; }", "rs", "");
        assert!(hi.spans.len() > 4);
    }

    #[test]
    fn renders_inline_working_indicator_with_50_word_bank() {
        assert_eq!(crate::tui::anim::WORKING_WORDS.len(), 50);

        let mut app = make_test_app();
        app.view = ViewMode::Chat;
        app.is_working = true;
        app.anim.enabled = true;
        app.anim.working_word_idx = 0; // "Discombobulating"
        app.turn_started_at = Some(Instant::now());
        app.push_item(crate::agent::message::TranscriptKind::UserPrompt {
            text: "build login page".into(),
            attached_summary: None,
            timestamp: "3:27 PM".into(),
        });

        let backend = TestBackend::new(100, 24);
        let mut term = Terminal::new(backend).unwrap();
        let mut cache = TranscriptCache::default();
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();

        let text = buffer_text(&term);
        assert!(text.contains("Discombobulating…"));
        assert!(text.contains("esc to cancel"));
        assert!(!text.contains("discombobulating"));

        // Disabling working words falls back to static "Working…"
        app.anim.enabled = true;
        app.anim.parts.working_words = false;
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        assert!(buffer_text(&term).contains("Working…"));

        // Running tool renders cleanly with blinking yellow filled/outline dot (no "Running…"/"Editing…" text)
        app.anim.spinner_tick = 0;
        app.push_item(crate::agent::message::TranscriptKind::ToolGroup {
            calls: vec![crate::agent::message::ToolCallEntry {
                call_id: "e1".into(),
                tool_name: "Edit".into(),
                args_preview: "index.html".into(),
                args_raw: "{}".into(),
                status: crate::agent::message::ToolStatus::Running,
                output: String::new(),
                diff: None,
                started_at: Instant::now(),
                elapsed: None,
            }],
            expanded: false,
        });
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let blink_filled = buffer_text(&term);
        assert!(blink_filled.contains("● Edit(index.html)"));
        assert!(!blink_filled.contains("Editing index.html…"));

        app.anim.spinner_tick = 8; // toggles to outline yellow circle
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let blink_outline = buffer_text(&term);
        assert!(blink_outline.contains("○ Edit(index.html)"));

        // Fine-tune toggle: hide collapsed tool args
        app.config.tool_display.show_args = false;
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        assert!(buffer_text(&term).contains("○ Edit"));
        assert!(!buffer_text(&term).contains("Edit(index.html)"));
    }

    #[test]
    fn low_verbosity_hides_thinking_and_merges_tools_and_thinking_collapses_top() {
        let mut app = make_test_app();
        app.view = ViewMode::Chat;
        app.config.verbosity = Verbosity::Low;
        app.push_item(crate::agent::message::TranscriptKind::ToolGroup {
            calls: vec![crate::agent::message::ToolCallEntry {
                call_id: "a1".into(),
                tool_name: "Read".into(),
                args_preview: "C:\\Users\\User\\Downloads\\hydratest\\very\\long\\path.txt".into(),
                args_raw: "{}".into(),
                status: crate::agent::message::ToolStatus::Success,
                output: String::new(),
                diff: None,
                started_at: Instant::now(),
                elapsed: None,
            }],
            expanded: false,
        });
        let long_thought = (1..=16)
            .map(|i| format!("thought line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        app.push_item(crate::agent::message::TranscriptKind::Thinking {
            text: long_thought,
            started_at: Instant::now(),
            elapsed: Some(Duration::from_secs(2)),
            tokens: 120,
            expanded: true,
            done: true,
        });
        app.push_item(crate::agent::message::TranscriptKind::ToolGroup {
            calls: vec![crate::agent::message::ToolCallEntry {
                call_id: "a2".into(),
                tool_name: "Edit".into(),
                args_preview: "index.html".into(),
                args_raw: "{}".into(),
                status: crate::agent::message::ToolStatus::Success,
                output: String::new(),
                diff: None,
                started_at: Instant::now(),
                elapsed: None,
            }],
            expanded: false,
        });

        let backend = TestBackend::new(110, 24);
        let mut term = Terminal::new(backend).unwrap();
        let mut cache = TranscriptCache::default();
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let low = buffer_text(&term);
        assert!(!low.contains("Thought for"));
        assert!(!low.contains("thought line 16"));
        // Both tool calls merged on the SAME line with expanded path!
        assert!(low.lines().any(|l| l.contains("Read(") && l.contains("Edit(index.html)")));

        // High verbosity: thinking collapses TOP and shows BOTTOM-most lines
        app.config.verbosity = Verbosity::High;
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let high = buffer_text(&term);
        assert!(high.contains("earlier lines"));
        assert!(!high.contains("thought line 1\n"));
        assert!(high.contains("thought line 16"));
    }

    #[test]
    fn model_switch_echoes_from_and_to_models() {
        let mut app = make_test_app();
        let pid = app.config.active_provider.clone();
        app.config.set_provider_model(&pid, "model-alpha".into());
        app.view = ViewMode::Chat;
        app.modal = ActiveModal::Models;
        app.last_slash_opened = Some("/model".into());
        app.model_modal.models = vec!["model-alpha".into(), "model-beta".into()];
        app.model_modal.selected_idx = 1;

        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        handle_crossterm_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        );

        assert_eq!(app.modal, ActiveModal::None);
        assert_eq!(app.active_model(), "model-beta");
        let last = app.transcript.last().expect("expected slash echo");
        match &last.kind {
            crate::agent::message::TranscriptKind::SlashEcho { command, note } => {
                assert_eq!(command, "/model");
                assert_eq!(note, "Switched model from model-alpha to model-beta");
            }
            other => panic!("expected SlashEcho, got {other:?}"),
        }
    }

    #[test]
    fn exit_while_running_cancels_saves_partial_context_and_quits() {
        let mut app = make_test_app();
        app.session_id = format!("test_exit_running_{}", std::process::id());
        app.view = ViewMode::Chat;
        app.is_working = true;
        let token = tokio_util::sync::CancellationToken::new();
        app.cancel_token = Some(token.clone());
        app.history
            .push(crate::agent::message::ChatMessage::user("build app"));
        app.push_item(crate::agent::message::TranscriptKind::UserPrompt {
            text: "build app".into(),
            attached_summary: None,
            timestamp: "4:50 PM".into(),
        });
        app.push_item(crate::agent::message::TranscriptKind::AssistantText {
            text: "Partial streamed reply".into(),
            streaming: true,
        });

        // First /exit cancels active turn and waits briefly for TurnFinished.
        app.execute_slash("/exit");
        assert!(token.is_cancelled());
        assert!(app.exit_requested);
        assert!(!app.should_quit);

        // Simulated TurnFinished saves partial assistant reply into history and quits.
        let history = app.history.clone();
        app.handle_agent_event(crate::events::AgentEvent::TurnFinished {
            cancelled: true,
            history,
            allowed_tools: std::collections::HashSet::new(),
        });
        assert!(app.should_quit);
        assert!(!app.is_working);
        assert!(app
            .history
            .iter()
            .any(|m| m.content.contains("Partial streamed reply")));

        // Verify session file was persisted cleanly and clean it up.
        let path = crate::config::sessions::sessions_dir().join(format!("{}.json", app.session_id));
        assert!(path.exists(), "expected session file to be saved on /exit");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn model_probe_highlights_scrolls_and_marks_hidden() {
        let mut app = make_test_app();
        let pid = app.config.active_provider.clone();
        app.modal = ActiveModal::Models;
        app.model_modal.testing = true;
        app.model_modal.models = vec![
            "vendor/alpha".into(),
            "vendor/beta".into(),
            "vendor/gamma".into(),
        ];
        app.model_modal.probe_total = 3;

        app.handle_provider_event(crate::events::ProviderEvent::ModelProbeStarted {
            provider_id: pid.clone(),
            model: "vendor/beta".into(),
        });
        assert_eq!(app.model_modal.selected_idx, 1);
        assert!(app.model_modal.probing_models.contains("vendor/beta"));

        let backend = TestBackend::new(90, 20);
        let mut term = Terminal::new(backend).unwrap();
        let mut cache = TranscriptCache::default();
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let rendered = buffer_text(&term);
        assert!(rendered.contains("testing…"));

        app.handle_provider_event(crate::events::ProviderEvent::ModelProbeResult {
            provider_id: pid.clone(),
            model: "vendor/beta".into(),
            result: crate::events::ModelProbeResult::Failed("timeout 20s".into()),
        });
        assert!(app.config.is_model_hidden(&pid, "vendor/beta"));
        assert!(!app.model_modal.probing_models.contains("vendor/beta"));
        // Stays visible during the active sweep so rows don't jump around.
        assert!(app.filtered_model_modal().contains(&"vendor/beta".to_string()));
        // Hidden once the sweep completes.
        app.handle_provider_event(crate::events::ProviderEvent::ModelProbeFinished {
            provider_id: pid.clone(),
            ok_count: 0,
            failed_count: 1,
            rate_limited_count: 0,
        });
        assert!(!app.filtered_model_modal().contains(&"vendor/beta".to_string()));
    }

    #[test]
    fn multiedit_renders_as_individual_edit_calls() {
        let mut app = make_test_app();
        app.view = ViewMode::Chat;
        app.config.verbosity = Verbosity::High;
        app.push_item(crate::agent::message::TranscriptKind::ToolGroup {
            calls: vec![crate::agent::message::ToolCallEntry {
                call_id: "me1".into(),
                tool_name: "MultiEdit".into(),
                args_preview: "index.html (2 edits)".into(),
                args_raw: r#"{"path":"src/index.html","edits":[{"old_string":"a","new_string":"b"},{"old_string":"c","new_string":"d"}]}"#.into(),
                status: crate::agent::message::ToolStatus::Success,
                output: "Applied 2 edits".into(),
                diff: Some("-a\n+b\n-c\n+d\n".into()),
                started_at: Instant::now(),
                elapsed: Some(Duration::from_millis(20)),
            }],
            expanded: false,
        });

        let backend = TestBackend::new(100, 20);
        let mut term = Terminal::new(backend).unwrap();
        let mut cache = TranscriptCache::default();
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let high = buffer_text(&term);
        assert!(!high.contains("MultiEdit"));
        assert_eq!(high.matches("Edit(index.html)").count(), 2);

        app.config.verbosity = Verbosity::Medium;
        term.draw(|f| draw_frame(f, &mut app, &mut cache)).unwrap();
        let med = buffer_text(&term);
        assert!(med.contains("2 Edited"));
    }

    #[test]
    fn permission_change_mid_task_applies_instantly() {
        use crate::config::PermissionMode;
        let mut app = make_test_app();
        app.config.permission_mode = PermissionMode::Ask;
        app.is_working = true;
        let (mode_tx, mode_rx) = tokio::sync::watch::channel(PermissionMode::Ask);
        app.live_mode_tx = Some(mode_tx);
        let (resp_tx, mut resp_rx) = tokio::sync::oneshot::channel();
        app.pending_permission = Some(crate::events::PermissionRequest {
            tool_name: "Edit".into(),
            preview: "index.html".into(),
            respond_to: resp_tx,
        });

        app.execute_slash("/mode turbo");
        assert_eq!(*mode_rx.borrow(), PermissionMode::Turbo);
        assert!(app.pending_permission.is_none());
        assert_eq!(
            resp_rx.try_recv().unwrap(),
            crate::events::PermissionDecision::AllowOnce
        );

        let (resp_tx2, mut resp_rx2) = tokio::sync::oneshot::channel();
        app.pending_permission = Some(crate::events::PermissionRequest {
            tool_name: "Edit".into(),
            preview: "index.html".into(),
            respond_to: resp_tx2,
        });
        app.execute_slash("/mode plan");
        assert_eq!(*mode_rx.borrow(), PermissionMode::Plan);
        assert_eq!(
            resp_rx2.try_recv().unwrap(),
            crate::events::PermissionDecision::Deny
        );
    }
}
