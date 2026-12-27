use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::app::{App, ProviderField, ProviderTestState};
use crate::config::providers::PROVIDER_PRESETS;
use crate::config::secrets::{mask_key, resolve_key};
use crate::tui::anim::ease_out_cubic;
use crate::tui::text_util::truncate_end;
use crate::tui::theme::{
    ACCENT_BLUE, ACCENT_BRIGHT, ACCENT_PRIMARY, BORDER_SUBTLE, STATUS_ERR, STATUS_OK, STATUS_WARN,
    SURFACE_ELEVATED, SURFACE_MODAL, TEXT_DIM, TEXT_MUTED, TEXT_PRIMARY,
};

pub fn centered_rect(area: Rect, pct_w: u16, pct_h: u16, anim_progress: f32) -> Rect {
    let p = ease_out_cubic(anim_progress);
    let target_w = ((area.width as u32 * pct_w as u32) / 100).clamp(50, 102) as u16;
    let target_h = ((area.height as u32 * pct_h as u32) / 100).clamp(18, 28) as u16;
    let w = target_w.min(area.width.saturating_sub(2));
    let h = ((target_h as f32) * (0.72 + 0.28 * p)).round().max(12.0) as u16;
    let h = h.min(area.height.saturating_sub(2));
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

/// Calm, minimalist `/providers` dialog matching the AGY Settings aesthetic:
/// one outer border, flat provider list, clean underlined rows (no nested boxes).
pub fn render_provider_modal(frame: &mut Frame, area: Rect, app: &App) {
    let modal_rect = centered_rect(area, 82, 68, app.anim.modal_progress);
    frame.render_widget(Clear, modal_rect);

    let outer = Block::default()
        .title(Span::styled(
            " Providers ",
            Style::default()
                .fg(ACCENT_BRIGHT)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT_PRIMARY))
        .style(Style::default().bg(SURFACE_MODAL));

    let inner = outer.inner(modal_rect);
    frame.render_widget(outer, modal_rect);

    if inner.width < 40 || inner.height < 12 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(22), Constraint::Min(28)])
        .split(Rect::new(
            inner.x + 1,
            inner.y + 1,
            inner.width.saturating_sub(2),
            inner.height.saturating_sub(2),
        ));

    let left = chunks[0];
    let right = chunks[1];

    // Left list: just dot + name (no noisy subtitles)
    let mut sb_lines = Vec::new();
    for (idx, preset) in PROVIDER_PRESETS.iter().enumerate() {
        let selected = idx == app.provider_modal.selected_idx;
        let is_active = app.config.active_provider == preset.id;
        let (_, src) = resolve_key(&app.config, preset.id);
        let (dot, dot_color) = if src.is_set() || !preset.requires_key {
            ("●", STATUS_OK)
        } else {
            ("○", TEXT_DIM)
        };
        let bg = if selected { SURFACE_ELEVATED } else { SURFACE_MODAL };
        let marker = if is_active { " *" } else { "" };

        sb_lines.push(Line::from(vec![
            Span::styled(
                if selected { " > " } else { "   " },
                Style::default().fg(ACCENT_BLUE).bg(bg),
            ),
            Span::styled(format!("{dot} "), Style::default().fg(dot_color).bg(bg)),
            Span::styled(
                format!("{}{marker}", preset.short_name),
                Style::default()
                    .fg(if selected { ACCENT_BRIGHT } else { TEXT_MUTED })
                    .bg(bg)
                    .add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() }),
            ),
        ]));
    }
    frame.render_widget(Paragraph::new(sb_lines), left);

    // Right panel: flat underlined form rows
    let pm = &app.provider_modal;
    let preset = pm.current_preset();
    let form = Rect::new(
        right.x + 2,
        right.y,
        right.width.saturating_sub(3),
        right.height,
    );
    let label_w = 10usize;
    let value_w = (form.width as usize).saturating_sub(label_w + 2);
    let mut y = form.y;

    // Header: provider name + compact live test status
    let status_badge = match &pm.test_state {
        ProviderTestState::Idle => Span::raw(""),
        ProviderTestState::Testing => Span::styled(
            format!("  {} testing", app.anim.spinner_char()),
            Style::default().fg(ACCENT_BRIGHT),
        ),
        ProviderTestState::Ok(d) => Span::styled(
            format!("  ● {}ms", d.as_millis()),
            Style::default().fg(STATUS_OK),
        ),
        ProviderTestState::Failed => Span::styled(
            "  ● failed",
            Style::default().fg(STATUS_ERR),
        ),
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                preset.display_name,
                Style::default()
                    .fg(TEXT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  {}", preset.env_var),
                Style::default().fg(TEXT_DIM),
            ),
            status_badge,
        ])),
        Rect::new(form.x, y, form.width, 1),
    );
    y += 2;

    // Row 1: API Key
    let key_focused = !pm.focus_sidebar && pm.field == ProviderField::ApiKey;
    let streamer = app.config.streamer_mode;
    let key_display = if !pm.api_key_input.is_empty() {
        if streamer {
            "•••••••• (streamer mode)".to_string()
        } else if pm.reveal_key {
            pm.api_key_input.clone()
        } else {
            mask_key(&pm.api_key_input)
        }
    } else if let (Some(existing), _) = resolve_key(&app.config, preset.id) {
        if streamer {
            format!("•••••••• ({})", pm.key_source.badge())
        } else if pm.reveal_key {
            existing
        } else {
            format!("{} ({})", mask_key(&existing), pm.key_source.badge())
        }
    } else {
        preset.key_hint.to_string()
    };
    let key_placeholder = pm.api_key_input.is_empty() && !pm.key_source.is_set();
    y = render_flat_row(
        frame,
        form.x,
        y,
        form.width,
        "API Key",
        &truncate_end(&key_display, value_w),
        label_w,
        key_focused,
        key_placeholder,
    );

    // Row 2: Base URL
    let url_focused = !pm.focus_sidebar && pm.field == ProviderField::BaseUrl;
    let url_display = crate::agent::scrub::redact_url_for_display(
        &pm.base_url_input,
        pm.base_url_input.trim_end_matches('/') == preset.default_base_url.trim_end_matches('/'),
        streamer,
    );
    y = render_flat_row(
        frame,
        form.x,
        y,
        form.width,
        "Base URL",
        &truncate_end(&url_display, value_w),
        label_w,
        url_focused,
        false,
    );

    // Row 3: Model
    let model_focused = !pm.focus_sidebar && pm.field == ProviderField::Model;
    let model_label = if pm.fetching_models { "Model *" } else { "Model" };
    y = render_flat_row(
        frame,
        form.x,
        y,
        form.width,
        model_label,
        &truncate_end(&pm.model_input, value_w),
        label_w,
        model_focused,
        false,
    );

    // Optional live model picker list
    let bottom_reserve = 2u16;
    if pm.model_picker_open && y + bottom_reserve < form.y + form.height {
        let avail_h = (form.y + form.height).saturating_sub(y + bottom_reserve) as usize;
        let models = pm.available_models();
        let vis = avail_h.min(models.len()).min(5);
        let start = pm.model_picker_idx.saturating_sub(vis.saturating_sub(1));
        for (i, m) in models.iter().skip(start).take(vis).enumerate() {
            let abs = start + i;
            let sel = abs == pm.model_picker_idx;
            let line = Line::from(vec![
                Span::styled(
                    if sel { "> " } else { "  " },
                    Style::default().fg(ACCENT_BLUE),
                ),
                Span::styled(
                    truncate_end(m, form.width.saturating_sub(3) as usize),
                    Style::default()
                        .fg(if sel { ACCENT_BRIGHT } else { TEXT_MUTED })
                        .add_modifier(if sel { Modifier::BOLD } else { Modifier::empty() }),
                ),
            ]);
            frame.render_widget(Paragraph::new(line), Rect::new(form.x + label_w as u16, y, form.width.saturating_sub(label_w as u16), 1));
            y += 1;
        }
    }

    // Quiet single status message when present
    let status_y = form.y + form.height.saturating_sub(2);
    if let Some((ref msg, ok)) = pm.status_line {
        frame.render_widget(
            Paragraph::new(Span::styled(
                truncate_end(msg, form.width as usize),
                Style::default().fg(if ok { STATUS_OK } else { STATUS_WARN }),
            )),
            Rect::new(form.x, status_y, form.width, 1),
        );
    }

    // Single calm footer spanning the full inner bottom
    let foot_y = inner.y + inner.height.saturating_sub(1);
    let footer = Line::from(vec![
        Span::styled("  Tab", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" field ", Style::default().fg(TEXT_DIM)),
        Span::styled("←/→", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" prov ", Style::default().fg(TEXT_DIM)),
        Span::styled("^T", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" test ", Style::default().fg(TEXT_DIM)),
        Span::styled("^F", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" models ", Style::default().fg(TEXT_DIM)),
        Span::styled("^R", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" reveal ", Style::default().fg(TEXT_DIM)),
        Span::styled("^D", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" clear ", Style::default().fg(TEXT_DIM)),
        Span::styled("Enter", Style::default().fg(STATUS_OK)),
        Span::styled(" save ", Style::default().fg(TEXT_DIM)),
        Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" close", Style::default().fg(TEXT_DIM)),
    ]);
    frame.render_widget(Paragraph::new(footer), Rect::new(inner.x, foot_y, inner.width, 1));
}

