use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::app::{ActiveModal, App};
use crate::config::providers::short_model_label;
use crate::tui::anim::ToastLevel;
use crate::tui::clipboard::format_bytes;
use crate::tui::text_util::{format_duration, truncate_end, truncate_middle};
use crate::tui::theme::{
    composer_rule_color, ctx_color, permission_mode_color, ACCENT_BLUE, ACCENT_BRIGHT,
    ACCENT_PRIMARY, BORDER_SUBTLE, STATUS_ERR, STATUS_OK, STATUS_WARN, SURFACE_ELEVATED,
    TEXT_DIM, TEXT_MUTED, TEXT_PRIMARY,
};

pub const MAX_DROPDOWN_VISIBLE: usize = 5;

/// Computes exact height needed for the 1:1 AGY composer (media strip + gradient rule + input + ctx rule + dropdown + hints + status).
pub fn composer_height(app: &App) -> u16 {
    let media_rows = if app.pending_images.is_empty() {
        0
    } else if app.media_expanded {
        1 + app.pending_images.len().min(4) as u16
    } else {
        1
    };
    let queue_rows = if app.queued_messages.is_empty() { 0 } else { 1 };

    let input_lines = app.composer.text.split('\n').count().clamp(1, 4) as u16;
    let ticker_rows = if app.shell_tasks.iter().any(|t| t.running) { 1 } else { 0 };
    let base = media_rows + queue_rows + 1 + input_lines + 1 + ticker_rows + 1 + 1;

    let dropdown = if app.composer.slash_dropdown_open() {
        let count = app.composer.filtered_slash().len();
        if count == 0 {
            1
        } else {
            let vis = count.min(MAX_DROPDOWN_VISIBLE) as u16;
            let overflow = if count > MAX_DROPDOWN_VISIBLE { 1 } else { 0 };
            vis + overflow
        }
    } else if app.cd_dropdown_open() {
        let count = app.cd_completions().len();
        if count == 0 {
            1
        } else {
            let vis = count.min(MAX_DROPDOWN_VISIBLE) as u16;
            let overflow = if count > MAX_DROPDOWN_VISIBLE { 1 } else { 0 };
            vis + overflow
        }
    } else if app.at_dropdown_open() {
        let count = app.filtered_at_files().len();
        if count == 0 {
            1
        } else {
            let vis = count.min(MAX_DROPDOWN_VISIBLE) as u16;
            let overflow = if count > MAX_DROPDOWN_VISIBLE { 1 } else { 0 };
            vis + overflow
        }
    } else {
        0
    };

    base + dropdown
}

/// Highlights inline `[Image N]` badges and `@file` mentions inside prompt/composer text.
pub fn highlight_prompt_tokens(text: &str, base_color: ratatui::style::Color) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut buf = String::new();

    let flush = |b: &mut String, out: &mut Vec<Span<'static>>| {
        if !b.is_empty() {
            out.push(Span::styled(std::mem::take(b), Style::default().fg(base_color)));
        }
    };

    while i < chars.len() {
        // Inline `[Image N]` badge highlighted in bright cyan pill style!
        if chars[i] == '[' {
            let rest: String = chars[i..].iter().take(18).collect();
            if rest.starts_with("[Image ") {
                if let Some(close) = rest.find(']') {
                    let num_part = &rest[7..close];
                    if !num_part.is_empty() && num_part.chars().all(|c| c.is_ascii_digit()) {
                        flush(&mut buf, &mut spans);
                        spans.push(Span::styled(
                            rest[..=close].to_string(),
                            Style::default()
                                .fg(ACCENT_BRIGHT)
                                .bg(SURFACE_ELEVATED)
                                .add_modifier(Modifier::BOLD),
                        ));
                        i += close + 1;
                        continue;
                    }
                }
            }
        }

        // Inline `@file` token highlighted in blue
        if chars[i] == '@'
            && (i == 0 || chars[i - 1].is_whitespace())
            && i + 1 < chars.len()
            && !chars[i + 1].is_whitespace()
        {
            flush(&mut buf, &mut spans);
            let mut end = i + 1;
            while end < chars.len() && !chars[end].is_whitespace() {
                end += 1;
            }
            let mention: String = chars[i..end].iter().collect();
            spans.push(Span::styled(
                mention,
                Style::default()
                    .fg(ACCENT_BLUE)
                    .add_modifier(Modifier::BOLD),
            ));
            i = end;
            continue;
        }

        buf.push(chars[i]);
        i += 1;
    }

    flush(&mut buf, &mut spans);
    if spans.is_empty() {
        spans.push(Span::raw(""));
    }
    spans
}

