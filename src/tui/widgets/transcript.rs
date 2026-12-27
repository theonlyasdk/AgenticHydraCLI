use std::collections::BTreeMap;

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::agent::message::{NoticeLevel, ToolCallEntry, ToolStatus, TranscriptItem, TranscriptKind};
use crate::app::App;
use crate::config::{ToolDisplaySettings, Verbosity};
use crate::tui::text_util::{format_duration, format_tokens, truncate_end, wrap_text};
use crate::tui::theme::{
    pulse_cyan, ACCENT_BLUE, ACCENT_BRIGHT, BORDER_SUBTLE, STATUS_ERR, STATUS_OK, STATUS_WARN,
    TEXT_DIM, TEXT_MUTED, TEXT_PRIMARY, THINKING_HEADER, THINKING_TEXT, TOOL_NAME, USAGE_AMBER,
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
    last_tool_display: Option<ToolDisplaySettings>,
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
        tool_display: ToolDisplaySettings,
        show_timestamps: bool,
        show_perf: bool,
        anim_pulse_phase: f32,
        running_dot: &str,
    ) -> (Vec<Line<'static>>, Vec<Option<u64>>) {
        let flags = (show_timestamps, show_perf);
        if self.last_width != width
            || self.last_verbosity != Some(verbosity)
            || self.last_flags != flags
            || self.last_tool_display != Some(tool_display)
        {
            self.entries.clear();
            self.last_width = width;
            self.last_verbosity = Some(verbosity);
            self.last_flags = flags;
            self.last_tool_display = Some(tool_display);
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
        let mut idx = 0usize;
        while idx < items.len() {
            let item = &items[idx];

            // Low verbosity: hide thinking completely and merge consecutive tool groups
            // (even across hidden thinking blocks) onto a single combined inline line.
            if verbosity == Verbosity::Low {
                if matches!(item.kind, TranscriptKind::Thinking { .. }) {
                    idx += 1;
                    continue;
                }
                if let TranscriptKind::ToolGroup { expanded: false, .. } = &item.kind {
                    let mut combined: Vec<&ToolCallEntry> = Vec::new();
                    let mut owner_id = item.id;
                    let mut scan = idx;
                    while scan < items.len() {
                        match &items[scan].kind {
                            TranscriptKind::ToolGroup {
                                calls,
                                expanded: false,
                            } => {
                                combined.extend(calls.iter());
                                owner_id = items[scan].id;
                                scan += 1;
                            }
                            TranscriptKind::Thinking { .. } => {
                                scan += 1;
                            }
                            _ => break,
                        }
                    }
                    if !combined.is_empty() {
                        let expanded_calls = expand_tool_calls_for_display_refs(&combined);
                        let line = render_low_single_line_refs(
                            &expanded_calls,
                            width as usize,
                            tool_display,
                            running_dot,
                        );
                        all_lines.push(line);
                        row_owners.push(Some(owner_id));
                        if scan < items.len() {
                            all_lines.push(Line::from(""));
                            row_owners.push(None);
                        }
                    }
                    idx = scan;
                    continue;
                }
            }

            let is_dynamic = item_is_animating(item);
            let lines = if is_dynamic {
                render_item(
                    item,
                    idx == 0,
                    width as usize,
                    verbosity,
                    tool_display,
                    show_timestamps,
                    show_perf,
                    anim_pulse_phase,
                    running_dot,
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
                        tool_display,
                        show_timestamps,
                        show_perf,
                        anim_pulse_phase,
                        running_dot,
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
            let emitted_any = !lines.is_empty();
            let clickable = matches!(
                item.kind,
                TranscriptKind::ToolGroup { .. } | TranscriptKind::Thinking { .. }
            );
            let owner = if clickable { Some(item.id) } else { None };
            row_owners.resize(row_owners.len() + lines.len(), owner);
            all_lines.extend(lines);

            // Keep consecutive tool calls & thinking blocks tightly stacked (matching agy),
            // adding a blank line only when transitioning to a different block kind.
            let is_step = matches!(
                item.kind,
                TranscriptKind::Thinking { .. } | TranscriptKind::ToolGroup { .. }
            );
            let next_is_step = items
                .get(idx + 1)
                .map(|n| {
                    matches!(
                        n.kind,
                        TranscriptKind::Thinking { .. } | TranscriptKind::ToolGroup { .. }
                    )
                })
                .unwrap_or(false);
            if emitted_any && is_step && !next_is_step && idx + 1 < items.len() {
                all_lines.push(Line::from(""));
                row_owners.push(None);
            }
            idx += 1;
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
    tool_display: ToolDisplaySettings,
    show_timestamps: bool,
    show_perf: bool,
    pulse_phase: f32,
    running_dot: &str,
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
            if is_first {
                out.push(Line::from(""));
            } else {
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
            let trimmed = text.trim_end();
            if !*streaming && trimmed.is_empty() {
                return out;
            }
            let mut rendered = render_markdown(trimmed, w.saturating_sub(3), "  ");
            if *streaming {
                if let Some(last) = rendered.last_mut() {
                    last.spans.push(Span::styled(
                        "▌",
                        Style::default().fg(pulse_cyan(pulse_phase)),
                    ));
                } else {
                    rendered.push(Line::from(vec![
                        Span::raw("  "),
                        Span::styled("▌", Style::default().fg(pulse_cyan(pulse_phase))),
                    ]));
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
            if verbosity == Verbosity::Low {
                return out;
            }
            let arrow = if *expanded { "▾" } else { "▸" };
            let header = if *done {
                let dur = format_duration(elapsed.unwrap_or_default());
                format!("{arrow} Thought for {dur}, {tokens} tokens")
            } else {
                let dur = format_duration(started_at.elapsed());
                format!("{arrow} Thinking… {dur}")
            };
            let h_color = if *done { THINKING_HEADER } else { pulse_cyan(pulse_phase) };
            out.push(Line::from(Span::styled(header, Style::default().fg(h_color))));

            if *expanded && !text.trim().is_empty() {
                let wrapped = wrap_text(text.trim(), w.saturating_sub(3));
                let max_preview = 12usize;
                let skip = wrapped.len().saturating_sub(max_preview);
                if skip > 0 {
                    out.push(Line::from(Span::styled(
                        format!("  … +{skip} earlier lines (ctrl+o to toggle)"),
                        Style::default().fg(TEXT_DIM),
                    )));
                }
                for line in wrapped.iter().skip(skip) {
                    out.push(Line::from(Span::styled(
                        format!("  {line}"),
                        Style::default().fg(THINKING_TEXT),
                    )));
                }
            }
        }

        TranscriptKind::ToolGroup { calls, expanded } => {
            if calls.is_empty() {
                return out;
            }
            let display_calls = expand_tool_calls_for_display(calls);
            if *expanded {
                let count = display_calls.len();
                for (idx, call) in display_calls.iter().enumerate() {
                    let hint = if tool_display.show_expand_hint && idx + 1 == count {
                        " (ctrl+o to collapse)"
                    } else {
                        ""
                    };
                    out.push(render_tool_line(call, w, hint, tool_display, running_dot));
                    out.extend(render_tool_detail(call, w, tool_display));
                }
            } else {
                match verbosity {
                    Verbosity::High => {
                        let count = display_calls.len();
                        for (idx, call) in display_calls.iter().enumerate() {
                            let hint = if tool_display.show_expand_hint && idx + 1 == count {
                                " (ctrl+o to expand)"
                            } else {
                                ""
                            };
                            out.push(render_tool_line(call, w, hint, tool_display, running_dot));
                        }
                    }
                    Verbosity::Medium => {
                        out.push(render_medium_summary(&display_calls, w, tool_display, running_dot));
                    }
                    Verbosity::Low => {
                        out.push(render_low_single_line_refs(&display_calls, w, tool_display, running_dot));
                    }
                }
            }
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
                    format!("  {}", parts.join(" | ")),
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
    tool_display: ToolDisplaySettings,
    running_dot: &str,
) -> Line<'static> {
    let (dot, dot_color) = match call.status {
        ToolStatus::Running => (running_dot, STATUS_WARN),
        ToolStatus::Success => ("●", STATUS_OK),
        ToolStatus::Error | ToolStatus::Denied => ("●", STATUS_ERR),
    };

    let elapsed_tag = if call.status == ToolStatus::Running && tool_display.show_elapsed {
        format!(" {}", format_duration(call.started_at.elapsed()))
    } else {
        String::new()
    };

    let mut show_hint = !trailing_hint.is_empty();
    let mut spans = vec![
        Span::styled(format!("{dot} "), Style::default().fg(dot_color)),
        Span::styled(call.tool_name.clone(), Style::default().fg(TOOL_NAME)),
    ];

    if tool_display.show_args {
        let base_w = 2 + call.tool_name.len() + 2 + elapsed_tag.len();
        let full_arg_len = call.args_preview.chars().count();
        let user_cap = if tool_display.arg_preview_cols > 0 {
            tool_display.arg_preview_cols as usize
        } else {
            usize::MAX
        };
        let desired_arg_len = full_arg_len.min(user_cap);

        // Only display `(ctrl+o to expand)` / `(ctrl+o to collapse)` if there is room without truncating the arg.
        if show_hint && base_w + desired_arg_len + trailing_hint.len() > max_cols {
            show_hint = false;
        }
        let hint_w = if show_hint { trailing_hint.len() } else { 0 };
        let avail = max_cols.saturating_sub(base_w + hint_w).max(12);
        let arg_budget = avail.min(user_cap);
        let preview = truncate_end(&call.args_preview, arg_budget);
        spans.push(Span::styled("(", Style::default().fg(TEXT_MUTED)));
        spans.push(Span::styled(preview, Style::default().fg(TEXT_PRIMARY)));
        spans.push(Span::styled(")", Style::default().fg(TEXT_MUTED)));
    } else if show_hint && 2 + call.tool_name.len() + elapsed_tag.len() + trailing_hint.len() > max_cols {
        show_hint = false;
    }

    if !elapsed_tag.is_empty() {
        spans.push(Span::styled(elapsed_tag, Style::default().fg(TEXT_DIM)));
    }
    if show_hint {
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
    tool_display: ToolDisplaySettings,
    running_dot: &str,
) -> Line<'static> {
    let any_running = calls.iter().any(|c| c.status == ToolStatus::Running);
    let any_err = calls
        .iter()
        .any(|c| matches!(c.status, ToolStatus::Error | ToolStatus::Denied));

    let (dot, dot_color) = if any_running {
        (running_dot, STATUS_WARN)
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

    let hint = if tool_display.show_expand_hint && 2 + breakdown.len() + " (ctrl+o to expand)".len() <= max_cols {
        " (ctrl+o to expand)"
    } else {
        ""
    };
    let body = truncate_end(&breakdown, max_cols.saturating_sub(hint.len() + 2));

    Line::from(vec![
        Span::styled(format!("{dot} "), Style::default().fg(dot_color)),
        Span::styled(body, Style::default().fg(TOOL_NAME)),
        Span::styled(hint, Style::default().fg(TEXT_DIM)),
    ])
}

/// Expands `MultiEdit` entries into individual `Edit` entries for display only,
/// so the model keeps using `MultiEdit` while the user sees clean individual `Edit(...)` calls.
fn expand_tool_calls_for_display(calls: &[ToolCallEntry]) -> Vec<ToolCallEntry> {
    let mut out = Vec::with_capacity(calls.len());
    for call in calls {
        if call.tool_name != "MultiEdit" {
            out.push(call.clone());
            continue;
        }
        push_expanded_multiedit(call, &mut out);
    }
    out
}

fn expand_tool_calls_for_display_refs(calls: &[&ToolCallEntry]) -> Vec<ToolCallEntry> {
    let mut out = Vec::with_capacity(calls.len());
    for call in calls {
        if call.tool_name != "MultiEdit" {
            out.push((*call).clone());
            continue;
        }
        push_expanded_multiedit(call, &mut out);
    }
    out
}

fn push_expanded_multiedit(call: &ToolCallEntry, out: &mut Vec<ToolCallEntry>) {
    let parsed = serde_json::from_str::<serde_json::Value>(&call.args_raw).ok();
    let path_preview = parsed
        .as_ref()
        .and_then(|v| v.get("path"))
        .and_then(|v| v.as_str())
        .map(compact_display_path)
        .unwrap_or_else(|| strip_multiedit_suffix(&call.args_preview));

    let edits = parsed
        .as_ref()
        .and_then(|v| v.get("edits"))
        .and_then(|v| v.as_array());

    let Some(edits) = edits.filter(|e| !e.is_empty()) else {
        let mut single = call.clone();
        single.tool_name = "Edit".to_string();
        single.args_preview = path_preview;
        out.push(single);
        return;
    };

    let total = edits.len();
    for (idx, edit) in edits.iter().enumerate() {
        let old_s = edit.get("old_string").and_then(|v| v.as_str());
        let new_s = edit.get("new_string").and_then(|v| v.as_str());
        let single_args = serde_json::json!({
            "path": parsed.as_ref().and_then(|v| v.get("path")).and_then(|v| v.as_str()).unwrap_or(""),
            "old_string": old_s.unwrap_or(""),
            "new_string": new_s.unwrap_or(""),
        })
        .to_string();

        let mini_diff = if call.status == ToolStatus::Success {
            match (old_s, new_s) {
                (Some(o), Some(n)) => {
                    let mut d = String::new();
                    for line in o.lines() {
                        d.push('-');
                        d.push_str(line);
                        d.push('\n');
                    }
                    for line in n.lines() {
                        d.push('+');
                        d.push_str(line);
                        d.push('\n');
                    }
                    if d.is_empty() { None } else { Some(d) }
                }
                _ => call.diff.clone(),
            }
        } else if idx + 1 == total {
            call.diff.clone()
        } else {
            None
        };

        let output = if idx + 1 == total {
            call.output.clone()
        } else {
            String::new()
        };

        out.push(ToolCallEntry {
            call_id: format!("{}#{}", call.call_id, idx + 1),
            tool_name: "Edit".to_string(),
            args_preview: path_preview.clone(),
            args_raw: single_args,
            status: call.status,
            output,
            diff: mini_diff,
            started_at: call.started_at,
            elapsed: call.elapsed,
        });
    }
}

fn compact_display_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(pos) = trimmed.rfind(['/', '\\']) {
        let name = &trimmed[pos + 1..];
        if !name.is_empty() {
            return name.to_string();
        }
    }
    trimmed.to_string()
}

fn strip_multiedit_suffix(preview: &str) -> String {
    if let Some(pos) = preview.rfind(" (") {
        if preview.ends_with(" edits)") || preview.ends_with(" edit)") {
            return preview[..pos].to_string();
        }
    }
    preview.to_string()
}

/// Low verbosity: shows ALL tool calls inline on a single compact line,
/// expanding to fit window width and showing `(ctrl+o to expand)` only if there is room.
fn render_low_single_line_refs(
    calls: &[ToolCallEntry],
    max_cols: usize,
    tool_display: ToolDisplaySettings,
    running_dot: &str,
) -> Line<'static> {
    if calls.is_empty() {
        return Line::from("");
    }
    let hint_text = " (ctrl+o to expand)";
    let n = calls.len();
    let sep = "  ";
    let sep_total = sep.len() * n.saturating_sub(1);
    let user_cap = if tool_display.arg_preview_cols > 0 {
        tool_display.arg_preview_cols as usize
    } else {
        usize::MAX
    };

    // Base width of all calls without arguments (`● Name`)
    let names_total: usize = calls.iter().map(|c| 2 + c.tool_name.chars().count()).sum::<usize>() + sep_total;
    // Full width if every call shows its untruncated (or user-capped) arg
    let args_full_total: usize = if tool_display.show_args {
        calls
            .iter()
            .map(|c| 2 + c.args_preview.chars().count().min(user_cap))
            .sum()
    } else {
        0
    };

    let full_total = names_total + args_full_total;
    let show_hint = tool_display.show_expand_hint && full_total + hint_text.len() <= max_cols;
    let hint_w = if show_hint { hint_text.len() } else { 0 };
    let budget = max_cols.saturating_sub(hint_w);

    // Decide per-call argument budget so ALL tool calls remain on the same line.
    let show_args_here = tool_display.show_args && names_total + n * 4 <= budget;
    let per_arg_budget: Vec<usize> = if !show_args_here {
        vec![0; n]
    } else if full_total <= budget {
        calls
            .iter()
            .map(|c| c.args_preview.chars().count().min(user_cap))
            .collect()
    } else {
        // Fairly shrink longer arguments first so short calls stay intact and every call fits.
        let avail_for_args = budget.saturating_sub(names_total + n * 2);
        let mut caps: Vec<usize> = calls
            .iter()
            .map(|c| c.args_preview.chars().count().min(user_cap))
            .collect();
        while caps.iter().sum::<usize>() > avail_for_args {
            if let Some((idx, _)) = caps.iter().enumerate().max_by_key(|(_, &v)| v) {
                if caps[idx] <= 3 {
                    break;
                }
                caps[idx] -= 1;
            } else {
                break;
            }
        }
        caps
    };

    let mut spans: Vec<Span<'static>> = Vec::new();
    for (i, call) in calls.iter().enumerate() {
        let (dot, dot_color) = match call.status {
            ToolStatus::Running => (running_dot, STATUS_WARN),
            ToolStatus::Success => ("●", STATUS_OK),
            ToolStatus::Error | ToolStatus::Denied => ("●", STATUS_ERR),
        };
        if i > 0 {
            spans.push(Span::raw(sep));
        }
        spans.push(Span::styled(format!("{dot} "), Style::default().fg(dot_color)));
        spans.push(Span::styled(
            call.tool_name.clone(),
            Style::default().fg(TOOL_NAME),
        ));
        if show_args_here && per_arg_budget[i] > 0 {
            let short_arg = truncate_end(&call.args_preview, per_arg_budget[i]);
            spans.push(Span::styled(format!("({short_arg})"), Style::default().fg(TEXT_MUTED)));
        }
    }

    if show_hint {
        spans.push(Span::styled(hint_text, Style::default().fg(TEXT_DIM)));
    }
    Line::from(spans)
}

fn render_tool_detail(
    call: &ToolCallEntry,
    max_cols: usize,
    tool_display: ToolDisplaySettings,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let indent = "    ";
    let usable = max_cols.saturating_sub(indent.len() + 2).max(16);

    if tool_display.show_output_args {
        let trimmed_args = call.args_raw.trim();
        if !trimmed_args.is_empty() && trimmed_args != "{}" {
            out.push(Line::from(Span::styled(
                format!("  args: {}", truncate_end(trimmed_args, usable)),
                Style::default().fg(TEXT_DIM),
            )));
        }
    }

    if let Some(ref diff) = call.diff {
        out.extend(render_diff_lines(diff, indent, tool_display.max_diff_lines as usize));
        return out;
    }

    let body = if call.output.trim().is_empty() {
        if call.status == ToolStatus::Running {
            return out;
        } else {
            "(no output)"
        }
    } else {
        call.output.trim()
    };

    let all_lines: Vec<&str> = body.lines().collect();
    let cap = tool_display.max_output_lines as usize;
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

    let pulse_phase = app.anim.effective_pulse_phase();
    let (mut lines, mut owners) = cache.render_all(
        &app.transcript,
        area.width,
        app.config.verbosity,
        app.config.tool_display,
        app.config.show_timestamps,
        app.config.show_perf_metrics,
        pulse_phase,
        app.anim.running_tool_dot_char(),
    );

    if app.is_working {
        let mut spans = vec![
            Span::styled(
                format!("  {} ", app.anim.spinner_char()),
                Style::default().fg(pulse_cyan(pulse_phase)),
            ),
            Span::styled(
                format!("{}…", app.anim.working_word()),
                Style::default()
                    .fg(pulse_cyan(pulse_phase))
                    .add_modifier(Modifier::BOLD),
            ),
        ];
        if app.config.show_perf_metrics {
            if let Some(started) = app.turn_started_at {
                spans.push(Span::styled(
                    format!(" · {}", format_duration(started.elapsed())),
                    Style::default().fg(TEXT_DIM),
                ));
            }
            if let Some(tps) = app.live_tok_per_sec() {
                spans.push(Span::styled(
                    format!(" · {tps:.1} tok/s"),
                    Style::default().fg(TEXT_DIM),
                ));
            }
        }
        lines.push(Line::from(spans));
        owners.push(None);
    }

    let total = lines.len();
    // Record first line offset per transcript item for exact `/find` jump navigation.
    app.item_line_offsets.clear();
    let mut last_owner: Option<u64> = None;
    for (idx, owner) in owners.iter().enumerate() {
        if *owner != last_owner {
            if let Some(id) = *owner {
                if !app.item_line_offsets.iter().any(|(existing, _)| *existing == id) {
                    app.item_line_offsets.push((id, idx));
                }
            }
            last_owner = *owner;
        }
    }
    app.total_transcript_lines = total;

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
