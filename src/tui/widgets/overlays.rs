use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::agent::message::{estimate_tokens_from_chars, Role};
use crate::app::App;
use crate::commands::SLASH_COMMANDS;
use crate::config::providers::PROVIDER_PRESETS;
use crate::tui::text_util::{format_duration, format_tokens, truncate_end, truncate_middle, wrap_text};
use crate::tui::theme::{
    ACCENT_BLUE, ACCENT_BRIGHT, ACCENT_PRIMARY, ACCENT_PURPLE, BORDER_SUBTLE, STATUS_ERR,
    STATUS_OK, STATUS_WARN, SURFACE_ELEVATED, SURFACE_MODAL, TEXT_DIM, TEXT_MUTED, TEXT_PRIMARY,
    TOOL_NAME,
};
use crate::tui::widgets::markdown::render_diff_lines;
use crate::tui::widgets::provider_modal::centered_rect;

#[derive(Debug, Clone)]
pub enum PaletteAction {
    Slash(&'static str),
    Provider(&'static str),
    Model(String),
    Session(std::path::PathBuf),
    AttachFile(String),
}

#[derive(Debug, Clone)]
pub struct PaletteEntry {
    pub kind_tag: &'static str,
    pub label: String,
    pub detail: String,
    pub action: PaletteAction,
}

pub fn build_palette_entries(app: &App) -> Vec<PaletteEntry> {
    let q = app.palette_query.trim().to_lowercase();
    let mut entries = Vec::new();

    for cmd in SLASH_COMMANDS {
        entries.push(PaletteEntry {
            kind_tag: "cmd",
            label: cmd.name.to_string(),
            detail: cmd.description.to_string(),
            action: PaletteAction::Slash(cmd.name),
        });
    }

    for custom in &app.custom_commands {
        entries.push(PaletteEntry {
            kind_tag: "md",
            label: custom.name.clone(),
            detail: format!("{} ({})", custom.description, custom.source_label),
            action: PaletteAction::AttachFile(format!("CUSTOM_CMD:{}", custom.name)),
        });
    }

    for preset in PROVIDER_PRESETS {
        entries.push(PaletteEntry {
            kind_tag: "prov",
            label: format!("Switch → {}", preset.display_name),
            detail: preset.default_base_url.to_string(),
            action: PaletteAction::Provider(preset.id),
        });
    }

    for m in &app.model_modal.models {
        if entries.len() > 250 {
            break;
        }
        entries.push(PaletteEntry {
            kind_tag: "model",
            label: m.clone(),
            detail: app.active_provider_preset().display_name.to_string(),
            action: PaletteAction::Model(m.clone()),
        });
    }

    for s in app.sessions_cache.iter().take(15) {
        entries.push(PaletteEntry {
            kind_tag: "sess",
            label: s.title.clone(),
            detail: format!("{} · {}", s.updated_at, s.model),
            action: PaletteAction::Session(s.path.clone()),
        });
    }

    if !q.is_empty() {
        for f in crate::tui::file_index::filter_files(&app.file_index, &q, 10) {
            entries.push(PaletteEntry {
                kind_tag: "file",
                label: format!("@{f}"),
                detail: "Attach workspace file".to_string(),
                action: PaletteAction::AttachFile(f.clone()),
            });
        }
    }

    if q.is_empty() {
        return entries;
    }

    entries
        .into_iter()
        .filter(|e| {
            e.label.to_lowercase().contains(&q)
                || e.detail.to_lowercase().contains(&q)
                || e.kind_tag.contains(&q)
        })
        .collect()
}

pub fn render_palette_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 76, 70, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " ◈ Command Palette (Ctrl+K) ",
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
    if inner.height < 6 || inner.width < 24 {
        return;
    }

    let mut y = inner.y;
    let search_line = if app.palette_query.is_empty() {
        Line::from(vec![
            Span::styled(" > ", Style::default().fg(ACCENT_BLUE)),
            Span::styled("▌", Style::default().fg(ACCENT_BRIGHT)),
            Span::styled(
                "Search commands, models, providers, sessions, files…",
                Style::default().fg(TEXT_DIM),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(" > ", Style::default().fg(ACCENT_BLUE)),
            Span::styled(&app.palette_query, Style::default().fg(TEXT_PRIMARY)),
            Span::styled("▌", Style::default().fg(ACCENT_BRIGHT)),
        ])
    };
    frame.render_widget(Paragraph::new(search_line), Rect::new(inner.x, y, inner.width, 1));
    y += 1;
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(BORDER_SUBTLE),
        )),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;

