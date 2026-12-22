pub mod anim;
pub mod clipboard;
pub mod file_index;
pub mod mascot;
pub mod syntax;
pub mod text_util;
pub mod theme;
pub mod widgets;

use std::io::{stdout, BufWriter, Stdout, Write};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event as CrosstermEvent, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
    MouseEventKind,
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

use crate::app::{ActiveModal, App, ProviderField, ViewMode};
use crate::config::providers::PROVIDER_PRESETS;
use crate::events::{AppEvent, PermissionDecision};
use crate::tui::widgets::composer::{composer_height, render_composer, MAX_DROPDOWN_VISIBLE};
use crate::tui::widgets::config_modal::{
    cycle_setting, filtered_settings, render_config_modal, render_help_modal,
};
use crate::tui::widgets::header::{render_compact_header, render_startup_box};
use crate::tui::widgets::model_modal::render_model_modal;
use crate::tui::widgets::overlays::{
    build_palette_entries, render_btw_popup, render_context_modal, render_diff_modal,
    render_palette_modal, render_sessions_modal, render_tasks_modal, PaletteAction,
};
use crate::tui::widgets::overlays2::{
    render_commit_modal, render_mcp_modal, render_plan_modal, render_rewind_modal,
    render_split_pane, render_usage_modal,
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

        if app.should_quit {
            break;
        }

        let wake_after = app
            .anim
            .next_wake_delay(app.is_working, app.modal != ActiveModal::None);
        let sleep = tokio::time::sleep(wake_after);
        tokio::pin!(sleep);

        tokio::select! {
            _ = &mut sleep => {
                if app.anim.advance(Instant::now(), app.is_working) {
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
    }
}

pub fn handle_crossterm_event(app: &mut App, ev: CrosstermEvent) {
    match ev {
        CrosstermEvent::Key(key) => {
            // Crucial Windows ConPTY fix: ignore key release events so chars never double-fire
            if key.kind == KeyEventKind::Release {
                return;
            }
            handle_key(app, key);
        }
        CrosstermEvent::Paste(text) => {
            handle_paste(app, &text);
        }
        CrosstermEvent::Mouse(mouse) => match mouse.kind {
            MouseEventKind::ScrollUp => {
                app.scroll_from_bottom = (app.scroll_from_bottom + 3).min(app.max_scroll);
            }
            MouseEventKind::ScrollDown => {
                app.scroll_from_bottom = app.scroll_from_bottom.saturating_sub(3);
            }
            MouseEventKind::Down(crossterm::event::MouseButton::Left) if app.modal == ActiveModal::None => {
                // Click-to-expand media attachment strip
                if app.media_strip_row == Some(mouse.row) && !app.pending_images.is_empty() {
                    app.media_expanded = !app.media_expanded;
                } else if let Some(&(_, item_id)) = app.click_rows.iter().find(|(r, _)| *r == mouse.row) {
                    app.toggle_item_by_id(item_id);
                }
            }
            _ => {}
        },
        CrosstermEvent::Resize(_, _) => {}
        _ => {}
    }
}

fn handle_paste(app: &mut App, text: &str) {
    let clean = text.replace("\r\n", "\n").replace('\r', "\n");
    match app.modal {
        ActiveModal::None => {
            if let Some(img) = crate::tui::clipboard::try_load_image_file(&clean, app.next_image_id) {
                app.attach_image(img);
            } else {
                app.composer.insert_str(&clean);
            }
        }
        ActiveModal::Providers => {
            let single = clean.replace('\n', "");
            match app.provider_modal.field {
                ProviderField::ApiKey => {
                    app.provider_modal.api_key_input.push_str(&single);
                    app.provider_modal.dirty_key = true;
                }
                ProviderField::BaseUrl => app.provider_modal.base_url_input.push_str(&single),
                ProviderField::Model => app.provider_modal.model_input.push_str(&single),
            }
        }
        ActiveModal::Models => {
            app.model_modal.query.push_str(&clean.replace('\n', ""));
            app.model_modal.selected_idx = 0;
        }
        ActiveModal::Config => {
            app.config_search.push_str(&clean.replace('\n', ""));
            app.config_selected_idx = 0;
        }
        _ => {}
    }
}

fn handle_key(app: &mut App, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    // Inline permission prompt intercepts y/a/n/esc when visible
    if app.pending_permission.is_some() && app.modal == ActiveModal::None {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                app.respond_permission(PermissionDecision::AllowOnce);
                return;
            }
            KeyCode::Char('a') | KeyCode::Char('A') => {
                app.respond_permission(PermissionDecision::AllowSession);
                return;
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                app.respond_permission(PermissionDecision::Deny);
                return;
            }
            _ => return,
        }
    }

    // Global Ctrl+C handling
    if ctrl && key.code == KeyCode::Char('c') {
        if app.is_working {
            app.cancel_turn();
            return;
        }
        if app.modal != ActiveModal::None {
            app.close_modal();
            return;
        }
        let now = Instant::now();
        if let Some(prev) = app.last_ctrl_c {
            if now.duration_since(prev) < Duration::from_secs(2) {
                app.should_quit = true;
                return;
            }
        }
        app.last_ctrl_c = Some(now);
        app.anim.show_toast(
            "Press Ctrl+C again to exit",
            crate::tui::anim::ToastLevel::Warn,
            Duration::from_secs(2),
        );
        return;
    }

    // Modal key routers
    match app.modal {
        ActiveModal::Providers => {
            handle_providers_key(app, key, ctrl);
            return;
        }
        ActiveModal::Models => {
            handle_models_key(app, key, ctrl);
            return;
        }
        ActiveModal::Config => {
            handle_config_key(app, key);
            return;
        }
        ActiveModal::Help => {
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                app.close_modal();
            }
            return;
        }
        ActiveModal::Sessions => {
            handle_sessions_key(app, key, ctrl);
            return;
        }
        ActiveModal::Diff => {
            handle_diff_key(app, key);
            return;
        }
        ActiveModal::Tasks => {
            handle_tasks_key(app, key);
            return;
        }
        ActiveModal::Context => {
            if key.code == KeyCode::Esc {
                app.close_modal();
            } else if matches!(key.code, KeyCode::Char('p') | KeyCode::Char('P')) {
                app.prune_tool_outputs();
            }
            return;
        }
        ActiveModal::Palette => {
            handle_palette_key(app, key, ctrl);
            return;
        }
        ActiveModal::Usage => {
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                app.close_modal();
            }
            return;
        }
        ActiveModal::Commit => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Enter => app.execute_staged_commit(),
                KeyCode::Char('s') | KeyCode::Char('S') => app.stage_all_and_draft_commit(),
                KeyCode::Char('r') | KeyCode::Char('R') => app.start_commit_draft(),
                _ => {}
            }
            return;
        }
        ActiveModal::Plan => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Enter if !app.plan_steps.is_empty() => {
                    let checklist: String = app
                        .plan_steps
                        .iter()
                        .enumerate()
                        .map(|(i, (s, _))| format!("{}. {s}", i + 1))
                        .collect::<Vec<_>>()
                        .join("\n");
                    app.config.permission_mode = crate::config::PermissionMode::Auto;
                    app.modal = ActiveModal::None;
                    app.send_programmatic_prompt(format!(
                        "Plan approved! Execute these steps now:\n{checklist}"
                    ));
                }
                _ => {}
            }
            return;
        }
        ActiveModal::Rewind => {
            let len = app.checkpoints.len();
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Up if len > 0 => {
                    app.rewind_selected = if app.rewind_selected == 0 { len - 1 } else { app.rewind_selected - 1 };
                }
                KeyCode::Down if len > 0 => {
                    app.rewind_selected = (app.rewind_selected + 1) % len;
                }
                KeyCode::Enter if len > 0 => {
                    let idx = app.rewind_selected.min(len - 1);
                    app.rewind_to_checkpoint(idx);
                }
                KeyCode::Char('f') | KeyCode::Char('F') if len > 0 => {
                    let idx = app.rewind_selected.min(len - 1);
                    app.fork_current_session(Some(idx));
                }
                _ => {}
            }
            return;
        }
        ActiveModal::Mcp => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Char('r') | KeyCode::Char('R') => app.trigger_mcp_probe(),
                _ => {}
            }
            return;
        }
        ActiveModal::None => {}
    }

    // Global shortcuts when no modal is open
    if alt && key.code == KeyCode::Char('v') {
        app.toggle_verbosity();
        return;
    }

    if alt && matches!(key.code, KeyCode::Char('q') | KeyCode::Char('Q')) {
        app.pop_queued_message();
        return;
    }

    if ctrl {
        match key.code {
            KeyCode::Char('y') => {
                app.copy_last_assistant();
                return;
            }
            KeyCode::Char('k') => {
                app.open_palette_modal();
                return;
            }
            KeyCode::Char('v') => {
                // Smart Ctrl+V: attach clipboard image if present, otherwise toggle verbosity
                if let Some(img) = crate::tui::clipboard::try_read_clipboard_image(app.next_image_id) {
                    app.attach_image(img);
                } else {
                    app.toggle_verbosity();
                }
                return;
            }
            KeyCode::Char('x') => {
                app.remove_last_image();
                return;
            }
            KeyCode::Char('o') => {
                app.toggle_expand_all_or_latest();
                return;
            }
            KeyCode::Char('p') => {
                app.open_providers_modal(None);
                return;
            }
            KeyCode::Char('l') => {
                app.execute_slash("/clear");
                return;
            }
            _ => {}
        }
    }

    if key.code == KeyCode::BackTab || (shift && key.code == KeyCode::Tab) {
        app.cycle_permission_mode();
        return;
    }

    // Composer & dropdown keys
    match key.code {
        KeyCode::Esc => {
            if app.btw.is_some() {
                app.btw = None;
            } else if app.is_working {
                app.cancel_turn();
            } else if app.composer.slash_dropdown_open() || app.cd_dropdown_open() {
                app.composer.clear();
                app.cd_selected = 0;
                app.cd_scroll = 0;
            } else if app.at_dropdown_open() {
                if let Some((at_pos, cursor, _)) = app.active_at_span() {
                    app.composer.text.drain(at_pos..cursor);
                    app.composer.cursor = at_pos;
                }
            }
        }
        KeyCode::Up => {
            if app.composer.slash_dropdown_open() {
                app.composer.slash_prev(MAX_DROPDOWN_VISIBLE);
            } else if app.cd_dropdown_open() {
                let len = app.cd_completions().len();
                if len > 0 {
                    app.cd_selected = if app.cd_selected == 0 {
                        len - 1
                    } else {
                        app.cd_selected - 1
                    };
                    if app.cd_selected < app.cd_scroll {
                        app.cd_scroll = app.cd_selected;
                    } else if app.cd_selected >= app.cd_scroll + MAX_DROPDOWN_VISIBLE {
                        app.cd_scroll = app.cd_selected + 1 - MAX_DROPDOWN_VISIBLE;
                    }
                }
            } else if app.at_dropdown_open() {
                let len = app.filtered_at_files().len();
                if len > 0 {
                    app.at_selected = if app.at_selected == 0 {
                        len - 1
                    } else {
                        app.at_selected - 1
                    };
                    if app.at_selected < app.at_scroll {
                        app.at_scroll = app.at_selected;
                    } else if app.at_selected >= app.at_scroll + MAX_DROPDOWN_VISIBLE {
                        app.at_scroll = app.at_selected + 1 - MAX_DROPDOWN_VISIBLE;
                    }
                }
            } else if !app.composer.history.is_empty() {
                let next_idx = match app.composer.history_idx {
                    None => {
                        app.composer.history_draft = app.composer.text.clone();
                        app.composer.history.len() - 1
                    }
                    Some(0) => 0,
                    Some(i) => i - 1,
                };
                app.composer.history_idx = Some(next_idx);
                app.composer.text = app.composer.history[next_idx].clone();
                app.composer.cursor = app.composer.text.len();
            }
        }
        KeyCode::Down => {
            if app.composer.slash_dropdown_open() {
                app.composer.slash_next(MAX_DROPDOWN_VISIBLE);
            } else if app.cd_dropdown_open() {
                let len = app.cd_completions().len();
                if len > 0 {
                    app.cd_selected = (app.cd_selected + 1) % len;
                    if app.cd_selected < app.cd_scroll {
                        app.cd_scroll = app.cd_selected;
                    } else if app.cd_selected >= app.cd_scroll + MAX_DROPDOWN_VISIBLE {
                        app.cd_scroll = app.cd_selected + 1 - MAX_DROPDOWN_VISIBLE;
                    }
                }
            } else if app.at_dropdown_open() {
                let len = app.filtered_at_files().len();
                if len > 0 {
                    app.at_selected = (app.at_selected + 1) % len;
                    if app.at_selected < app.at_scroll {
                        app.at_scroll = app.at_selected;
                    } else if app.at_selected >= app.at_scroll + MAX_DROPDOWN_VISIBLE {
                        app.at_scroll = app.at_selected + 1 - MAX_DROPDOWN_VISIBLE;
                    }
                }
            } else if let Some(idx) = app.composer.history_idx {
                if idx + 1 < app.composer.history.len() {
                    let ni = idx + 1;
                    app.composer.history_idx = Some(ni);
                    app.composer.text = app.composer.history[ni].clone();
                } else {
                    app.composer.history_idx = None;
                    app.composer.text = std::mem::take(&mut app.composer.history_draft);
                }
                app.composer.cursor = app.composer.text.len();
            }
        }
        KeyCode::Tab => {
            if app.composer.slash_dropdown_open() {
                let matches = app.composer.filtered_slash();
                if let Some(cmd) = matches.get(app.composer.slash_selected) {
                    app.composer.text = format!("{} ", cmd.name);
                    app.composer.cursor = app.composer.text.len();
                    app.cd_selected = 0;
                    app.cd_scroll = 0;
                }
            } else if app.cd_dropdown_open() {
                app.complete_selected_cd();
            } else if app.at_dropdown_open() {
                app.insert_selected_at_file();
            }
        }
        KeyCode::Enter => {
            if shift || alt {
                app.composer.insert_char('\n');
            } else {
                app.submit_composer();
            }
        }
        KeyCode::PageUp => {
            app.scroll_from_bottom = (app.scroll_from_bottom + 10).min(app.max_scroll);
        }
        KeyCode::PageDown => {
            app.scroll_from_bottom = app.scroll_from_bottom.saturating_sub(10);
        }
        KeyCode::End if ctrl => {
            app.scroll_from_bottom = 0;
        }
        KeyCode::Home if !ctrl => app.composer.move_home(),
        KeyCode::End if !ctrl => app.composer.move_end(),
        KeyCode::Left => app.composer.move_left(),
        KeyCode::Right => app.composer.move_right(),
        KeyCode::Backspace => {
            app.composer.backspace();
            if app.cd_dropdown_open() {
                app.cd_selected = 0;
                app.cd_scroll = 0;
            }
        }
        KeyCode::Delete => app.composer.delete(),
        KeyCode::Char('?') if app.composer.text.is_empty() => {
            app.execute_slash("/help");
        }
        KeyCode::Char(ch) if !ctrl && !alt => {
            app.composer.insert_char(ch);
            if app.cd_dropdown_open() {
                app.cd_selected = 0;
                app.cd_scroll = 0;
            }
            if app.at_dropdown_open() {
                app.at_selected = 0;
                app.at_scroll = 0;
            }
        }
        _ => {}
    }
}

