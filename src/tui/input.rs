use std::time::{Duration, Instant};

use crossterm::event::{Event as CrosstermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind};

use crate::app::{ActiveModal, App, ProviderField};
use crate::config::providers::PROVIDER_PRESETS;
use crate::events::PermissionDecision;
use crate::tui::widgets::composer::MAX_DROPDOWN_VISIBLE;
use crate::tui::widgets::config_modal::{cycle_setting, filtered_settings};
use crate::tui::widgets::overlays::{build_palette_entries, PaletteAction};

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
        if app.exit_requested {
            app.request_exit();
            return;
        }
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
                app.request_exit();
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
        ActiveModal::Find => {
            let matches = app.find_matches();
            let len = matches.len();
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Tab => {
                    app.find_prompts_only = !app.find_prompts_only;
                    app.find_selected = 0;
                }
                KeyCode::Up if len > 0 => {
                    app.find_selected = if app.find_selected == 0 {
                        len - 1
                    } else {
                        app.find_selected - 1
                    };
                }
                KeyCode::Down if len > 0 => {
                    app.find_selected = (app.find_selected + 1) % len;
                }
                KeyCode::Enter if len > 0 => {
                    let idx = app.find_selected.min(len - 1);
                    let id = matches[idx].0;
                    app.jump_to_transcript_item(id);
                }
                KeyCode::Backspace => {
                    app.find_query.pop();
                    app.find_selected = 0;
                }
                KeyCode::Char(c) if !ctrl && !alt => {
                    app.find_query.push(c);
                    app.find_selected = 0;
                }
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

    if alt && matches!(key.code, KeyCode::Char('e') | KeyCode::Char('E')) {
        app.trigger_enhance_prompt();
        return;
    }

    if ctrl {
        match key.code {
            KeyCode::Char('f') => {
                app.open_find_modal();
                return;
            }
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
    if ctrl {
        match key.code {
            KeyCode::Char('f') => {
                app.trigger_fetch_models(true);
                return;
            }
            KeyCode::Char('t') => {
                app.trigger_test_all_models();
                return;
            }
            KeyCode::Char('h') => {
                app.toggle_show_hidden_models();
                return;
            }
            KeyCode::Char('r') => {
                app.unhide_all_models();
                return;
            }
            _ => {}
        }
    }

    match key.code {
        KeyCode::Esc => {
            if app.model_modal.testing {
                app.cancel_model_probe();
            } else {
                app.close_modal();
            }
        }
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
                let prev = app.active_model();
                let pid = app.config.active_provider.clone();
                app.config.set_provider_model(&pid, model.clone());
                let _ = app.config.save();
                let cmd = app.last_slash_opened.take().unwrap_or_else(|| "/model".into());
                app.modal = ActiveModal::None;
                if prev == model {
                    app.log_slash_echo(&cmd, format!("Kept model {model}"));
                    app.anim.show_toast(
                        format!("Model: {model}"),
                        crate::tui::anim::ToastLevel::Info,
                        Duration::from_secs(2),
                    );
                } else {
                    app.log_slash_echo(&cmd, format!("Switched model from {prev} to {model}"));
                    app.anim.show_toast(
                        format!("{prev} → {model}"),
                        crate::tui::anim::ToastLevel::Success,
                        Duration::from_secs(2),
                    );
                }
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
                        let prev = app.active_model();
                        let pid = app.config.active_provider.clone();
                        app.config.set_provider_model(&pid, m.clone());
                        let _ = app.config.save();
                        if prev == m {
                            app.log_slash_echo("/model", format!("Kept model {m}"));
                            app.anim.show_toast(
                                format!("Model: {m}"),
                                crate::tui::anim::ToastLevel::Info,
                                Duration::from_secs(2),
                            );
                        } else {
                            app.log_slash_echo("/model", format!("Switched model from {prev} to {m}"));
                            app.anim.show_toast(
                                format!("{prev} → {m}"),
                                crate::tui::anim::ToastLevel::Success,
                                Duration::from_secs(2),
                            );
                        }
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