    let items = build_palette_entries(app);
    let total = items.len();
    let list_h = inner.height.saturating_sub(4) as usize;
    let sel_idx = app.palette_selected.min(total.saturating_sub(1));
    let start = sel_idx.saturating_sub(list_h.saturating_sub(1));
    let end = (start + list_h).min(total);

    for (i, entry) in items[start..end].iter().enumerate() {
        let abs = start + i;
        let sel = abs == sel_idx;
        let bg = if sel { SURFACE_ELEVATED } else { SURFACE_MODAL };
        let tag_color = match entry.kind_tag {
            "cmd" => ACCENT_BLUE,
            "prov" => STATUS_OK,
            "model" => TOOL_NAME,
            "sess" => ACCENT_PURPLE,
            _ => ACCENT_BRIGHT,
        };
        let label_w = 28usize.min((inner.width as usize) / 2);
        let label = format!("{:<w$}", truncate_end(&entry.label, label_w), w = label_w);
        let det_budget = (inner.width as usize).saturating_sub(label_w + 11);
        let detail = truncate_end(&entry.detail, det_budget);
        let line = Line::from(vec![
            Span::styled(if sel { " > " } else { "   " }, Style::default().fg(ACCENT_BLUE).bg(bg)),
            Span::styled(format!("[{:<5}] ", entry.kind_tag), Style::default().fg(tag_color).bg(bg)),
            Span::styled(
                label,
                Style::default()
                    .fg(if sel { ACCENT_BRIGHT } else { TEXT_PRIMARY })
                    .bg(bg)
                    .add_modifier(if sel { Modifier::BOLD } else { Modifier::empty() }),
            ),
            Span::styled(detail, Style::default().fg(TEXT_DIM).bg(bg)),
        ]);
        frame.render_widget(Paragraph::new(line), Rect::new(inner.x, y + i as u16, inner.width, 1));
    }

    let foot_y = inner.y + inner.height.saturating_sub(1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" ↑/↓", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" navigate  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Enter", Style::default().fg(STATUS_OK)),
            Span::styled(" run  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
            Span::styled(format!(" close  ({total} matches)"), Style::default().fg(TEXT_DIM)),
        ])),
        Rect::new(inner.x, foot_y, inner.width, 1),
    );
}