fn handle_providers_key(app: &mut App, key: KeyEvent, ctrl: bool) {
    if ctrl {
        match key.code {
            KeyCode::Char('r') => {
                app.provider_modal.reveal_key = !app.provider_modal.reveal_key;
                return;
            }
            KeyCode::Char('t') => {
                app.trigger_provider_test();
                return;
            }
            KeyCode::Char('f') => {
                app.trigger_fetch_models(false);
                return;
            }
            KeyCode::Char('d') => {
                app.delete_provider_key();
                return;
            }
            _ => {}
        }
    }

    match key.code {
        KeyCode::Esc => {
            if app.provider_modal.model_picker_open {
                app.provider_modal.model_picker_open = false;
            } else {
                app.close_modal();
            }
        }
        KeyCode::Left => {
            let len = PROVIDER_PRESETS.len();
            app.provider_modal.selected_idx = if app.provider_modal.selected_idx == 0 {
                len - 1
            } else {
                app.provider_modal.selected_idx - 1
            };
            app.provider_modal.load_selected(&app.config);
        }
        KeyCode::Right => {
            app.provider_modal.selected_idx =
                (app.provider_modal.selected_idx + 1) % PROVIDER_PRESETS.len();
            app.provider_modal.load_selected(&app.config);
        }
        KeyCode::Tab => {
            app.provider_modal.field = app.provider_modal.field.next();
            app.provider_modal.model_picker_open = false;
        }
        KeyCode::BackTab => {
            app.provider_modal.field = app.provider_modal.field.prev();
            app.provider_modal.model_picker_open = false;
        }
        KeyCode::Up => {
            if app.provider_modal.model_picker_open {
                let len = app.provider_modal.available_models().len();
                if len > 0 {
                    app.provider_modal.model_picker_idx = if app.provider_modal.model_picker_idx == 0 {
                        len - 1
                    } else {
                        app.provider_modal.model_picker_idx - 1
                    };
                }
            } else {
                app.provider_modal.field = app.provider_modal.field.prev();
            }
        }
        KeyCode::Down => {
            if app.provider_modal.model_picker_open {
                let len = app.provider_modal.available_models().len();
                if len > 0 {
                    app.provider_modal.model_picker_idx =
                        (app.provider_modal.model_picker_idx + 1) % len;
                }
            } else {
                app.provider_modal.field = app.provider_modal.field.next();
            }
        }
        KeyCode::Enter => {
            if app.provider_modal.model_picker_open {
                let models = app.provider_modal.available_models();
                if let Some(m) = models.get(app.provider_modal.model_picker_idx) {
                    app.provider_modal.model_input = m.clone();
                }
                app.provider_modal.model_picker_open = false;
            } else {
                app.save_provider_modal();
            }
        }
        KeyCode::Backspace => match app.provider_modal.field {
            ProviderField::ApiKey => {
                app.provider_modal.api_key_input.pop();
                app.provider_modal.dirty_key = true;
            }
            ProviderField::BaseUrl => {
                app.provider_modal.base_url_input.pop();
            }
            ProviderField::Model => {
                app.provider_modal.model_input.pop();
                app.provider_modal.model_picker_idx = 0;
            }
        },
        KeyCode::Char(ch) if !ctrl => match app.provider_modal.field {
            ProviderField::ApiKey => {
                app.provider_modal.api_key_input.push(ch);
                app.provider_modal.dirty_key = true;
            }
            ProviderField::BaseUrl => {
                app.provider_modal.base_url_input.push(ch);
            }
            ProviderField::Model => {
                app.provider_modal.model_input.push(ch);
                app.provider_modal.model_picker_idx = 0;
            }
        },
        _ => {}
    }
}

