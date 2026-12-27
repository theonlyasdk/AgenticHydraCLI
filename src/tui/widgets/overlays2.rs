use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::agent::message::{estimate_tokens_from_chars, Role};
use crate::app::{App, SplitPaneMode};
use crate::config::usage_store::UsageStore;
use crate::tui::text_util::{format_duration, format_tokens, truncate_end, truncate_middle, wrap_text};
use crate::tui::theme::{
    ACCENT_BLUE, ACCENT_BRIGHT, ACCENT_PRIMARY, ACCENT_PURPLE, BORDER_SUBTLE, STATUS_ERR,
    STATUS_OK, STATUS_WARN, SURFACE_ELEVATED, SURFACE_MODAL, TEXT_DIM, TEXT_MUTED, TEXT_PRIMARY,
    TOOL_NAME, USAGE_AMBER,
};
use crate::tui::widgets::markdown::render_diff_lines;
use crate::tui::widgets::provider_modal::centered_rect;

pub fn render_usage_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 72, 64, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " ◈ Usage & Quota Tracker (/usage) ",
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
    if inner.height < 10 {
        return;
    }

    let today = app.usage_store.today();
    let last7 = app.usage_store.last_7_days();
    let vals: Vec<u64> = last7.iter().map(|(_, v)| *v).collect();
    let spark = UsageStore::sparkline(&vals);
    let sess_total = app.total_usage.input_tokens
        + app.total_usage.output_tokens
        + app.total_usage.thinking_tokens;

    let mut y = inner.y + 1;
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("  Today:   ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                format!(
                    "{} in · {} out · {} think · {} reqs",
                    format_tokens(today.input_tokens),
                    format_tokens(today.output_tokens),
                    format_tokens(today.thinking_tokens),
                    today.requests
                ),
                Style::default().fg(USAGE_AMBER).add_modifier(Modifier::BOLD),
            ),
        ])),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("  Session: ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                format!(
                    "{} tokens total · {} reqs this session",
                    format_tokens(sess_total),
                    app.session_requests
                ),
                Style::default().fg(TEXT_PRIMARY),
            ),
        ])),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 2;

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("  7-Day Sparkline:  ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                spark,
                Style::default()
                    .fg(ACCENT_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "  (peak {})",
                    format_tokens(vals.iter().copied().max().unwrap_or(0))
                ),
                Style::default().fg(TEXT_DIM),
            ),
        ])),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 2;

    frame.render_widget(
        Paragraph::new(Span::styled(
            "  Top Models Today",
            Style::default()
                .fg(ACCENT_BLUE)
                .add_modifier(Modifier::BOLD),
        )),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;

    let mut models: Vec<(&String, &u64)> = today.by_model.iter().collect();
    models.sort_by(|a, b| b.1.cmp(a.1));
    let peak_m = models.first().map(|(_, v)| **v).unwrap_or(1).max(1);
    let max_rows = (inner.y + inner.height).saturating_sub(y + 2) as usize;
    if models.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  No usage recorded today yet.",
                Style::default().fg(TEXT_DIM),
            )),
            Rect::new(inner.x, y, inner.width, 1),
        );
    } else {
        for (m, tok) in models.iter().take(max_rows) {
            let bar_w = 18usize.min((inner.width as usize).saturating_sub(36));
            let fill = ((**tok as f64 / peak_m as f64) * bar_w as f64).round() as usize;
            let line = Line::from(vec![
                Span::styled(
                    format!("  {:<26} ", truncate_end(m, 26)),
                    Style::default().fg(TEXT_PRIMARY),
                ),
                Span::styled("█".repeat(fill.max(1)), Style::default().fg(ACCENT_PRIMARY)),
                Span::styled(
                    format!(" {}", format_tokens(**tok)),
                    Style::default().fg(TEXT_MUTED),
                ),
            ]);
            frame.render_widget(Paragraph::new(line), Rect::new(inner.x, y, inner.width, 1));
            y += 1;
        }
    }

    let foot_y = inner.y + inner.height.saturating_sub(1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" Esc", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" close  ·  stored in usage.json", Style::default().fg(TEXT_DIM)),
        ])),
        Rect::new(inner.x, foot_y, inner.width, 1),
    );
}