pub fn render_sessions_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 76, 70, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " ◈ Saved Sessions (/sessions) ",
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
    if inner.height < 6 {
        return;
    }

    let mut y = inner.y;
    let search_line = if app.sessions_query.is_empty() {
        Line::from(vec![
            Span::styled(" > ", Style::default().fg(ACCENT_BLUE)),
            Span::styled("▌", Style::default().fg(ACCENT_BRIGHT)),
            Span::styled("Search saved sessions…", Style::default().fg(TEXT_DIM)),
        ])
    } else {
        Line::from(vec![
            Span::styled(" > ", Style::default().fg(ACCENT_BLUE)),
            Span::styled(&app.sessions_query, Style::default().fg(TEXT_PRIMARY)),
            Span::styled("▌", Style::default().fg(ACCENT_BRIGHT)),
        ])
    };
    frame.render_widget(Paragraph::new(search_line), Rect::new(inner.x, y, inner.width, 1));
    y += 1;
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(BORDER_SUBTLE),
        )),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;

    let filtered = app.filtered_sessions();
    if filtered.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "   No saved sessions yet.",
                Style::default().fg(TEXT_DIM),
            )),
            Rect::new(inner.x, y, inner.width, 1),
        );
    } else {
        let list_h = (inner.height.saturating_sub(4) / 2).max(1) as usize;
        let sel_idx = app.sessions_selected.min(filtered.len().saturating_sub(1));
        let start = sel_idx.saturating_sub(list_h.saturating_sub(1));
        for (i, s) in filtered.iter().skip(start).take(list_h).enumerate() {
            let abs = start + i;
            let sel = abs == sel_idx;
            let bg = if sel { SURFACE_ELEVATED } else { SURFACE_MODAL };
            let title = truncate_end(&s.title, inner.width.saturating_sub(6) as usize);
            let meta = format!(
                "{} · {} · {} tok · {}",
                s.updated_at,
                s.model,
                format_tokens(s.total_usage.input_tokens + s.total_usage.output_tokens),
                truncate_middle(
                    &crate::agent::scrub::redact_path_for_display(
                        &s.cwd.display().to_string(),
                        app.config.streamer_mode,
                    ),
                    32,
                )
            );
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(if sel { " > " } else { "   " }, Style::default().fg(ACCENT_BLUE).bg(bg)),
                    Span::styled(
                        title,
                        Style::default()
                            .fg(if sel { ACCENT_BRIGHT } else { TEXT_PRIMARY })
                            .bg(bg)
                            .add_modifier(if sel { Modifier::BOLD } else { Modifier::empty() }),
                    ),
                ])),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
            frame.render_widget(
                Paragraph::new(Span::styled(
                    format!("   {}", truncate_end(&meta, inner.width.saturating_sub(4) as usize)),
                    Style::default().fg(TEXT_DIM).bg(bg),
                )),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
    }

    let foot_y = inner.y + inner.height.saturating_sub(1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" ↑/↓", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" move  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Enter", Style::default().fg(STATUS_OK)),
            Span::styled(" resume  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Ctrl+D", Style::default().fg(STATUS_ERR)),
            Span::styled(" delete  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" close", Style::default().fg(TEXT_DIM)),
        ])),
        Rect::new(inner.x, foot_y, inner.width, 1),
    );
}

pub fn render_diff_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 86, 80, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " ◈ Session Diff & Undo (/diff) ",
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
    if inner.height < 8 || inner.width < 32 {
        return;
    }

    if app.snapshots.is_empty() {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  No file edits or creations captured in this session yet.",
                    Style::default().fg(TEXT_MUTED),
                )),
                Line::from(Span::styled(
                    "  Press Esc to close.",
                    Style::default().fg(TEXT_DIM),
                )),
            ]),
            inner,
        );
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(28), Constraint::Min(24)])
        .split(Rect::new(inner.x, inner.y, inner.width, inner.height.saturating_sub(1)));

    let left_block = Block::default()
        .borders(Borders::RIGHT)
        .border_style(Style::default().fg(BORDER_SUBTLE));
    let left_inner = left_block.inner(chunks[0]);
    frame.render_widget(left_block, chunks[0]);

    let sel_idx = app.diff_selected.min(app.snapshots.len() - 1);
    let mut left_lines = Vec::new();
    for (idx, snap) in app.snapshots.iter().enumerate() {
        let sel = idx == sel_idx;
        let bg = if sel { SURFACE_ELEVATED } else { SURFACE_MODAL };
        let status = if snap.reverted { "↩" } else if snap.original.is_none() { "+" } else { "~" };
        let scol = if snap.reverted { TEXT_DIM } else if snap.original.is_none() { STATUS_OK } else { TOOL_NAME };
        left_lines.push(Line::from(vec![
            Span::styled(if sel { ">" } else { " " }, Style::default().fg(ACCENT_BLUE).bg(bg)),
            Span::styled(format!(" {status} "), Style::default().fg(scol).bg(bg)),
            Span::styled(
                truncate_middle(&snap.display_path, left_inner.width.saturating_sub(5) as usize),
                Style::default()
                    .fg(if sel { ACCENT_BRIGHT } else if snap.reverted { TEXT_DIM } else { TEXT_PRIMARY })
                    .bg(bg),
            ),
        ]));
    }
    frame.render_widget(Paragraph::new(left_lines), left_inner);

    let active = &app.snapshots[sel_idx];
    let right_inner = Rect::new(
        chunks[1].x + 1,
        chunks[1].y,
        chunks[1].width.saturating_sub(2),
        chunks[1].height,
    );
    let mut diff_lines = vec![Line::from(vec![
        Span::styled(
            active.display_path.clone(),
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                "  [{}]{}",
                active.timestamp,
                if active.reverted { " REVERTED" } else { "" }
            ),
            Style::default().fg(if active.reverted { STATUS_WARN } else { TEXT_DIM }),
        ),
    ])];
    diff_lines.extend(render_diff_lines(
        &active.diff,
        "",
        right_inner.height.saturating_sub(2) as usize,
    ));
    frame.render_widget(Paragraph::new(diff_lines), right_inner);

    let foot_y = inner.y + inner.height.saturating_sub(1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" ↑/↓", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" select file  ", Style::default().fg(TEXT_DIM)),
            Span::styled("u", Style::default().fg(STATUS_WARN)),
            Span::styled(" undo selected  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" close", Style::default().fg(TEXT_DIM)),
        ])),
        Rect::new(inner.x, foot_y, inner.width, 1),
    );
}

