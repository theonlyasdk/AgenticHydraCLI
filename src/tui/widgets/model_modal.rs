use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::app::{split_model_vendor, App};
use crate::events::ModelProbeResult;
use crate::tui::text_util::truncate_end;
use crate::tui::theme::{
    ACCENT_BLUE, ACCENT_BRIGHT, ACCENT_PRIMARY, STATUS_ERR, STATUS_OK, STATUS_WARN,
    SURFACE_ELEVATED, SURFACE_MODAL, TEXT_DIM, TEXT_MUTED, TEXT_PRIMARY,
};
use crate::tui::widgets::provider_modal::centered_rect;

enum ModalRow<'a> {
    Header { name: &'a str, count: usize },
    Model { idx: usize, id: &'a str, display: &'a str },
}

fn build_modal_rows(models: &[String]) -> (Vec<ModalRow<'_>>, bool, usize) {
    let grouped = models.iter().any(|m| m.contains('/'));
    if !grouped {
        let rows = models
            .iter()
            .enumerate()
            .map(|(idx, id)| ModalRow::Model {
                idx,
                id: id.as_str(),
                display: id.as_str(),
            })
            .collect();
        return (rows, false, 0);
    }

    let mut rows = Vec::with_capacity(models.len() + 8);
    let mut groups = 0usize;
    let mut i = 0usize;
    while i < models.len() {
        let (vendor, _) = split_model_vendor(&models[i]);
        let mut j = i + 1;
        while j < models.len() && split_model_vendor(&models[j]).0.eq_ignore_ascii_case(vendor) {
            j += 1;
        }
        groups += 1;
        rows.push(ModalRow::Header {
            name: vendor,
            count: j - i,
        });
        for (idx, model) in models.iter().enumerate().take(j).skip(i) {
            let (_, short) = split_model_vendor(model);
            rows.push(ModalRow::Model {
                idx,
                id: model.as_str(),
                display: short,
            });
        }
        i = j;
    }
    (rows, true, groups)
}