pub fn render_commit_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 72, 52, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let title = if app.commit.loading {
        format!(" ◈ Smart Commit ({} drafting…) ", app.anim.spinner_char())
    } else {
        " ◈ Smart Commit (/commit) ".to_string()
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
    let mut y = inner.y + 1;

    if let Some(ref err) = app.commit.error {
        for l in wrap_text(err, inner.width.saturating_sub(4) as usize).iter().take(4) {
            frame.render_widget(
                Paragraph::new(Span::styled(format!("  {l}"), Style::default().fg(STATUS_WARN))),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
    } else if app.commit.loading {
        frame.render_widget(
            Paragraph::new(Span::styled(
                format!("  {} Asking agent to draft commit message…", app.anim.spinner_char()),
                Style::default().fg(ACCENT_BRIGHT),
            )),
            Rect::new(inner.x, y, inner.width, 1),
        );
    } else {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  Proposed commit message:",
                Style::default().fg(TEXT_MUTED),
            )),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 2;
        for l in wrap_text(&app.commit.message, inner.width.saturating_sub(4) as usize)
            .iter()
            .take(inner.height.saturating_sub(6) as usize)
        {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    format!("  {l}"),
                    Style::default()
                        .fg(TEXT_PRIMARY)
                        .add_modifier(Modifier::BOLD),
                )),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
    }

    let foot_y = inner.y + inner.height.saturating_sub(1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" Enter", Style::default().fg(STATUS_OK)),
            Span::styled(" commit  ", Style::default().fg(TEXT_DIM)),
            Span::styled("s", Style::default().fg(TOOL_NAME)),
            Span::styled(" stage all & draft  ", Style::default().fg(TEXT_DIM)),
            Span::styled("r", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" regenerate  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" cancel", Style::default().fg(TEXT_DIM)),
        ])),
        Rect::new(inner.x, foot_y, inner.width, 1),
    );
}

pub fn render_plan_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 72, 60, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " ◈ Plan & Approve (/plan) ",
            Style::default()
                .fg(ACCENT_BRIGHT)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT_PURPLE))
        .style(Style::default().bg(SURFACE_MODAL));

    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let mut y = inner.y + 1;

    if app.plan_steps.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  No active plan checklist yet. Run /plan <goal> to generate one.",
                Style::default().fg(TEXT_MUTED),
            )),
            Rect::new(inner.x, y, inner.width, 1),
        );
    } else {
        for (i, (step, done)) in app
            .plan_steps
            .iter()
            .take(inner.height.saturating_sub(4) as usize)
            .enumerate()
        {
            let (mark, col) = if *done { ("☑", STATUS_OK) } else { ("☐", ACCENT_BRIGHT) };
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(format!("  {mark} "), Style::default().fg(col)),
                    Span::styled(
                        format!("{}. ", i + 1),
                        Style::default().fg(TEXT_DIM),
                    ),
                    Span::styled(
                        truncate_end(step, inner.width.saturating_sub(10) as usize),
                        Style::default().fg(TEXT_PRIMARY),
                    ),
                ])),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
    }

    let foot_y = inner.y + inner.height.saturating_sub(1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" Enter", Style::default().fg(STATUS_OK)),
            Span::styled(" approve & execute (auto)  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" close", Style::default().fg(TEXT_DIM)),
        ])),
        Rect::new(inner.x, foot_y, inner.width, 1),
    );
}

pub fn render_rewind_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 72, 60, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " ◈ Checkpoints: Rewind / Fork (/rewind) ",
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
    let mut y = inner.y + 1;

    if app.checkpoints.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  No checkpoints yet. Send a message first.",
                Style::default().fg(TEXT_MUTED),
            )),
            Rect::new(inner.x, y, inner.width, 1),
        );
    } else {
        let sel = app.rewind_selected.min(app.checkpoints.len() - 1);
        for (idx, cp) in app.checkpoints.iter().enumerate() {
            let is_sel = idx == sel;
            let bg = if is_sel { SURFACE_ELEVATED } else { SURFACE_MODAL };
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(if is_sel { " > " } else { "   " }, Style::default().fg(ACCENT_BLUE).bg(bg)),
                    Span::styled(format!("[{}] ", cp.timestamp), Style::default().fg(TEXT_DIM).bg(bg)),
                    Span::styled(
                        truncate_end(&cp.preview, inner.width.saturating_sub(18) as usize),
                        Style::default().fg(if is_sel { ACCENT_BRIGHT } else { TEXT_PRIMARY }).bg(bg),
                    ),
                ])),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
    }

    let foot_y = inner.y + inner.height.saturating_sub(1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" ↑/↓", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" select  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Enter", Style::default().fg(STATUS_WARN)),
            Span::styled(" rewind here  ", Style::default().fg(TEXT_DIM)),
            Span::styled("f", Style::default().fg(STATUS_OK)),
            Span::styled(" fork branch  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" close", Style::default().fg(TEXT_DIM)),
        ])),
        Rect::new(inner.x, foot_y, inner.width, 1),
    );
}