pub fn render_tasks_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 82, 76, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " ◈ Streaming Shell Tasks (/tasks) ",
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
    if app.shell_tasks.is_empty() {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  No shell commands executed in this session yet.",
                    Style::default().fg(TEXT_MUTED),
                )),
            ]),
            inner,
        );
        return;
    }

    let sel_idx = app.tasks_selected.min(app.shell_tasks.len() - 1);
    let mut y = inner.y;
    let list_h = 5usize.min(app.shell_tasks.len());
    let start = sel_idx.saturating_sub(list_h.saturating_sub(1));
    for (i, t) in app.shell_tasks.iter().skip(start).take(list_h).enumerate() {
        let abs = start + i;
        let sel = abs == sel_idx;
        let bg = if sel { SURFACE_ELEVATED } else { SURFACE_MODAL };
        let (dot, col) = if t.running {
            (app.anim.pulse_dot_char(), ACCENT_BRIGHT)
        } else if t.success {
            ("●", STATUS_OK)
        } else {
            ("●", STATUS_ERR)
        };
        let dur = format_duration(t.elapsed.unwrap_or_else(|| t.started_at.elapsed()));
        let line = Line::from(vec![
            Span::styled(if sel { " > " } else { "   " }, Style::default().fg(ACCENT_BLUE).bg(bg)),
            Span::styled(format!("{dot} "), Style::default().fg(col).bg(bg)),
            Span::styled(format!("[{}] ", t.started_label), Style::default().fg(TEXT_DIM).bg(bg)),
            Span::styled(
                truncate_end(&t.command, inner.width.saturating_sub(24) as usize),
                Style::default().fg(if sel { ACCENT_BRIGHT } else { TEXT_PRIMARY }).bg(bg),
            ),
            Span::styled(format!("  {dur}"), Style::default().fg(TEXT_MUTED).bg(bg)),
        ]);
        frame.render_widget(Paragraph::new(line), Rect::new(inner.x, y, inner.width, 1));
        y += 1;
    }

    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(BORDER_SUBTLE),
        )),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;

    let out_h = (inner.y + inner.height).saturating_sub(y + 1) as usize;
    let task = &app.shell_tasks[sel_idx];
    let tail_start = task.lines.len().saturating_sub(out_h);
    let out_lines: Vec<Line<'static>> = task.lines[tail_start..]
        .iter()
        .map(|l| {
            Line::from(Span::styled(
                truncate_end(l, inner.width.saturating_sub(2) as usize),
                Style::default().fg(TEXT_MUTED),
            ))
        })
        .collect();
    frame.render_widget(
        Paragraph::new(out_lines),
        Rect::new(inner.x + 1, y, inner.width.saturating_sub(2), out_h as u16),
    );

    let foot_y = inner.y + inner.height.saturating_sub(1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" ↑/↓", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" select task  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" close", Style::default().fg(TEXT_DIM)),
        ])),
        Rect::new(inner.x, foot_y, inner.width, 1),
    );
}

