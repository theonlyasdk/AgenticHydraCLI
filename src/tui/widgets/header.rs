use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::App;
use crate::config::providers::short_model_label;
use crate::tui::anim::ease_out_cubic;
use crate::tui::mascot::{render_full_mascot, render_mini_mascot, FULL_MASCOT_WIDTH, MINI_MASCOT_WIDTH};
use crate::tui::text_util::truncate_middle;
use crate::tui::theme::{
    ACCENT_BRIGHT, ACCENT_PRIMARY, STATUS_WARN, TEXT_DIM, TEXT_MUTED, TEXT_PRIMARY,
};

/// Claude Code startup screen box (img1), restyled in bright cyan Hydra theme.
pub fn render_startup_box(frame: &mut Frame, area: Rect, app: &App) {
    if area.width < 24 || area.height < 9 {
        return;
    }

    let box_w = area.width.saturating_sub(4).clamp(24, 74);
    let box_h = 10u16.min(area.height.saturating_sub(1));

    // Smooth startup entrance animation (expands gently from center)
    let p = ease_out_cubic(app.anim.startup_reveal);
    let anim_w = ((box_w as f32) * (0.45 + 0.55 * p)).round().max(22.0) as u16;
    let x = area.x + (area.width.saturating_sub(anim_w)) / 2;
    let y = area.y + (area.height.saturating_sub(box_h)) / 2;
    let inner = Rect::new(x, y, anim_w, box_h);

    let title = " AgenticHydraCLI ";
    let top_dashes_total = anim_w.saturating_sub(2) as usize;
    let title_len = title.chars().count();
    let left_dash = 2usize.min(top_dashes_total.saturating_sub(title_len));
    let right_dash = top_dashes_total.saturating_sub(left_dash + title_len);

    // Top border: ╭── AgenticHydraCLI ───────────╮
    let top_line = Line::from(vec![
        Span::styled("╭", Style::default().fg(ACCENT_PRIMARY)),
        Span::styled("─".repeat(left_dash), Style::default().fg(ACCENT_PRIMARY)),
        Span::styled(
            title,
            Style::default()
                .fg(ACCENT_BRIGHT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("─".repeat(right_dash), Style::default().fg(ACCENT_PRIMARY)),
        Span::styled("╮", Style::default().fg(ACCENT_PRIMARY)),
    ]);
    frame.render_widget(Paragraph::new(top_line), Rect::new(inner.x, inner.y, inner.width, 1));

    // Side borders
    for row in 1..inner.height.saturating_sub(1) {
        let ry = inner.y + row;
        frame.render_widget(
            Paragraph::new(Span::styled("│", Style::default().fg(ACCENT_PRIMARY))),
            Rect::new(inner.x, ry, 1, 1),
        );
        frame.render_widget(
            Paragraph::new(Span::styled("│", Style::default().fg(ACCENT_PRIMARY))),
            Rect::new(inner.x + inner.width.saturating_sub(1), ry, 1, 1),
        );
    }

    // Bottom border
    let bot_line = Line::from(vec![
        Span::styled("╰", Style::default().fg(ACCENT_PRIMARY)),
        Span::styled(
            "─".repeat(inner.width.saturating_sub(2) as usize),
            Style::default().fg(ACCENT_PRIMARY),
        ),
        Span::styled("╯", Style::default().fg(ACCENT_PRIMARY)),
    ]);
    frame.render_widget(
        Paragraph::new(bot_line),
        Rect::new(inner.x, inner.y + inner.height.saturating_sub(1), inner.width, 1),
    );

    if p < 0.35 || inner.width < FULL_MASCOT_WIDTH + 4 || inner.height < 8 {
        return;
    }

    // Centered Hydra pixel mascot
    let mood = app.anim.effective_mood(app.is_working);
    let mascot_lines = render_full_mascot(mood);
    let content_x = inner.x + 1;
    let content_w = inner.width.saturating_sub(2);
    let mx = content_x + (content_w.saturating_sub(FULL_MASCOT_WIDTH)) / 2;
    let my = inner.y + 2;
    frame.render_widget(
        Paragraph::new(mascot_lines),
        Rect::new(mx, my, FULL_MASCOT_WIDTH.min(content_w), 4),
    );

    // Centered model · provider line (matching img1: "Opus 4.6 · Claude Max")
    let preset = app.active_provider_preset();
    let model_disp = short_model_label(&app.active_model());
    let meta = Line::from(vec![
        Span::styled(model_disp, Style::default().fg(TEXT_PRIMARY)),
        Span::styled(" · ", Style::default().fg(TEXT_DIM)),
        Span::styled(preset.display_name, Style::default().fg(TEXT_MUTED)),
    ]);
    let meta_y = inner.y + 6;
    if meta_y < inner.y + inner.height - 1 {
        frame.render_widget(
            Paragraph::new(meta).alignment(Alignment::Center),
            Rect::new(content_x, meta_y, content_w, 1),
        );
    }

    // CWD or unconfigured hint on line 7
    let sub_y = inner.y + 7;
    if sub_y < inner.y + inner.height - 1 {
        let key_set = app.active_key_status().is_set() || !preset.requires_key;
        let sub_line = if key_set {
            let cwd_raw = crate::agent::scrub::redact_path_for_display(
                &app.cwd.display().to_string(),
                app.config.streamer_mode,
            );
            let cwd_str = truncate_middle(&cwd_raw, content_w as usize - 2);
            Line::from(Span::styled(cwd_str, Style::default().fg(TEXT_DIM)))
        } else {
            Line::from(vec![
                Span::styled("No API key set — type ", Style::default().fg(TEXT_MUTED)),
                Span::styled("/providers", Style::default().fg(STATUS_WARN).add_modifier(Modifier::BOLD)),
                Span::styled(" or press ", Style::default().fg(TEXT_MUTED)),
                Span::styled("Ctrl+P", Style::default().fg(ACCENT_BRIGHT)),
            ])
        };
        frame.render_widget(
            Paragraph::new(sub_line).alignment(Alignment::Center),
            Rect::new(content_x, sub_y, content_w, 1),
        );
    }
}

/// Compact Claude Code conversation header (img2), restyled in bright cyan Hydra theme.
pub fn render_compact_header(frame: &mut Frame, area: Rect, app: &App) {
    if area.height < 3 || area.width < 20 {
        return;
    }

    let mood = app.anim.effective_mood(app.is_working);
    let mini = render_mini_mascot(mood);
    frame.render_widget(
        Paragraph::new(mini),
        Rect::new(area.x + 1, area.y, MINI_MASCOT_WIDTH.min(area.width), 3),
    );

    let text_x = area.x + MINI_MASCOT_WIDTH + 3;
    let text_w = area.width.saturating_sub(MINI_MASCOT_WIDTH + 4);
    if text_w < 8 {
        return;
    }

    let preset = app.active_provider_preset();
    let line1 = Line::from(vec![
        Span::styled(
            "AgenticHydraCLI ",
            Style::default()
                .fg(ACCENT_BRIGHT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("v{}", env!("CARGO_PKG_VERSION")),
            Style::default().fg(TEXT_DIM),
        ),
    ]);
    let line2 = Line::from(vec![
        Span::styled(short_model_label(&app.active_model()), Style::default().fg(TEXT_MUTED)),
        Span::styled(" · ", Style::default().fg(TEXT_DIM)),
        Span::styled(preset.display_name, Style::default().fg(TEXT_MUTED)),
    ]);
    let cwd_raw = crate::agent::scrub::redact_path_for_display(
        &app.cwd.display().to_string(),
        app.config.streamer_mode,
    );
    let cwd_str = truncate_middle(&cwd_raw, text_w as usize);
    let line3 = if let Some(ref mem) = app.project_memory {
        Line::from(vec![
            Span::styled(cwd_str, Style::default().fg(TEXT_DIM)),
            Span::styled(format!(" · {}", mem.file_name), Style::default().fg(ACCENT_PRIMARY)),
        ])
    } else {
        Line::from(Span::styled(cwd_str, Style::default().fg(TEXT_DIM)))
    };

    frame.render_widget(
        Paragraph::new(vec![line1, line2, line3]),
        Rect::new(text_x, area.y, text_w, 3),
    );
}