/// 1:1 Antigravity CLI (`agy`) composer, media attachment strip (img2), `@file` & `/` dropdowns (img3).
pub fn render_composer(frame: &mut Frame, area: Rect, app: &App) {
    if area.width < 20 || area.height < 5 {
        return;
    }

    let mut y = area.y;

    // 0. Media attachment strip ABOVE composer (exact AGY img2 design!)
    if !app.pending_images.is_empty() {
        let count = app.pending_images.len();
        let total_bytes: usize = app.pending_images.iter().map(|i| i.bytes_len).sum();
        let arrow = if app.media_expanded { "▾" } else { "▸" };
        let summary = if count == 1 {
            let img = &app.pending_images[0];
            format!(
                " {arrow} 📎 1 media attached ({}, {}, {})",
                img.source_desc,
                format_bytes(img.bytes_len),
                img.mime_type
            )
        } else {
            format!(
                " {arrow} 📎 {count} media attached ({})",
                format_bytes(total_bytes)
            )
        };
        let hint = if app.media_expanded {
            "  (ctrl+o to collapse · ctrl+x remove)"
        } else {
            "  (ctrl+o to expand)"
        };
        let strip_line = Line::from(vec![
            Span::styled(summary, Style::default().fg(TEXT_MUTED)),
            Span::styled(hint, Style::default().fg(TEXT_DIM)),
        ]);
        frame.render_widget(Paragraph::new(strip_line), Rect::new(area.x, y, area.width, 1));
        y += 1;

        if app.media_expanded {
            for img in app.pending_images.iter().take(4) {
                let dims = if img.width > 0 && img.height > 0 {
                    format!("{}×{} · ", img.width, img.height)
                } else {
                    String::new()
                };
                let detail = Line::from(vec![
                    Span::styled("   └ ", Style::default().fg(TEXT_DIM)),
                    Span::styled(
                        img.label.clone(),
                        Style::default()
                            .fg(ACCENT_BRIGHT)
                            .bg(SURFACE_ELEVATED)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(
                            " {} · {}{} · {}",
                            img.source_desc,
                            dims,
                            format_bytes(img.bytes_len),
                            img.mime_type
                        ),
                        Style::default().fg(TEXT_DIM),
                    ),
                ]);
                frame.render_widget(Paragraph::new(detail), Rect::new(area.x, y, area.width, 1));
                y += 1;
            }
        }
    }

    // 0b. Queued follow-up message strip above composer
    if !app.queued_messages.is_empty() {
        let count = app.queued_messages.len();
        let next_preview = app
            .queued_messages
            .front()
            .map(|(t, _)| t.lines().next().unwrap_or("").trim())
            .unwrap_or("");
        let budget = (area.width as usize).saturating_sub(32).max(12);
        let label = format!(
            " ▸ {count} queued: \"{}\" ",
            truncate_end(next_preview, budget)
        );
        let queue_line = Line::from(vec![
            Span::styled(label, Style::default().fg(ACCENT_BRIGHT)),
            Span::styled("(alt+q pop)", Style::default().fg(TEXT_DIM)),
        ]);
        frame.render_widget(Paragraph::new(queue_line), Rect::new(area.x, y, area.width, 1));
        y += 1;
    }

    // 1. Top horizontal gradient rule (cyan -> sky -> indigo -> purple; shimmers when working!)
    let mut grad_spans = Vec::with_capacity(area.width as usize);
    let denom = (area.width.saturating_sub(1)).max(1) as f32;
    let animate_bar = app.is_working && app.anim.enabled;
    for i in 0..area.width {
        let pos = i as f32 / denom;
        let color = composer_rule_color(pos, app.anim.shimmer_phase, animate_bar);
        grad_spans.push(Span::styled("─", Style::default().fg(color)));
    }
    frame.render_widget(
        Paragraph::new(Line::from(grad_spans)),
        Rect::new(area.x, y, area.width, 1),
    );
    y += 1;

    // 2. Prompt input lines (`> ...`) with highlighted `[Image N]` & `@file` tokens
    let input_top_y = y;
    let raw_lines: Vec<&str> = app.composer.text.split('\n').collect();
    let visible_input_rows = raw_lines.len().clamp(1, 4);
    let start_row = raw_lines.len().saturating_sub(visible_input_rows);

    for (idx, line_text) in raw_lines[start_row..].iter().enumerate() {
        let abs_row = start_row + idx;
        let prompt = if abs_row == 0 { "> " } else { "  " };
        let prompt_color = if app.is_working { ACCENT_BRIGHT } else { ACCENT_BLUE };
        let mut spans = vec![Span::styled(
            prompt,
            Style::default()
                .fg(prompt_color)
                .add_modifier(Modifier::BOLD),
        )];
        spans.extend(highlight_prompt_tokens(line_text, TEXT_PRIMARY));
        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(area.x, y, area.width, 1),
        );
        y += 1;
    }

    // Position hardware cursor inside composer when editing (hidden while working with empty composer)
    if app.modal == ActiveModal::None
        && app.pending_permission.is_none()
        && !(app.is_working && app.composer.text.is_empty())
    {
        let before = &app.composer.text[..app.composer.cursor.min(app.composer.text.len())];
        let cursor_row_abs = before.matches('\n').count();
        let col_text = before.rsplit('\n').next().unwrap_or(before);
        let col_offset = 2 + UnicodeWidthStr::width(col_text) as u16;
        let rel_row = cursor_row_abs.saturating_sub(start_row) as u16;
        let cx = (area.x + col_offset).min(area.x + area.width.saturating_sub(1));
        let cy = input_top_y + rel_row;
        if cy < input_top_y + visible_input_rows as u16 {
            frame.set_cursor_position((cx, cy));
        }
    }

    // 3. Bottom horizontal rule with embedded right-aligned `ctx N%` (matches img3!)
    let ctx_pct = app.context_pct();
    let ctx_label = format!(" ctx {ctx_pct}% ");
    let ctx_len = ctx_label.chars().count() as u16;
    let tail_dashes = 2u16;
    let left_dashes = area.width.saturating_sub(ctx_len + tail_dashes);
    let ctx_line = Line::from(vec![
        Span::styled(
            "─".repeat(left_dashes as usize),
            Style::default().fg(BORDER_SUBTLE),
        ),
        Span::styled(
            ctx_label,
            Style::default().fg(if ctx_pct >= 65 { ctx_color(ctx_pct) } else { TEXT_MUTED }),
        ),
        Span::styled(
            "─".repeat(tail_dashes as usize),
            Style::default().fg(BORDER_SUBTLE),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(ctx_line),
        Rect::new(area.x, y, area.width, 1),
    );
    y += 1;

    // 4a. Live running Bash ticker line (exact AGY img2 style: ● [00:50:40] cmd... running)
    if let Some(task) = app.shell_tasks.iter().rev().find(|t| t.running) {
        let last_line = task
            .lines
            .last()
            .map(|l| format!("  {}", truncate_end(l, 28)))
            .unwrap_or_default();
        let cmd_budget = (area.width as usize).saturating_sub(24 + last_line.len()).max(10);
        let ticker = Line::from(vec![
            Span::styled(
                format!(" {} ", app.anim.pulse_dot_char()),
                Style::default().fg(STATUS_WARN),
            ),
            Span::styled(format!("[{}] ", task.started_label), Style::default().fg(TEXT_DIM)),
            Span::styled(
                truncate_end(&task.command, cmd_budget),
                Style::default().fg(ACCENT_BLUE),
            ),
            Span::styled(" running", Style::default().fg(STATUS_WARN)),
            Span::styled(last_line, Style::default().fg(TEXT_DIM)),
        ]);
        frame.render_widget(Paragraph::new(ticker), Rect::new(area.x, y, area.width, 1));
        y += 1;
    }

    // 4. Dropdown: Slash commands (`/`), `/cd` subfolder picker, OR `@file` search
    let slash_open = app.composer.slash_dropdown_open();
    let cd_open = !slash_open && app.cd_dropdown_open();
    let at_open = !slash_open && !cd_open && app.at_dropdown_open();

    if slash_open {
        let matches = app.composer.filtered_slash();
        if matches.is_empty() {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    "  No matching commands",
                    Style::default().fg(TEXT_DIM),
                )),
                Rect::new(area.x, y, area.width, 1),
            );
            y += 1;
        } else {
            let total = matches.len();
            let scroll = app
                .composer
                .slash_scroll
                .min(total.saturating_sub(MAX_DROPDOWN_VISIBLE));
            let end = (scroll + MAX_DROPDOWN_VISIBLE).min(total);
            let cmd_col_w = 24usize.min((area.width as usize) / 2);

            for (i, cmd) in matches[scroll..end].iter().enumerate() {
                let abs_idx = scroll + i;
                let selected = abs_idx == app.composer.slash_selected;
                let prefix = if selected { "> " } else { "  " };
                let name_color = if selected { ACCENT_BLUE } else { TEXT_PRIMARY };
                let desc_color = if selected { TEXT_MUTED } else { TEXT_DIM };

                let padded_name = format!("{:<width$}", cmd.name, width = cmd_col_w);
                let line = Line::from(vec![
                    Span::styled(
                        prefix,
                        Style::default()
                            .fg(if selected { ACCENT_BLUE } else { TEXT_DIM })
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        padded_name,
                        Style::default()
                            .fg(name_color)
                            .add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() }),
                    ),
                    Span::styled(cmd.description, Style::default().fg(desc_color)),
                ]);
                frame.render_widget(Paragraph::new(line), Rect::new(area.x, y, area.width, 1));
                y += 1;
            }

            if end < total {
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        format!("  ↓ {} more", total - end),
                        Style::default().fg(TEXT_DIM),
                    )),
                    Rect::new(area.x, y, area.width, 1),
                );
                y += 1;
            }
        }
    } else if cd_open {
        let matches = app.cd_completions();
        if matches.is_empty() {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    "  No matching subfolders",
                    Style::default().fg(TEXT_DIM),
                )),
                Rect::new(area.x, y, area.width, 1),
            );
            y += 1;
        } else {
            let total = matches.len();
            let scroll = app.cd_scroll.min(total.saturating_sub(MAX_DROPDOWN_VISIBLE));
            let end = (scroll + MAX_DROPDOWN_VISIBLE).min(total);
            for (i, dir) in matches[scroll..end].iter().enumerate() {
                let abs_idx = scroll + i;
                let selected = abs_idx == app.cd_selected;
                let prefix = if selected { "> " } else { "  " };
                let disp = truncate_middle(dir, (area.width as usize).saturating_sub(5));
                let line = Line::from(vec![
                    Span::styled(
                        prefix,
                        Style::default()
                            .fg(if selected { ACCENT_BLUE } else { TEXT_DIM })
                            .add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() }),
                    ),
                    Span::styled(
                        disp,
                        Style::default()
                            .fg(if selected { ACCENT_BRIGHT } else { TEXT_PRIMARY })
                            .add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() }),
                    ),
                ]);
                frame.render_widget(Paragraph::new(line), Rect::new(area.x, y, area.width, 1));
                y += 1;
            }
            if end < total {
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        format!("  ↓ {} more", total - end),
                        Style::default().fg(TEXT_DIM),
                    )),
                    Rect::new(area.x, y, area.width, 1),
                );
                y += 1;
            }
        }
    } else if at_open {
        let matches = app.filtered_at_files();
        if matches.is_empty() {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    "  No matching files",
                    Style::default().fg(TEXT_DIM),
                )),
                Rect::new(area.x, y, area.width, 1),
            );
            y += 1;
        } else {
            let total = matches.len();
            let scroll = app.at_scroll.min(total.saturating_sub(MAX_DROPDOWN_VISIBLE));
            let end = (scroll + MAX_DROPDOWN_VISIBLE).min(total);
            for (i, path) in matches[scroll..end].iter().enumerate() {
                let abs_idx = scroll + i;
                let selected = abs_idx == app.at_selected;
                let is_virtual = crate::tui::file_index::VIRTUAL_MENTIONS.contains(&path.as_str());
                let prefix = if selected { "> @" } else { "  @" };
                let disp = truncate_middle(path, (area.width as usize).saturating_sub(14));
                let mut spans = vec![
                    Span::styled(
                        prefix,
                        Style::default()
                            .fg(if selected { ACCENT_BLUE } else { TEXT_DIM })
                            .add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() }),
                    ),
                    Span::styled(
                        disp,
                        Style::default()
                            .fg(if selected { ACCENT_BRIGHT } else if is_virtual { STATUS_WARN } else { TEXT_PRIMARY })
                            .add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() }),
                    ),
                ];
                if is_virtual {
                    let hint = match path.as_str() {
                        "git" => "  (status + diff)",
                        "staged" => "  (staged diff)",
                        _ => "  (last failed cmd)",
                    };
                    spans.push(Span::styled(hint, Style::default().fg(TEXT_DIM)));
                }
                frame.render_widget(Paragraph::new(Line::from(spans)), Rect::new(area.x, y, area.width, 1));
                y += 1;
            }
            if end < total {
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        format!("  ↓ {} more", total - end),
                        Style::default().fg(TEXT_DIM),
                    )),
                    Rect::new(area.x, y, area.width, 1),
                );
                y += 1;
            }
        }
    }

    // 5. Key-hint row
    let hint_line = if slash_open || cd_open || at_open {
        Line::from(vec![
            Span::styled("  ↑/↓", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" Navigate · ", Style::default().fg(TEXT_DIM)),
            Span::styled("enter", Style::default().fg(ACCENT_BLUE)),
            Span::styled(
                if cd_open {
                    " Switch · "
                } else if at_open {
                    " Attach · "
                } else {
                    " Select · "
                },
                Style::default().fg(TEXT_DIM),
            ),
            Span::styled("tab", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" Complete", Style::default().fg(TEXT_DIM)),
        ])
    } else if let Some((ref msg, level, _)) = app.anim.toast {
        let color = match level {
            ToastLevel::Info => ACCENT_BRIGHT,
            ToastLevel::Success => STATUS_OK,
            ToastLevel::Warn => STATUS_WARN,
            ToastLevel::Error => STATUS_ERR,
        };
        Line::from(Span::styled(format!("  {msg}"), Style::default().fg(color)))
    } else {
        Line::from(vec![
            Span::styled("  @", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" files · ", Style::default().fg(TEXT_DIM)),
            Span::styled("ctrl+p", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" providers · ", Style::default().fg(TEXT_DIM)),
            Span::styled("ctrl+v", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" img · ", Style::default().fg(TEXT_DIM)),
            Span::styled("alt+v", Style::default().fg(ACCENT_BLUE)),
            Span::styled(
                format!(" verb:{} · ", app.config.verbosity.label()),
                Style::default().fg(TEXT_DIM),
            ),
            Span::styled("shift+tab", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" mode", Style::default().fg(TEXT_DIM)),
        ])
    };
    if y < area.y + area.height {
        frame.render_widget(Paragraph::new(hint_line), Rect::new(area.x, y, area.width, 1));
        y += 1;
    }

    // 6. Bottom status bar (left live elapsed + tok/s while working; right mode · model · think · █ %)
    if y >= area.y + area.height {
        return;
    }

    let left_text = if app.is_working {
        let mut s = format!("  {} working", app.anim.spinner_char());
        if app.config.show_perf_metrics {
            if let Some(started) = app.turn_started_at {
                s.push_str(&format!(" · {}", format_duration(started.elapsed())));
            }
            if let Some(tps) = app.live_tok_per_sec() {
                s.push_str(&format!(" · {tps:.1} tok/s"));
            }
        }
        s.push_str(" · esc to cancel");
        truncate_end(&s, area.width.saturating_sub(36) as usize)
    } else if slash_open || cd_open || at_open {
        "  esc to cancel".to_string()
    } else {
        let running = app.shell_tasks.iter().filter(|t| t.running).count();
        if running > 0 {
            format!("  ctrl+k palette · {running} task(s) /tasks")
        } else {
            "  ctrl+k palette · / commands · ? help".to_string()
        }
    };
    let left_color = if app.is_working { ACCENT_BRIGHT } else { TEXT_DIM };

    let mode = app.config.permission_mode;
    let mode_color = permission_mode_color(mode);
    let model_short = short_model_label(&app.active_model());
    let think_label = if app.config.thinking_enabled { "think" } else { "fast" };
    let remaining_pct = 100u8.saturating_sub(ctx_pct);
    let gauge_color = ctx_color(ctx_pct);

    let right_spans = vec![
        Span::styled(
            mode.label(),
            Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · ", Style::default().fg(TEXT_DIM)),
        Span::styled(model_short, Style::default().fg(TEXT_MUTED)),
        Span::styled(" · ", Style::default().fg(TEXT_DIM)),
        Span::styled(think_label, Style::default().fg(TEXT_MUTED)),
        Span::styled(" · ", Style::default().fg(TEXT_DIM)),
        Span::styled("█ ", Style::default().fg(gauge_color)),
        Span::styled(format!("{remaining_pct}%"), Style::default().fg(gauge_color)),
        Span::raw(" "),
    ];
    let right_w: u16 = right_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()) as u16)
        .sum();

    frame.render_widget(
        Paragraph::new(Span::styled(left_text, Style::default().fg(left_color))),
        Rect::new(area.x, y, area.width.saturating_sub(right_w + 1), 1),
    );
    if right_w < area.width {
        let rx = area.x + area.width - right_w;
        frame.render_widget(
            Paragraph::new(Line::from(right_spans)),
            Rect::new(rx, y, right_w, 1),
        );
    }
    let _ = ACCENT_PRIMARY;
}