fn handle_models_key(app: &mut App, key: KeyEvent, ctrl: bool) {
    if ctrl && key.code == KeyCode::Char('f') {
        app.trigger_fetch_models(true);
        return;
    }

    match key.code {
        KeyCode::Esc => app.close_modal(),
        KeyCode::Up => {
            let len = app.filtered_model_modal().len();
            if len > 0 {
                app.model_modal.selected_idx = if app.model_modal.selected_idx == 0 {
                    len - 1
                } else {
                    app.model_modal.selected_idx - 1
                };
            }
        }
        KeyCode::Down => {
            let len = app.filtered_model_modal().len();
            if len > 0 {
                app.model_modal.selected_idx = (app.model_modal.selected_idx + 1) % len;
            }
        }
        KeyCode::Enter => {
            let list = app.filtered_model_modal();
            let chosen = list
                .get(app.model_modal.selected_idx)
                .cloned()
                .or_else(|| {
                    let q = app.model_modal.query.trim();
                    if q.is_empty() { None } else { Some(q.to_string()) }
                });
            if let Some(model) = chosen {
                let pid = app.config.active_provider.clone();
                app.config.set_provider_model(&pid, model.clone());
                let _ = app.config.save();
                app.anim.show_toast(
                    format!("Model → {model}"),
                    crate::tui::anim::ToastLevel::Success,
                    Duration::from_secs(2),
                );
                app.close_modal();
            }
        }
        KeyCode::Backspace => {
            app.model_modal.query.pop();
            app.model_modal.selected_idx = 0;
        }
        KeyCode::Char(ch) if !ctrl => {
            app.model_modal.query.push(ch);
            app.model_modal.selected_idx = 0;
        }
        _ => {}
    }
}

