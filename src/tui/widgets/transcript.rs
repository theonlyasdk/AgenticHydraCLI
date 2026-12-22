use std::collections::BTreeMap;

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::agent::message::{NoticeLevel, ToolCallEntry, ToolStatus, TranscriptItem, TranscriptKind};
use crate::app::App;
use crate::config::Verbosity;
use crate::tui::text_util::{format_duration, format_tokens, truncate_end, wrap_text};
use crate::tui::theme::{
    pulse_cyan, ACCENT_BLUE, ACCENT_BRIGHT, BORDER_SUBTLE, STATUS_ERR, STATUS_OK, STATUS_WARN,
    TEXT_DIM, TEXT_MUTED, TEXT_PRIMARY, TOOL_NAME, USAGE_AMBER,
};
use crate::tui::widgets::composer::highlight_prompt_tokens;
use crate::tui::widgets::markdown::{render_diff_lines, render_markdown};

/// Per-item render cache so scrolling and animations never re-wrap unchanged transcript history.
#[derive(Default)]
pub struct TranscriptCache {
    entries: BTreeMap<u64, CachedEntry>,
    last_width: u16,
    last_verbosity: Option<Verbosity>,
    last_flags: (bool, bool),
}

struct CachedEntry {
    revision: u64,
    lines: Vec<Line<'static>>,
}

impl TranscriptCache {
    #[allow(clippy::too_many_arguments)]
    pub fn render_all(
        &mut self,
        items: &[TranscriptItem],
        width: u16,
        verbosity: Verbosity,
        show_timestamps: bool,
        show_perf: bool,
        anim_pulse_phase: f32,
        pulse_dot: &str,
    ) -> (Vec<Line<'static>>, Vec<Option<u64>>) {
        let flags = (show_timestamps, show_perf);
        if self.last_width != width || self.last_verbosity != Some(verbosity) || self.last_flags != flags {
            self.entries.clear();
            self.last_width = width;
            self.last_verbosity = Some(verbosity);
            self.last_flags = flags;
        }

        if items.is_empty() {
            self.entries.clear();
            return (Vec::new(), Vec::new());
        }
        if self.entries.len() > items.len() + 4 {
            self.entries.clear();
        }

        let mut all_lines = Vec::new();
        let mut row_owners: Vec<Option<u64>> = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            let is_dynamic = item_is_animating(item);
            let lines = if is_dynamic {
                render_item(
                    item,
                    idx == 0,
                    width as usize,
                    verbosity,
                    show_timestamps,
                    show_perf,
                    anim_pulse_phase,
                    pulse_dot,
                )
            } else {
                let needs_build = self
                    .entries
                    .get(&item.id)
                    .map(|c| c.revision != item.revision)
                    .unwrap_or(true);
                if needs_build {
                    let built = render_item(
                        item,
                        idx == 0,
                        width as usize,
                        verbosity,
                        show_timestamps,
                        show_perf,
                        anim_pulse_phase,
                        pulse_dot,
                    );
                    self.entries.insert(
                        item.id,
                        CachedEntry {
                            revision: item.revision,
                            lines: built,
                        },
                    );
                }
                self.entries[&item.id].lines.clone()
            };
            let clickable = matches!(
                item.kind,
                TranscriptKind::ToolGroup { .. } | TranscriptKind::Thinking { .. }
            );
            let owner = if clickable { Some(item.id) } else { None };
            row_owners.resize(row_owners.len() + lines.len(), owner);
            all_lines.extend(lines);
        }

        (all_lines, row_owners)
    }
}