pub fn render_mcp_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 74, 58, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let title = if app.mcp_probing {
        format!(" ◈ MCP Servers ({} probing…) ", app.anim.spinner_char())
    } else {
        " ◈ MCP Servers (/mcp) ".to_string()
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
    let mut y = inner.y + 1;

    if app.config.mcp_servers.is_empty() {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(Span::styled(
                    "  No MCP servers configured in config.toml yet.",
                    Style::default().fg(TEXT_MUTED),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "  Add [[mcp_servers]] entries with name, command, and args:",
                    Style::default().fg(TEXT_DIM),
                )),
                Line::from(Span::styled(
                    "    [[mcp_servers]]",
                    Style::default().fg(ACCENT_BRIGHT),
                )),
                Line::from(Span::styled(
                    "    name = \"github\"",
                    Style::default().fg(ACCENT_BRIGHT),
                )),
                Line::from(Span::styled(
                    "    command = \"npx\"",
                    Style::default().fg(ACCENT_BRIGHT),
                )),
                Line::from(Span::styled(
                    "    args = [\"-y\", \"@modelcontextprotocol/server-github\"]",
                    Style::default().fg(ACCENT_BRIGHT),
                )),
            ]),
            Rect::new(inner.x, y, inner.width, inner.height.saturating_sub(3)),
        );
    } else {
        for srv in &app.mcp_statuses {
            let (dot, col) = if srv.connected {
                ("●", STATUS_OK)
            } else {
                ("●", STATUS_ERR)
            };
            let info = if srv.connected {
                format!("{} tools", srv.tool_names.len())
            } else {
                srv.error.clone().unwrap_or_else(|| "offline".into())
            };
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(format!("  {dot} "), Style::default().fg(col)),
                    Span::styled(
                        format!("{:<18}", srv.name),
                        Style::default().fg(TEXT_PRIMARY).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(info, Style::default().fg(TEXT_MUTED)),
                ])),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
            frame.render_widget(
                Paragraph::new(Span::styled(
                    format!("    {}", truncate_end(&srv.command, inner.width.saturating_sub(6) as usize)),
                    Style::default().fg(TEXT_DIM),
                )),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
    }

    let foot_y = inner.y + inner.height.saturating_sub(1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" r", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" probe/refresh  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" close", Style::default().fg(TEXT_DIM)),
        ])),
        Rect::new(inner.x, foot_y, inner.width, 1),
    );
}

