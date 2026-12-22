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
    let target_h = ((area.height as u32 * pct_h as u32) / 100).clamp(20, 30) as u16;
    let w = target_w.min(area.width.saturating_sub(2));
    let h = ((target_h as f32) * (0.72 + 0.28 * p)).round().max(12.0) as u16;
    let h = h.min(area.height.saturating_sub(2));
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

pub fn render_provider_modal(frame: &mut Frame, area: Rect, app: &App) {
    let modal_rect = centered_rect(area, 86, 84, app.anim.modal_progress);
    frame.render_widget(Clear, modal_rect);

    let outer = Block::default()
        .title(Span::styled(
            " ◈ Providers & API Keys ",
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
        .constraints([Constraint::Length(24), Constraint::Min(28)])
        .split(inner);

    let left = chunks[0];
    let right = chunks[1];

    // Left sidebar: provider list with status dots
    let sidebar_block = Block::default()
        .borders(Borders::RIGHT)
        .border_style(Style::default().fg(BORDER_SUBTLE));
    let sb_inner = sidebar_block.inner(left);
    frame.render_widget(sidebar_block, left);

    let mut sb_lines = Vec::new();
    sb_lines.push(Line::from(Span::styled(
        "PROVIDERS",
        Style::default()
            .fg(TEXT_DIM)
            .add_modifier(Modifier::BOLD),
    )));
    sb_lines.push(Line::from(""));

    for (idx, preset) in PROVIDER_PRESETS.iter().enumerate() {
        let selected = idx == app.provider_modal.selected_idx;
        let is_active = app.config.active_provider == preset.id;
        let (_, src) = resolve_key(&app.config, preset.id);
        let (dot, dot_color) = if src.is_set() || !preset.requires_key {
            ("●", STATUS_OK)
        } else {
            ("○", TEXT_DIM)
        };

        let bg = if selected {
            SURFACE_ELEVATED
        } else {
            SURFACE_MODAL
        };
        let marker = if selected && app.provider_modal.focus_sidebar {
            "▸"
        } else {
            " "
        };
        let active_star = if is_active { " ★" } else { "" };

        sb_lines.push(Line::from(vec![
            Span::styled(marker, Style::default().fg(ACCENT_BRIGHT).bg(bg)),
            Span::styled(format!("{dot} "), Style::default().fg(dot_color).bg(bg)),
            Span::styled(
                format!("{}{}", preset.display_name, active_star),
                Style::default()
                    .fg(if selected { ACCENT_BRIGHT } else { TEXT_PRIMARY })
                    .bg(bg)
                    .add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() }),
            ),
        ]));
        sb_lines.push(Line::from(Span::styled(
            format!("   {}", src.badge()),
            Style::default().fg(TEXT_DIM).bg(bg),
        )));
    }

    frame.render_widget(Paragraph::new(sb_lines), sb_inner);

    // Right panel: selected provider configuration form
    let pm = &app.provider_modal;
    let preset = pm.current_preset();
    let form = Rect::new(
        right.x + 2,
        right.y,
        right.width.saturating_sub(3),
        right.height,
    );

    let mut y = form.y;

    // Header row with provider name + test badge
    let test_badge = match &pm.test_state {
        ProviderTestState::Idle => Span::raw(""),
        ProviderTestState::Testing => Span::styled(
            format!("  {} testing…", app.anim.spinner_char()),
            Style::default().fg(ACCENT_BRIGHT),
        ),
        ProviderTestState::Ok(d) => Span::styled(
            format!("  ● {}ms OK", d.as_millis()),
            Style::default().fg(STATUS_OK).add_modifier(Modifier::BOLD),
        ),
        ProviderTestState::Failed => Span::styled(
            "  ● failed",
            Style::default().fg(STATUS_ERR).add_modifier(Modifier::BOLD),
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
                format!("  ({})", preset.docs_url),
                Style::default().fg(TEXT_DIM),
            ),
            test_badge,
        ])),
        Rect::new(form.x, y, form.width, 1),
    );
    y += 1;
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!("Env fallback: {}  ·  Key source: {}", preset.env_var, pm.key_source.badge()),
            Style::default().fg(TEXT_MUTED),
        )),
        Rect::new(form.x, y, form.width, 1),
    );
    y += 2;

    // Field 1: API Key
    let key_focused = !pm.focus_sidebar && pm.field == ProviderField::ApiKey;
    let key_display = if !pm.api_key_input.is_empty() {
        if pm.reveal_key {
            pm.api_key_input.clone()
        } else {
            mask_key(&pm.api_key_input)
        }
    } else if let (Some(existing), _) = resolve_key(&app.config, preset.id) {
        if pm.reveal_key {
            existing
        } else {
            format!("{}  (stored — type to replace)", mask_key(&existing))
        }
    } else {
        format!("Enter key ({})", preset.key_hint)
    };
    let key_is_placeholder = pm.api_key_input.is_empty() && !pm.key_source.is_set();
    y = render_input_box(
        frame,
        form.x,
        y,
        form.width,
        "API Key (Ctrl+R reveal · Ctrl+D remove)",
        &truncate_end(&key_display, form.width.saturating_sub(4) as usize),
        key_focused,
        key_is_placeholder,
    );

    // Field 2: Base URL
    let url_focused = !pm.focus_sidebar && pm.field == ProviderField::BaseUrl;
    y = render_input_box(
        frame,
        form.x,
        y,
        form.width,
        "Base URL",
        &truncate_end(&pm.base_url_input, form.width.saturating_sub(4) as usize),
        url_focused,
        false,
    );

    // Field 3: Default Model
    let model_focused = !pm.focus_sidebar && pm.field == ProviderField::Model;
    let model_label = if pm.fetching_models {
        "Default Model (fetching /models…)"
    } else {
        "Default Model (Ctrl+F fetch live list)"
    };
    y = render_input_box(
        frame,
        form.x,
        y,
        form.width,
        model_label,
        &truncate_end(&pm.model_input, form.width.saturating_sub(4) as usize),
        model_focused,
        false,
    );

    // Optional fetched model picker list
    let bottom_reserve = 3u16;
    if pm.model_picker_open && y + bottom_reserve < form.y + form.height {
        let avail_h = (form.y + form.height).saturating_sub(y + bottom_reserve) as usize;
        let models = pm.available_models();
        let vis = avail_h.min(models.len()).min(5);
        let start = pm
            .model_picker_idx
            .saturating_sub(vis.saturating_sub(1));
        for (i, m) in models.iter().skip(start).take(vis).enumerate() {
            let abs = start + i;
            let sel = abs == pm.model_picker_idx;
            let line = Line::from(vec![
                Span::styled(
                    if sel { "> " } else { "  " },
                    Style::default().fg(ACCENT_BLUE),
                ),
                Span::styled(
                    truncate_end(m, form.width.saturating_sub(4) as usize),
                    Style::default()
                        .fg(if sel { ACCENT_BRIGHT } else { TEXT_MUTED })
                        .add_modifier(if sel { Modifier::BOLD } else { Modifier::empty() }),
                ),
            ]);
            frame.render_widget(Paragraph::new(line), Rect::new(form.x, y, form.width, 1));
            y += 1;
        }
    }

    // Status message line
    let status_y = form.y + form.height.saturating_sub(2);
    if let Some((ref msg, ok)) = pm.status_line {
        let color = if ok { STATUS_OK } else { STATUS_WARN };
        frame.render_widget(
            Paragraph::new(Span::styled(
                truncate_end(msg, form.width as usize),
                Style::default().fg(color),
            )),
            Rect::new(form.x, status_y, form.width, 1),
        );
    }

    // Footer keycaps
    let foot_y = form.y + form.height.saturating_sub(1);
    let footer = Line::from(vec![
        Span::styled("Tab", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" field  ", Style::default().fg(TEXT_DIM)),
        Span::styled("←/→", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" provider  ", Style::default().fg(TEXT_DIM)),
        Span::styled("Ctrl+T", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" test  ", Style::default().fg(TEXT_DIM)),
        Span::styled("Ctrl+F", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" models  ", Style::default().fg(TEXT_DIM)),
        Span::styled("Enter", Style::default().fg(STATUS_OK)),
        Span::styled(" save  ", Style::default().fg(TEXT_DIM)),
        Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" close", Style::default().fg(TEXT_DIM)),
    ]);
    frame.render_widget(Paragraph::new(footer), Rect::new(form.x, foot_y, form.width, 1));
}

#[allow(clippy::too_many_arguments)]
fn render_input_box(
    frame: &mut Frame,
    x: u16,
    y: u16,
    width: u16,
    label: &str,
    value: &str,
    focused: bool,
    is_placeholder: bool,
) -> u16 {
    let border_color = if focused { ACCENT_BRIGHT } else { BORDER_SUBTLE };
    let label_color = if focused { ACCENT_BRIGHT } else { TEXT_MUTED };
    let text_color = if is_placeholder { TEXT_DIM } else { TEXT_PRIMARY };
    let cursor = if focused { "▌" } else { "" };

    let block = Block::default()
        .title(Span::styled(
            format!(" {label} "),
            Style::default().fg(label_color),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(if focused { SURFACE_ELEVATED } else { SURFACE_MODAL }));

    let area = Rect::new(x, y, width, 3);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(value.to_string(), Style::default().fg(text_color)),
            Span::styled(cursor, Style::default().fg(ACCENT_BRIGHT)),
        ])),
        inner,
    );
    y + 3
}
