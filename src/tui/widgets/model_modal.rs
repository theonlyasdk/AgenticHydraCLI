use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::app::App;
use crate::tui::text_util::truncate_end;
use crate::tui::theme::{
    ACCENT_BLUE, ACCENT_BRIGHT, ACCENT_PRIMARY, STATUS_OK, SURFACE_ELEVATED, SURFACE_MODAL,
    TEXT_DIM, TEXT_MUTED, TEXT_PRIMARY,
};
use crate::tui::widgets::provider_modal::centered_rect;

pub fn render_model_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 68, 72, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let preset = app.active_provider_preset();
    let title = if app.model_modal.fetching {
        format!(
            " ◈ Select Model · {} ({} fetching…) ",
            preset.display_name,
            app.anim.spinner_char()
        )
    } else {
        format!(" ◈ Select Model · {} ", preset.display_name)
    };

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(ACCENT_BRIGHT)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT_PRIMARY))
        .style(Style::default().bg(SURFACE_MODAL));

    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.height < 6 || inner.width < 20 {
        return;
    }

    let mut y = inner.y;
    // Filter input with cursor properly placed before placeholder text
    let search_line = if app.model_modal.query.is_empty() {
        Line::from(vec![
            Span::styled(" > ", Style::default().fg(ACCENT_BLUE)),
            Span::styled("▌", Style::default().fg(ACCENT_BRIGHT)),
            Span::styled(
                "Type to filter or enter a custom model ID…",
                Style::default().fg(TEXT_DIM),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(" > ", Style::default().fg(ACCENT_BLUE)),
            Span::styled(&app.model_modal.query, Style::default().fg(TEXT_PRIMARY)),
            Span::styled("▌", Style::default().fg(ACCENT_BRIGHT)),
        ])
    };
    frame.render_widget(Paragraph::new(search_line), Rect::new(inner.x, y, inner.width, 1));
    y += 1;
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(TEXT_DIM),
        )),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;

    let models = app.filtered_model_modal();
    let total = models.len();
    let list_h = inner.height.saturating_sub(5) as usize;
    let active = app.active_model();
    let sel_idx = app.model_modal.selected_idx.min(total.saturating_sub(1));
    let start = sel_idx.saturating_sub(list_h.saturating_sub(1));
    let end = (start + list_h).min(total);

    if models.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "   No matching models — press Enter to use custom ID",
                Style::default().fg(TEXT_DIM),
            )),
            Rect::new(inner.x, y, inner.width, 1),
        );
    } else {
        for (idx, model) in models[start..end].iter().enumerate() {
            let abs = start + idx;
            let sel = abs == sel_idx;
            let is_cur = *model == active;
            let bg = if sel { SURFACE_ELEVATED } else { SURFACE_MODAL };
            let line = Line::from(vec![
                Span::styled(
                    if sel { " > " } else { "   " },
                    Style::default().fg(ACCENT_BLUE).bg(bg),
                ),
                Span::styled(
                    truncate_end(model, inner.width.saturating_sub(8) as usize),
                    Style::default()
                        .fg(if sel { ACCENT_BRIGHT } else { TEXT_MUTED })
                        .bg(bg)
                        .add_modifier(if sel { Modifier::BOLD } else { Modifier::empty() }),
                ),
                Span::styled(
                    if is_cur { " ●" } else { "" },
                    Style::default().fg(STATUS_OK).bg(bg),
                ),
            ]);
            frame.render_widget(Paragraph::new(line), Rect::new(inner.x, y, inner.width, 1));
            y += 1;
        }
    }

    let range_y = inner.y + inner.height.saturating_sub(2);
    let range_label = if total == 0 {
        " [0 models]".to_string()
    } else if app.model_modal.fetching {
        format!(" [{}-{} of {} models · loading live list…]", start + 1, end, total)
    } else {
        format!(" [{}-{} of {} models]", start + 1, end, total)
    };
    frame.render_widget(
        Paragraph::new(Span::styled(range_label, Style::default().fg(TEXT_DIM))),
        Rect::new(inner.x, range_y, inner.width, 1),
    );

    let foot_y = inner.y + inner.height.saturating_sub(1);
    let foot = Line::from(vec![
        Span::styled(" ↑/↓", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" navigate  ", Style::default().fg(TEXT_DIM)),
        Span::styled("Ctrl+F", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" refresh  ", Style::default().fg(TEXT_DIM)),
        Span::styled("Enter", Style::default().fg(STATUS_OK)),
        Span::styled(" use  ", Style::default().fg(TEXT_DIM)),
        Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" close", Style::default().fg(TEXT_DIM)),
    ]);
    frame.render_widget(Paragraph::new(foot), Rect::new(inner.x, foot_y, inner.width, 1));
}