pub fn render_context_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 70, 56, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " ◈ Context Budget Breakdown (/context) ",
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
    if inner.height < 10 || inner.width < 32 {
        return;
    }

    let mut sys_tok = 0u64;
    let mut mem_tok = 0u64;
    let mut img_tok = 0u64;
    let mut tool_tok = 0u64;
    let mut chat_tok = 0u64;

    if let Some(ref mem) = app.project_memory {
        mem_tok = estimate_tokens_from_chars(mem.content.len());
    }
    for m in &app.history {
        let t = estimate_tokens_from_chars(m.content.len());
        img_tok += (m.images.len() as u64) * 512;
        match m.role {
            Role::System => sys_tok += t.saturating_sub(mem_tok),
            Role::Tool => tool_tok += t,
            Role::User | Role::Assistant => chat_tok += t,
        }
    }

    let used = sys_tok + mem_tok + img_tok + tool_tok + chat_tok;
    let window = app
        .config
        .effective_context_window(&app.active_model())
        .max(1);
    let free = window.saturating_sub(used);

    // Stacked horizontal bar
    let bar_w = inner.width.saturating_sub(4) as usize;
    let segs: &[(&str, u64, Color)] = &[
        ("System Prompt", sys_tok, ACCENT_BLUE),
        ("Project Memory", mem_tok, ACCENT_BRIGHT),
        ("Images", img_tok, ACCENT_PURPLE),
        ("Tool Outputs", tool_tok, STATUS_WARN),
        ("Chat History", chat_tok, STATUS_OK),
    ];

    let mut bar_spans = Vec::new();
    let mut filled = 0usize;
    for (_, tok, col) in segs {
        let w = ((*tok as f64 / window as f64) * bar_w as f64).round() as usize;
        let w = w.min(bar_w.saturating_sub(filled));
        if w > 0 {
            bar_spans.push(Span::styled("█".repeat(w), Style::default().fg(*col)));
            filled += w;
        }
    }
    if filled < bar_w {
        bar_spans.push(Span::styled(
            "░".repeat(bar_w - filled),
            Style::default().fg(BORDER_SUBTLE),
        ));
    }

    let mut y = inner.y + 1;
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("  Total: ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                format!("{} / {} tokens ({}%)", format_tokens(used), format_tokens(window), app.context_pct()),
                Style::default().fg(TEXT_PRIMARY).add_modifier(Modifier::BOLD),
            ),
        ])),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 2;
    frame.render_widget(
        Paragraph::new(Line::from(bar_spans)),
        Rect::new(inner.x + 2, y, bar_w as u16, 1),
    );
    y += 2;

    for (label, tok, col) in segs {
        let pct = (*tok as f64 / window as f64) * 100.0;
        let row = Line::from(vec![
            Span::styled("  ■ ", Style::default().fg(*col)),
            Span::styled(format!("{label:<18}"), Style::default().fg(TEXT_PRIMARY)),
            Span::styled(format!("{:>8}  ({pct:>4.1}%)", format_tokens(*tok)), Style::default().fg(TEXT_MUTED)),
        ]);
        frame.render_widget(Paragraph::new(row), Rect::new(inner.x, y, inner.width, 1));
        y += 1;
    }
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("  □ ", Style::default().fg(BORDER_SUBTLE)),
            Span::styled(format!("{:<18}", "Free Budget"), Style::default().fg(TEXT_DIM)),
            Span::styled(format!("{:>8}", format_tokens(free)), Style::default().fg(TEXT_DIM)),
        ])),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;

    let foot_y = inner.y + inner.height.saturating_sub(1);
    if y + 1 < foot_y {
        if let Some(hit_pct) = app.total_usage.cache_hit_pct() {
            let total_in = app
                .total_usage
                .input_tokens
                .saturating_add(app.total_usage.cache_read_tokens)
                .saturating_add(app.total_usage.cache_creation_tokens);
            let detail = if app.total_usage.cache_creation_tokens > 0 {
                format!(
                    "{hit_pct}% hit (read {} · write {} / {} in)",
                    format_tokens(app.total_usage.cache_read_tokens),
                    format_tokens(app.total_usage.cache_creation_tokens),
                    format_tokens(total_in)
                )
            } else {
                format!(
                    "{hit_pct}% hit ({} / {} input tokens cached)",
                    format_tokens(app.total_usage.cache_read_tokens),
                    format_tokens(total_in)
                )
            };
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("  Cache: ", Style::default().fg(TEXT_DIM)),
                    Span::styled(detail, Style::default().fg(STATUS_OK)),
                ])),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
    }
    let eff_budget = app
        .project_settings
        .as_ref()
        .and_then(|p| p.budget_tokens)
        .unwrap_or(app.config.session_token_budget);
    if eff_budget > 0 && y + 1 < foot_y {
        let s_used = app.total_usage.total_tokens();
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("  Budget: ", Style::default().fg(TEXT_DIM)),
                Span::styled(
                    format!("{} / {} session tokens", format_tokens(s_used), format_tokens(eff_budget)),
                    Style::default().fg(if s_used >= eff_budget { STATUS_ERR } else { STATUS_WARN }),
                ),
            ])),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
    }
    if let Some(ref mem) = app.project_memory {
        if y + 1 < foot_y {
            let max_c = inner.width.saturating_sub(12) as usize;
            let prov = mem.provenance_summary();
            let shown: String = prov.chars().take(max_c).collect();
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("  Rules: ", Style::default().fg(TEXT_DIM)),
                    Span::styled(shown, Style::default().fg(ACCENT_BRIGHT)),
                ])),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
    }
    if !app.skills.is_empty() && y + 1 < foot_y {
        let names: String = app
            .skills
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let max_c = inner.width.saturating_sub(14) as usize;
        let shown: String = names.chars().take(max_c).collect();
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("  Skills: ", Style::default().fg(TEXT_DIM)),
                Span::styled(
                    format!("{} ({shown})", app.skills.len()),
                    Style::default().fg(STATUS_OK),
                ),
            ])),
            Rect::new(inner.x, y, inner.width, 1),
        );
    }

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" p", Style::default().fg(STATUS_WARN)),
            Span::styled(" prune tool outputs  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" close", Style::default().fg(TEXT_DIM)),
        ])),
        Rect::new(inner.x, foot_y, inner.width, 1),
    );
}