fn handle_config_key(app: &mut App, key: KeyEvent) {
    let items = filtered_settings(&app.config_search);
    let len = items.len();
    match key.code {
        KeyCode::Esc => {
            if !app.config_search.is_empty() {
                app.config_search.clear();
                app.config_selected_idx = 0;
            } else {
                app.close_modal();
            }
        }
        KeyCode::Up => {
            if len > 0 {
                app.config_selected_idx = if app.config_selected_idx == 0 {
                    len - 1
                } else {
                    app.config_selected_idx - 1
                };
            }
        }
        KeyCode::Down => {
            if len > 0 {
                app.config_selected_idx = (app.config_selected_idx + 1) % len;
            }
        }
        KeyCode::Left => {
            if let Some(item) = items.get(app.config_selected_idx) {
                cycle_setting(app, item.id, false);
            }
        }
        KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ') => {
            if let Some(item) = items.get(app.config_selected_idx) {
                cycle_setting(app, item.id, true);
            }
        }
        KeyCode::Backspace => {
            app.config_search.pop();
            app.config_selected_idx = 0;
        }
        KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.config_search.push(ch);
            app.config_selected_idx = 0;
        }
        _ => {}
    }
}

fn handle_sessions_key(app: &mut App, key: KeyEvent, ctrl: bool) {
    if ctrl && key.code == KeyCode::Char('d') {
        app.delete_selected_session();
        return;
    }
    let len = app.filtered_sessions().len();
    match key.code {
        KeyCode::Esc => app.close_modal(),
        KeyCode::Up => {
            if len > 0 {
                app.sessions_selected = if app.sessions_selected == 0 { len - 1 } else { app.sessions_selected - 1 };
            }
        }
        KeyCode::Down => {
            if len > 0 {
                app.sessions_selected = (app.sessions_selected + 1) % len;
            }
        }
        KeyCode::Enter => {
            let path = app.filtered_sessions().get(app.sessions_selected).map(|s| s.path.clone());
            if let Some(p) = path {
                app.resume_session_path(&p);
            }
        }
        KeyCode::Backspace => {
            app.sessions_query.pop();
            app.sessions_selected = 0;
        }
        KeyCode::Char(ch) if !ctrl => {
            app.sessions_query.push(ch);
            app.sessions_selected = 0;
        }
        _ => {}
    }
}