pub fn render_model_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 76, 74, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let preset = app.active_provider_preset();
    let title = if app.model_modal.testing {
        format!(
            " ◈ Select Model · {} ({} testing {}/{}) ",
            preset.display_name,
            app.anim.spinner_char(),
            app.model_modal.probe_done,
            app.model_modal.probe_total
        )
    } else if app.model_modal.fetching {
        format!(
            " ◈ Select Model · {} ({} fetching…) ",
            preset.display_name,
            app.anim.spinner_char()
        )
    } else if app.model_modal.show_hidden {
        format!(" ◈ Select Model · {} (showing hidden) ", preset.display_name)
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
    let (rows, grouped, group_count) = build_modal_rows(&models);
    let list_h = inner.height.saturating_sub(5) as usize;
    let active = app.active_model();
    let sel_idx = app.model_modal.selected_idx.min(total.saturating_sub(1));
    let sel_row = rows
        .iter()
        .position(|r| matches!(r, ModalRow::Model { idx, .. } if *idx == sel_idx))
        .unwrap_or(0);
    let mut start = if app.model_modal.testing {
        let max_start = rows.len().saturating_sub(list_h);
        sel_row.saturating_sub(list_h / 2).min(max_start)
    } else {
        sel_row.saturating_sub(list_h.saturating_sub(1))
    };
    if list_h >= 2
        && start > 0
        && sel_row == start
        && matches!(rows.get(sel_row - 1), Some(ModalRow::Header { .. }))
    {
        start -= 1;
    }
    let end = (start + list_h).min(rows.len());

    let mut first_vis_model: Option<usize> = None;
    let mut last_vis_model: Option<usize> = None;

    if models.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "   No matching models — press Enter to use custom ID",
                Style::default().fg(TEXT_DIM),
            )),
            Rect::new(inner.x, y, inner.width, 1),
        );
    } else {
        for row in &rows[start..end] {
            match row {
                ModalRow::Header { name, count } => {
                    let label = format!(" ─ {name} ({count}) ");
                    let pad = (inner.width as usize).saturating_sub(label.chars().count());
                    let line = Line::from(vec![
                        Span::styled(
                            label,
                            Style::default()
                                .fg(ACCENT_BLUE)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled("─".repeat(pad), Style::default().fg(TEXT_DIM)),
                    ]);
                    frame.render_widget(
                        Paragraph::new(line),
                        Rect::new(inner.x, y, inner.width, 1),
                    );
                    y += 1;
                }
                ModalRow::Model { idx, id, display } => {
                    let abs = *idx;
                    first_vis_model.get_or_insert(abs + 1);
                    last_vis_model = Some(abs + 1);

                    let sel = abs == sel_idx;
                    let is_cur = *id == active;
                    let is_probing = app.model_modal.probing_models.contains(*id);
                    let is_hidden = app.config.is_model_hidden(&app.config.active_provider, id);
                    let bg = if sel || is_probing { SURFACE_ELEVATED } else { SURFACE_MODAL };

                    let (badge_txt, badge_col) = if is_probing {
                        (format!(" {} testing…", app.anim.spinner_char()), STATUS_WARN)
                    } else {
                        match app.model_modal.probe_results.get(*id) {
                            Some(ModelProbeResult::Ok(d)) => {
                                (format!(" ✓ {}ms", d.as_millis()), STATUS_OK)
                            }
                            Some(ModelProbeResult::RateLimited(e)) => {
                                (format!(" ⏳ {e}"), STATUS_WARN)
                            }
                            Some(ModelProbeResult::Failed(e)) => (format!(" ✗ {e}"), STATUS_ERR),
                            None if is_hidden => (" hidden".to_string(), STATUS_ERR),
                            None => (String::new(), TEXT_DIM),
                        }
                    };
                    let prefix = if grouped {
                        if sel { "  > " } else { "    " }
                    } else if sel {
                        " > "
                    } else {
                        "   "
                    };
                    let reserve = prefix.chars().count() + 4 + badge_txt.chars().count();
                    let name_w = (inner.width as usize).saturating_sub(reserve).max(10);

                    let line = Line::from(vec![
                        Span::styled(prefix, Style::default().fg(ACCENT_BLUE).bg(bg)),
                        Span::styled(
                            truncate_end(display, name_w),
                            Style::default()
                                .fg(if is_probing {
                                    STATUS_WARN
                                } else if is_hidden {
                                    TEXT_DIM
                                } else if sel {
                                    ACCENT_BRIGHT
                                } else {
                                    TEXT_MUTED
                                })
                                .bg(bg)
                                .add_modifier(if sel || is_probing {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(badge_txt, Style::default().fg(badge_col).bg(bg)),
                        Span::styled(
                            if is_cur { " ●" } else { "" },
                            Style::default().fg(STATUS_OK).bg(bg),
                        ),
                    ]);
                    frame.render_widget(
                        Paragraph::new(line).style(Style::default().bg(bg)),
                        Rect::new(inner.x, y, inner.width, 1),
                    );
                    y += 1;
                }
            }
        }
    }

    let hidden_count = app.config.hidden_models_count(&app.config.active_provider);
    let vis_from = first_vis_model.unwrap_or(1);
    let vis_to = last_vis_model.unwrap_or(total);
    let group_note = if grouped {
        format!(" · {group_count} providers")
    } else {
        String::new()
    };
    let range_y = inner.y + inner.height.saturating_sub(2);
    let range_label = if total == 0 {
        if hidden_count > 0 && !app.model_modal.show_hidden {
            format!(" [0 shown · {hidden_count} hidden — Ctrl+H to reshow]")
        } else {
            " [0 models]".to_string()
        }
    } else if app.model_modal.testing {
        format!(
            " [{vis_from}-{vis_to} of {total} shown{group_note} · tested {}/{} · {hidden_count} hidden]",
            app.model_modal.probe_done,
            app.model_modal.probe_total,
        )
    } else if app.model_modal.fetching {
        format!(" [{vis_from}-{vis_to} of {total} models{group_note} · loading live list…]")
    } else if hidden_count > 0 {
        let mode_note = if app.model_modal.show_hidden { "showing" } else { "hidden" };
        format!(" [{vis_from}-{vis_to} of {total} models{group_note} · {hidden_count} {mode_note}]")
    } else {
        format!(" [{vis_from}-{vis_to} of {total} models{group_note}]")
    };
    frame.render_widget(
        Paragraph::new(Span::styled(range_label, Style::default().fg(TEXT_DIM))),
        Rect::new(inner.x, range_y, inner.width, 1),
    );

    let foot_y = inner.y + inner.height.saturating_sub(1);
    let foot = Line::from(vec![
        Span::styled(" Ctrl+T", Style::default().fg(STATUS_OK)),
        Span::styled(
            if app.model_modal.testing { " stop  " } else { " test all  " },
            Style::default().fg(TEXT_DIM),
        ),
        Span::styled("Ctrl+H", Style::default().fg(ACCENT_BRIGHT)),
        Span::styled(
            if app.model_modal.show_hidden { " hide bad  " } else { " show bad  " },
            Style::default().fg(TEXT_DIM),
        ),
        Span::styled("Ctrl+R", Style::default().fg(STATUS_WARN)),
        Span::styled(" reset  ", Style::default().fg(TEXT_DIM)),
        Span::styled("Ctrl+F", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" refresh  ", Style::default().fg(TEXT_DIM)),
        Span::styled("Enter", Style::default().fg(STATUS_OK)),
        Span::styled(" use", Style::default().fg(TEXT_DIM)),
    ]);
    frame.render_widget(Paragraph::new(foot), Rect::new(inner.x, foot_y, inner.width, 1));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_vendor_prefixed_models_with_counts() {
        let models = vec![
            "google/gemma-3-12b-it".to_string(),
            "google/gemma-3-4b-it".to_string(),
            "nvidia/nemotron-3-ultra-550b-a55b".to_string(),
            "custom-local".to_string(),
        ];
        let (rows, grouped, count) = build_modal_rows(&models);
        assert!(grouped);
        assert_eq!(count, 3);
        assert_eq!(rows.len(), 7);
        assert!(matches!(rows[0], ModalRow::Header { name: "google", count: 2 }));
        assert!(matches!(rows[1], ModalRow::Model { idx: 0, display: "gemma-3-12b-it", .. }));
        assert!(matches!(rows[2], ModalRow::Model { idx: 1, display: "gemma-3-4b-it", .. }));
        assert!(matches!(rows[3], ModalRow::Header { name: "nvidia", count: 1 }));
        assert!(matches!(rows[5], ModalRow::Header { name: "other", count: 1 }));
        assert!(matches!(rows[6], ModalRow::Model { idx: 3, display: "custom-local", .. }));
    }

    #[test]
    fn keeps_flat_list_when_no_vendor_prefixes() {
        let models = vec![
            "gemini-4-carbon".to_string(),
            "gemini-4-hydrogen".to_string(),
        ];
        let (rows, grouped, count) = build_modal_rows(&models);
        assert!(!grouped);
        assert_eq!(count, 0);
        assert_eq!(rows.len(), 2);
        assert!(matches!(rows[0], ModalRow::Model { idx: 0, display: "gemini-4-carbon", .. }));
    }
}