fn item_is_animating(item: &TranscriptItem) -> bool {
    match &item.kind {
        TranscriptKind::AssistantText { streaming, .. } => *streaming,
        TranscriptKind::Thinking { done, .. } => !*done,
        TranscriptKind::ToolGroup { calls, .. } => {
            calls.iter().any(|c| c.status == ToolStatus::Running)
        }
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_item(
    item: &TranscriptItem,
    is_first: bool,
    width: usize,
    verbosity: Verbosity,
    show_timestamps: bool,
    show_perf: bool,
    pulse_phase: f32,
    pulse_dot: &str,
) -> Vec<Line<'static>> {
    let w = width.max(20);
    let mut out = Vec::new();

    match &item.kind {
        // User prompt styled 1:1 like img5 (clean, no raw timestamp prefix in chat)
        TranscriptKind::UserPrompt {
            text,
            attached_summary,
            ..
        } => {
            if !is_first {
                let div_len = (w / 2).max(16).min(w.saturating_sub(2));
                out.push(Line::from(""));
                out.push(Line::from(Span::styled(
                    "─".repeat(div_len),
                    Style::default().fg(BORDER_SUBTLE),
                )));
            }
            if let Some(ref summary) = attached_summary {
                out.push(Line::from(Span::styled(
                    format!("  {summary}"),
                    Style::default().fg(TEXT_DIM),
                )));
            }
            let usable = w.saturating_sub(3).max(10);
            for (i, line) in wrap_text(text, usable).into_iter().enumerate() {
                let mut spans = Vec::new();
                if i == 0 {
                    spans.push(Span::styled(
                        "> ",
                        Style::default().fg(ACCENT_BLUE).add_modifier(Modifier::BOLD),
                    ));
                } else {
                    spans.push(Span::raw("  "));
                }
                spans.extend(highlight_prompt_tokens(&line, ACCENT_BLUE));
                out.push(Line::from(spans));
            }
            out.push(Line::from(""));
        }

        TranscriptKind::AssistantText { text, streaming } => {
            let mut rendered = render_markdown(text, w.saturating_sub(1), "");
            if *streaming {
                if let Some(last) = rendered.last_mut() {
                    last.spans.push(Span::styled(
                        "▌",
                        Style::default().fg(pulse_cyan(pulse_phase)),
                    ));
                } else {
                    rendered.push(Line::from(Span::styled(
                        "▌",
                        Style::default().fg(pulse_cyan(pulse_phase)),
                    )));
                }
            }
            out.extend(rendered);
            out.push(Line::from(""));
        }

        TranscriptKind::Thinking {
            text,
            started_at,
            elapsed,
            tokens,
            expanded,
            done,
        } => {
            let arrow = if *expanded { "▾" } else { "▸" };
            let header = if *done {
                let dur = format_duration(elapsed.unwrap_or_default());
                format!("{arrow} Thought for {dur}, {tokens} tokens")
            } else {
                let dur = format_duration(started_at.elapsed());
                format!("{arrow} Thinking… {dur}")
            };
            let h_color = if *done { TEXT_MUTED } else { pulse_cyan(pulse_phase) };
            out.push(Line::from(Span::styled(header, Style::default().fg(h_color))));

            if *expanded && !text.trim().is_empty() {
                let wrapped = wrap_text(text.trim(), w.saturating_sub(3));
                let max_preview = if *done && verbosity == Verbosity::Low { 2 } else { 12 };
                for line in wrapped.iter().take(max_preview) {
                    out.push(Line::from(Span::styled(
                        format!("  {line}"),
                        Style::default()
                            .fg(TEXT_DIM)
                            .add_modifier(Modifier::ITALIC),
                    )));
                }
                if wrapped.len() > max_preview {
                    out.push(Line::from(Span::styled(
                        format!("  … +{} lines (ctrl+o to toggle)", wrapped.len() - max_preview),
                        Style::default().fg(TEXT_DIM),
                    )));
                }
            }
            out.push(Line::from(""));
        }

        TranscriptKind::ToolGroup { calls, expanded } => {
            if calls.is_empty() {
                return out;
            }
            if *expanded {
                let count = calls.len();
                for (idx, call) in calls.iter().enumerate() {
                    let hint = if idx + 1 == count { " (ctrl+o to collapse)" } else { "" };
                    out.push(render_tool_line(call, w, hint, pulse_phase, pulse_dot));
                    out.extend(render_tool_detail(call, w));
                }
            } else {
                match verbosity {
                    Verbosity::High => {
                        let count = calls.len();
                        for (idx, call) in calls.iter().enumerate() {
                            let hint = if idx + 1 == count { " (ctrl+o to expand)" } else { "" };
                            out.push(render_tool_line(call, w, hint, pulse_phase, pulse_dot));
                        }
                    }
                    Verbosity::Medium => {
                        out.push(render_medium_summary(calls, w, pulse_phase, pulse_dot));
                    }
                    Verbosity::Low => {
                        out.push(render_low_single_line(calls, w, pulse_phase, pulse_dot));
                    }
                }
            }
            out.push(Line::from(""));
        }

        // Warm amber usage summary extended with tok/s, elapsed, and timestamp!
        TranscriptKind::UsageSummary {
            usage,
            elapsed,
            tok_per_sec,
            timestamp,
        } => {
            let mut parts = Vec::new();
            if usage.input_tokens > 0 {
                parts.push(format!("{} in", format_tokens(usage.input_tokens)));
            }
            if usage.output_tokens > 0 {
                parts.push(format!("{} out", format_tokens(usage.output_tokens)));
            }
            if usage.thinking_tokens > 0 {
                parts.push(format!("{} thinking", format_tokens(usage.thinking_tokens)));
            }
            if show_perf {
                if let Some(tps) = tok_per_sec {
                    parts.push(format!("{tps:.1} tok/s"));
                }
                if let Some(el) = elapsed {
                    parts.push(format_duration(*el));
                }
            }
            if show_timestamps && !timestamp.is_empty() {
                parts.push(timestamp.clone());
            }
            if !parts.is_empty() {
                out.push(Line::from(Span::styled(
                    parts.join(" | "),
                    Style::default().fg(USAGE_AMBER),
                )));
                out.push(Line::from(""));
            }
        }

        TranscriptKind::SlashEcho { command, note } => {
            out.push(Line::from(vec![
                Span::styled("> ", Style::default().fg(ACCENT_BLUE)),
                Span::styled(command.clone(), Style::default().fg(ACCENT_BLUE)),
            ]));
            out.push(Line::from(vec![
                Span::styled("  └ ", Style::default().fg(TEXT_DIM)),
                Span::styled(note.clone(), Style::default().fg(TEXT_MUTED)),
            ]));
            out.push(Line::from(""));
        }

        TranscriptKind::Notice { level, text } => {
            let (dot, color) = match level {
                NoticeLevel::Info => ("●", ACCENT_BRIGHT),
                NoticeLevel::Warn => ("▲", STATUS_WARN),
                NoticeLevel::Error => ("●", STATUS_ERR),
            };
            for (i, line) in wrap_text(text, w.saturating_sub(3)).into_iter().enumerate() {
                if i == 0 {
                    out.push(Line::from(vec![
                        Span::styled(format!("{dot} "), Style::default().fg(color)),
                        Span::styled(line, Style::default().fg(color)),
                    ]));
                } else {
                    out.push(Line::from(Span::styled(
                        format!("  {line}"),
                        Style::default().fg(color),
                    )));
                }
            }
            out.push(Line::from(""));
        }
    }

    out
}

fn render_tool_line(
    call: &ToolCallEntry,
    max_cols: usize,
    trailing_hint: &str,
    pulse_phase: f32,
    pulse_dot: &str,
) -> Line<'static> {
    let (dot, dot_color) = match call.status {
        ToolStatus::Running => (pulse_dot, pulse_cyan(pulse_phase)),
        ToolStatus::Success => ("●", STATUS_OK),
        ToolStatus::Error | ToolStatus::Denied => ("●", STATUS_ERR),
    };

    let elapsed_tag = if call.status == ToolStatus::Running {
        format!(" {}", format_duration(call.started_at.elapsed()))
    } else {
        String::new()
    };

    let fixed_w = 2 + call.tool_name.len() + 2 + elapsed_tag.len() + trailing_hint.len();
    let arg_budget = max_cols.saturating_sub(fixed_w).max(12);
    let preview = truncate_end(&call.args_preview, arg_budget);

    let mut spans = vec![
        Span::styled(format!("{dot} "), Style::default().fg(dot_color)),
        Span::styled(
            call.tool_name.clone(),
            Style::default()
                .fg(TOOL_NAME)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("(", Style::default().fg(TEXT_MUTED)),
        Span::styled(preview, Style::default().fg(TEXT_PRIMARY)),
        Span::styled(")", Style::default().fg(TEXT_MUTED)),
    ];

    if !elapsed_tag.is_empty() {
        spans.push(Span::styled(elapsed_tag, Style::default().fg(ACCENT_BRIGHT)));
    }
    if !trailing_hint.is_empty() {
        spans.push(Span::styled(
            trailing_hint.to_string(),
            Style::default().fg(TEXT_DIM),
        ));
    }

    Line::from(spans)
}

fn tool_past_label(name: &str) -> &str {
    match name {
        "Read" => "Read",
        "Edit" | "MultiEdit" => "Edited",
        "Create" => "Created",
        "Bash" => "Ran",
        "Grep" | "WebSearch" => "Searched",
        "Glob" => "Found",
        "ListDir" => "Listed",
        "WebFetch" => "Fetched",
        "Delegate" => "Delegated",
        other if other.starts_with("mcp__") => "MCP",
        other => other,
    }
}

/// Medium verbosity: consolidated human-readable verbs e.g. `● 2 Read, 1 Edited (ctrl+o to expand)`.
fn render_medium_summary(
    calls: &[ToolCallEntry],
    max_cols: usize,
    pulse_phase: f32,
    pulse_dot: &str,
) -> Line<'static> {
    let any_running = calls.iter().any(|c| c.status == ToolStatus::Running);
    let any_err = calls
        .iter()
        .any(|c| matches!(c.status, ToolStatus::Error | ToolStatus::Denied));

    let (dot, dot_color) = if any_running {
        (pulse_dot, pulse_cyan(pulse_phase))
    } else if any_err {
        ("●", STATUS_ERR)
    } else {
        ("●", STATUS_OK)
    };

    let mut counts: Vec<(String, usize)> = Vec::new();
    for c in calls {
        let label = tool_past_label(&c.tool_name).to_string();
        if let Some(entry) = counts.iter_mut().find(|(n, _)| n == &label) {
            entry.1 += 1;
        } else {
            counts.push((label, 1));
        }
    }
    let breakdown = counts
        .into_iter()
        .map(|(label, cnt)| format!("{cnt} {label}"))
        .collect::<Vec<_>>()
        .join(", ");

    let hint = " (ctrl+o to expand)";
    let body = truncate_end(&breakdown, max_cols.saturating_sub(hint.len() + 4));

    Line::from(vec![
        Span::styled(format!("{dot} "), Style::default().fg(dot_color)),
        Span::styled(
            body,
            Style::default()
                .fg(TOOL_NAME)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(hint, Style::default().fg(TEXT_DIM)),
    ])
}

/// Low verbosity: shows ALL tool calls inline on a single compact line.
fn render_low_single_line(
    calls: &[ToolCallEntry],
    max_cols: usize,
    pulse_phase: f32,
    pulse_dot: &str,
) -> Line<'static> {
    let hint = " (ctrl+o to expand)";
    let budget = max_cols.saturating_sub(hint.len());
    let mut used = 0usize;
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut shown = 0usize;

    for call in calls {
        let (dot, dot_color) = match call.status {
            ToolStatus::Running => (pulse_dot, pulse_cyan(pulse_phase)),
            ToolStatus::Success => ("●", STATUS_OK),
            ToolStatus::Error | ToolStatus::Denied => ("●", STATUS_ERR),
        };
        let sep = if shown > 0 { "  " } else { "" };
        let short_arg = truncate_end(&call.args_preview, 18);
        let chunk_len = sep.len() + 2 + call.tool_name.len() + 2 + short_arg.len();
        if shown > 0 && used + chunk_len > budget.saturating_sub(6) {
            break;
        }
        if !sep.is_empty() {
            spans.push(Span::raw(sep));
        }
        spans.push(Span::styled(format!("{dot} "), Style::default().fg(dot_color)));
        spans.push(Span::styled(
            call.tool_name.clone(),
            Style::default()
                .fg(TOOL_NAME)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(format!("({short_arg})"), Style::default().fg(TEXT_MUTED)));
        used += chunk_len;
        shown += 1;
    }

    if shown < calls.len() {
        spans.push(Span::styled(
            format!(" +{}", calls.len() - shown),
            Style::default().fg(TEXT_DIM),
        ));
    }
    spans.push(Span::styled(hint, Style::default().fg(TEXT_DIM)));
    Line::from(spans)
}

fn render_tool_detail(call: &ToolCallEntry, max_cols: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let indent = "    ";
    let usable = max_cols.saturating_sub(indent.len() + 2).max(16);

    let trimmed_args = call.args_raw.trim();
    if !trimmed_args.is_empty() && trimmed_args != "{}" {
        out.push(Line::from(Span::styled(
            format!("  args: {}", truncate_end(trimmed_args, usable)),
            Style::default().fg(TEXT_DIM),
        )));
    }

    if let Some(ref diff) = call.diff {
        out.extend(render_diff_lines(diff, indent, 40));
        return out;
    }

    let body = if call.output.trim().is_empty() {
        if call.status == ToolStatus::Running {
            "running…"
        } else {
            "(no output)"
        }
    } else {
        call.output.trim()
    };

    let all_lines: Vec<&str> = body.lines().collect();
    let cap = 24;
    for (idx, raw) in all_lines.iter().take(cap).enumerate() {
        let prefix = if idx == 0 { "  └ " } else { indent };
        let clipped = truncate_end(raw, usable);
        out.push(Line::from(vec![
            Span::styled(prefix, Style::default().fg(TEXT_DIM)),
            Span::styled(clipped, Style::default().fg(TEXT_MUTED)),
        ]));
    }
    if all_lines.len() > cap {
        out.push(Line::from(Span::styled(
            format!("{indent}… +{} more lines", all_lines.len() - cap),
            Style::default().fg(TEXT_DIM),
        )));
    }
    out
}

pub fn render_transcript(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    cache: &mut TranscriptCache,
) {
    if area.height == 0 || area.width < 10 {
        return;
    }

    let (lines, owners) = cache.render_all(
        &app.transcript,
        area.width,
        app.config.verbosity,
        app.config.show_timestamps,
        app.config.show_perf_metrics,
        app.anim.pulse_phase,
        app.anim.pulse_dot_char(),
    );

    let total = lines.len();
    let view_h = area.height as usize;
    let max_scroll = total.saturating_sub(view_h);
    app.max_scroll = max_scroll;
    if app.scroll_from_bottom > max_scroll {
        app.scroll_from_bottom = max_scroll;
    }

    let start = total.saturating_sub(view_h + app.scroll_from_bottom);
    app.click_rows.clear();
    for (rel_y, owner) in owners.into_iter().skip(start).take(view_h).enumerate() {
        if let Some(id) = owner {
            app.click_rows.push((area.y + rel_y as u16, id));
        }
    }
    let visible: Vec<Line<'static>> = lines.into_iter().skip(start).take(view_h).collect();

    frame.render_widget(Paragraph::new(visible), area);

    if app.scroll_from_bottom > 0 {
        let badge = format!(" ↓ {} lines (End) ", app.scroll_from_bottom);
        let bw = badge.chars().count() as u16;
        if bw < area.width {
            let bx = area.x + area.width - bw;
            let by = area.y + area.height - 1;
            frame.render_widget(
                Paragraph::new(Span::styled(
                    badge,
                    Style::default()
                        .fg(ACCENT_BRIGHT)
                        .add_modifier(Modifier::BOLD),
                )),
                Rect::new(bx, by, bw, 1),
            );
        }
    }
}