#[allow(clippy::too_many_arguments)]
fn render_flat_row(
    frame: &mut Frame,
    x: u16,
    y: u16,
    width: u16,
    label: &str,
    value: &str,
    label_w: usize,
    focused: bool,
    is_placeholder: bool,
) -> u16 {
    let label_color = if focused { ACCENT_BLUE } else { TEXT_MUTED };
    let text_color = if is_placeholder { TEXT_DIM } else { TEXT_PRIMARY };
    let cursor = if focused { "▌" } else { "" };

    let line = Line::from(vec![
        Span::styled(
            format!("{label:<label_w$}"),
            Style::default()
                .fg(label_color)
                .add_modifier(if focused { Modifier::BOLD } else { Modifier::empty() }),
        ),
        Span::styled(value.to_string(), Style::default().fg(text_color)),
        Span::styled(cursor, Style::default().fg(ACCENT_BRIGHT)),
    ]);
    frame.render_widget(Paragraph::new(line), Rect::new(x, y, width, 1));

    let rule_w = (width as usize).saturating_sub(label_w);
    let rule_color = if focused { ACCENT_PRIMARY } else { BORDER_SUBTLE };
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(rule_w),
            Style::default().fg(rule_color),
        )),
        Rect::new(x + label_w as u16, y + 1, rule_w as u16, 1),
    );
    y + 3
}