/// Docked right-hand live side pane toggled by `/split [diff|tasks|context|off]`.
pub fn render_split_pane(frame: &mut Frame, area: Rect, app: &App) {
    let title = match app.split_pane {
        SplitPaneMode::Off => return,
        SplitPaneMode::Diff => " Live Diff (/split) ",
        SplitPaneMode::Tasks => " Live Tasks (/split) ",
        SplitPaneMode::Context => " Live Context (/split) ",
    };

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(ACCENT_BRIGHT)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::LEFT)
        .border_style(Style::default().fg(BORDER_SUBTLE));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 12 || inner.height < 4 {
        return;
    }

    let mut lines = Vec::new();
    match app.split_pane {
        SplitPaneMode::Off => {}
        SplitPaneMode::Diff => {
            if let Some(last) = app.snapshots.last() {
                lines.push(Line::from(Span::styled(
                    truncate_middle(&last.display_path, inner.width as usize),
                    Style::default().fg(TOOL_NAME).add_modifier(Modifier::BOLD),
                )));
                lines.extend(render_diff_lines(&last.diff, "", inner.height.saturating_sub(2) as usize));
            } else {
                lines.push(Line::from(Span::styled(" No edits yet", Style::default().fg(TEXT_DIM))));
            }
        }
        SplitPaneMode::Tasks => {
            if app.shell_tasks.is_empty() {
                lines.push(Line::from(Span::styled(" No tasks yet", Style::default().fg(TEXT_DIM))));
            } else {
                for t in app.shell_tasks.iter().rev().take(inner.height as usize / 2) {
                    let (dot, col) = if t.running {
                        (app.anim.pulse_dot_char(), STATUS_WARN)
                    } else if t.success {
                        ("●", STATUS_OK)
                    } else {
                        ("●", STATUS_ERR)
                    };
                    let dur = format_duration(t.elapsed.unwrap_or_else(|| t.started_at.elapsed()));
                    lines.push(Line::from(vec![
                        Span::styled(format!(" {dot} "), Style::default().fg(col)),
                        Span::styled(
                            truncate_end(&t.command, inner.width.saturating_sub(12) as usize),
                            Style::default().fg(TEXT_PRIMARY),
                        ),
                        Span::styled(format!(" {dur}"), Style::default().fg(TEXT_DIM)),
                    ]));
                }
            }
        }
        SplitPaneMode::Context => {
            let mut tool_tok = 0u64;
            let mut chat_tok = 0u64;
            for m in &app.history {
                let t = estimate_tokens_from_chars(m.content.len());
                if matches!(m.role, Role::Tool) {
                    tool_tok += t;
                } else {
                    chat_tok += t;
                }
            }
            lines.push(Line::from(Span::styled(
                format!(" Used: {}%", app.context_pct()),
                Style::default().fg(ACCENT_BRIGHT).add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(Span::styled(
                format!(" Chat: {} tok", format_tokens(chat_tok)),
                Style::default().fg(STATUS_OK),
            )));
            lines.push(Line::from(Span::styled(
                format!(" Tool: {} tok", format_tokens(tool_tok)),
                Style::default().fg(STATUS_WARN),
            )));
            lines.push(Line::from(Span::styled(
                format!(
                    " Budget: {}",
                    format_tokens(app.config.effective_context_window(&app.active_model()))
                ),
                Style::default().fg(TEXT_DIM),
            )));
        }
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

pub fn render_find_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 76, 62, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let mode_tag = if app.find_prompts_only {
        "PROMPTS ONLY"
    } else {
        "ALL"
    };
    let block = Block::default()
        .title(Span::styled(
            format!(" ◈ Search Transcript / Jump ({mode_tag}) "),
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
    if inner.height < 6 || inner.width < 30 {
        return;
    }

    let mut y = inner.y;
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("  > ", Style::default().fg(ACCENT_BRIGHT)),
            Span::styled(
                if app.find_query.is_empty() {
                    "type to filter transcript…".to_string()
                } else {
                    app.find_query.clone()
                },
                Style::default().fg(if app.find_query.is_empty() {
                    TEXT_DIM
                } else {
                    TEXT_PRIMARY
                }),
            ),
        ])),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(BORDER_SUBTLE),
        )),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;

    let matches = app.find_matches();
    let max_rows = inner.height.saturating_sub(4) as usize;
    if matches.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  No matching messages.",
                Style::default().fg(TEXT_MUTED),
            )),
            Rect::new(inner.x, y, inner.width, 1),
        );
    } else {
        let sel = app.find_selected.min(matches.len() - 1);
        let start = sel.saturating_sub(max_rows.saturating_sub(1));
        for (idx, (_, badge, snippet)) in matches.iter().enumerate().skip(start).take(max_rows) {
            let active = idx == sel;
            let badge_col = match *badge {
                "USER" => ACCENT_BRIGHT,
                "ASST" => STATUS_OK,
                "TOOL" => STATUS_WARN,
                _ => TEXT_DIM,
            };
            let bg = if active { SURFACE_ELEVATED } else { SURFACE_MODAL };
            let text_w = inner.width.saturating_sub(12) as usize;
            let line = Line::from(vec![
                Span::styled(
                    if active { " ▸ " } else { "   " },
                    Style::default().fg(ACCENT_BRIGHT).bg(bg),
                ),
                Span::styled(
                    format!("{badge:<4} "),
                    Style::default().fg(badge_col).bg(bg).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_end(snippet, text_w),
                    Style::default().fg(TEXT_PRIMARY).bg(bg),
                ),
            ]);
            frame.render_widget(
                Paragraph::new(line).style(Style::default().bg(bg)),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
    }

    let foot_y = inner.y + inner.height.saturating_sub(1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" Enter", Style::default().fg(STATUS_OK)),
            Span::styled(" jump  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Tab", Style::default().fg(ACCENT_BRIGHT)),
            Span::styled(" all/prompts  ", Style::default().fg(TEXT_DIM)),
            Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
            Span::styled(" close", Style::default().fg(TEXT_DIM)),
        ])),
        Rect::new(inner.x, foot_y, inner.width, 1),
    );
}
