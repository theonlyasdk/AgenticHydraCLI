use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::events::PermissionRequest;
use crate::tui::text_util::truncate_end;
use crate::tui::theme::{
    ACCENT_BLUE, STATUS_ERR, STATUS_OK, STATUS_WARN, SURFACE_ELEVATED, TEXT_MUTED, TEXT_PRIMARY,
    TOOL_NAME,
};

pub fn render_permission_bar(frame: &mut Frame, area: Rect, req: &PermissionRequest) {
    frame.render_widget(Clear, area);
    let block = Block::default()
        .title(Span::styled(
            " ⚠ Permission Required ",
            Style::default()
                .fg(STATUS_WARN)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(STATUS_WARN))
        .style(Style::default().bg(SURFACE_ELEVATED));

    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height < 2 {
        return;
    }

    let preview = truncate_end(&req.preview, (inner.width as usize).saturating_sub(req.tool_name.len() + 6));
    let line1 = Line::from(vec![
        Span::styled(
            format!(" {} ", req.tool_name),
            Style::default()
                .fg(TOOL_NAME)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(preview, Style::default().fg(TEXT_PRIMARY)),
    ]);
    let line2 = Line::from(vec![
        Span::styled(" [y] ", Style::default().fg(STATUS_OK).add_modifier(Modifier::BOLD)),
        Span::styled("Allow once   ", Style::default().fg(TEXT_MUTED)),
        Span::styled("[a] ", Style::default().fg(ACCENT_BLUE).add_modifier(Modifier::BOLD)),
        Span::styled(format!("Allow {} for session   ", req.tool_name), Style::default().fg(TEXT_MUTED)),
        Span::styled("[n] ", Style::default().fg(STATUS_ERR).add_modifier(Modifier::BOLD)),
        Span::styled("Deny", Style::default().fg(TEXT_MUTED)),
    ]);
    frame.render_widget(Paragraph::new(vec![line1, line2]), inner);
}