/// Floating bright-cyan `/btw` side question popup card (does not interrupt main chat).
pub fn render_btw_popup(frame: &mut Frame, area: Rect, app: &App) {
    let Some(ref btw) = app.btw else {
        return;
    };
    if area.width < 36 || area.height < 10 {
        return;
    }

    let w = 52u16.min(area.width.saturating_sub(4));
    let body_lines = wrap_text(
        if btw.answer.is_empty() && btw.loading {
            "Thinking…"
        } else {
            &btw.answer
        },
        w.saturating_sub(4) as usize,
    );
    let h = (body_lines.len() as u16 + 4).clamp(5, 12).min(area.height.saturating_sub(6));
    let x = area.x + area.width.saturating_sub(w + 2);
    let y = area.y + 1;
    let rect = Rect::new(x, y, w, h);

    frame.render_widget(Clear, rect);
    let title = if btw.loading {
        format!(" /btw {} ", app.anim.spinner_char())
    } else {
        " /btw (Esc to dismiss) ".to_string()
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
        .style(Style::default().bg(SURFACE_ELEVATED));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let mut lines = vec![Line::from(Span::styled(
        truncate_end(&btw.question, inner.width as usize),
        Style::default().fg(ACCENT_BLUE).add_modifier(Modifier::ITALIC),
    ))];
    lines.push(Line::from(Span::styled(
        "─".repeat(inner.width as usize),
        Style::default().fg(BORDER_SUBTLE),
    )));
    for l in body_lines.iter().take(inner.height.saturating_sub(2) as usize) {
        lines.push(Line::from(Span::styled(
            l.clone(),
            Style::default().fg(if btw.error { STATUS_ERR } else { TEXT_PRIMARY }),
        )));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}