fn handle_diff_key(app: &mut App, key: KeyEvent) {
    let len = app.snapshots.len();
    match key.code {
        KeyCode::Esc => app.close_modal(),
        KeyCode::Up => {
            if len > 0 {
                app.diff_selected = if app.diff_selected == 0 { len - 1 } else { app.diff_selected - 1 };
            }
        }
        KeyCode::Down => {
            if len > 0 {
                app.diff_selected = (app.diff_selected + 1) % len;
            }
        }
        KeyCode::Char('u') | KeyCode::Char('U') if len > 0 => {
            let idx = app.diff_selected.min(len - 1);
            app.undo_snapshot_at(idx);
        }
        _ => {}
    }
}

fn handle_tasks_key(app: &mut App, key: KeyEvent) {
    let len = app.shell_tasks.len();
    match key.code {
        KeyCode::Esc => app.close_modal(),
        KeyCode::Up => {
            if len > 0 {
                app.tasks_selected = if app.tasks_selected == 0 { len - 1 } else { app.tasks_selected - 1 };
            }
        }
        KeyCode::Down if len > 0 => {
            app.tasks_selected = (app.tasks_selected + 1) % len;
        }
        _ => {}
    }
}

fn handle_palette_key(app: &mut App, key: KeyEvent, ctrl: bool) {
    let items = build_palette_entries(app);
    let len = items.len();
    match key.code {
        KeyCode::Esc => app.close_modal(),
        KeyCode::Up => {
            if len > 0 {
                app.palette_selected = if app.palette_selected == 0 { len - 1 } else { app.palette_selected - 1 };
            }
        }
        KeyCode::Down => {
            if len > 0 {
                app.palette_selected = (app.palette_selected + 1) % len;
            }
        }
        KeyCode::Enter => {
            if let Some(entry) = items.get(app.palette_selected).cloned() {
                app.modal = ActiveModal::None;
                match entry.action {
                    PaletteAction::Slash(cmd) => app.execute_slash(cmd),
                    PaletteAction::Provider(pid) => {
                        app.config.active_provider = pid.to_string();
                        let _ = app.config.save();
                        app.anim.show_toast(
                            format!("Provider → {pid}"),
                            crate::tui::anim::ToastLevel::Success,
                            Duration::from_secs(2),
                        );
                    }
                    PaletteAction::Model(m) => {
                        let pid = app.config.active_provider.clone();
                        app.config.set_provider_model(&pid, m.clone());
                        let _ = app.config.save();
                        app.anim.show_toast(
                            format!("Model → {m}"),
                            crate::tui::anim::ToastLevel::Success,
                            Duration::from_secs(2),
                        );
                    }
                    PaletteAction::Session(p) => app.resume_session_path(&p),
                    PaletteAction::AttachFile(f) => {
                        if let Some(cmd_name) = f.strip_prefix("CUSTOM_CMD:") {
                            app.execute_slash(cmd_name);
                        } else {
                            let prefix = if app.composer.text.is_empty() || app.composer.text.ends_with(' ') {
                                ""
                            } else {
                                " "
                            };
                            app.composer.insert_str(&format!("{prefix}@{f} "));
                        }
                    }
                }
            }
        }
        KeyCode::Backspace => {
            app.palette_query.pop();
            app.palette_selected = 0;
        }
        KeyCode::Char(ch) if !ctrl => {
            app.palette_query.push(ch);
            app.palette_selected = 0;
        }
        _ => {}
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
}
