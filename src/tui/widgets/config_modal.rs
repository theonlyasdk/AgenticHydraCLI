use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::app::App;
use crate::config::{config_path, PermissionMode};
use crate::tui::text_util::{truncate_middle, wrap_text};
use crate::tui::theme::{
    permission_mode_color, ACCENT_BLUE, ACCENT_BRIGHT, ACCENT_PRIMARY, BORDER_SUBTLE, STATUS_OK,
    SURFACE_ELEVATED, SURFACE_MODAL, TEXT_DIM, TEXT_MUTED, TEXT_PRIMARY,
};
use crate::tui::widgets::provider_modal::centered_rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingId {
    AgentMode,
    Verbosity,
    ToolShowArgs,
    ToolArgWidth,
    ToolShowElapsed,
    ToolShowExpandHint,
    ToolShowOutputArgs,
    ToolMaxOutputLines,
    ToolMaxDiffLines,
    ThinkingBlocks,
    MicroAnimations,
    AnimMascotBlink,
    AnimComposerShimmer,
    AnimSpinners,
    AnimPulse,
    AnimWorkingWords,
    AnimTransitions,
    ShowTimestamps,
    ShowPerfMetrics,
    AutoExpandTools,
    AutoResume,
    RelativeTime,
    ContextWindow,
    MaxOutputTokens,
    PreventRateLimits,
    ResumeOnRateLimit,
    RequestsPerMinute,
    VisionModel,
    FastModel,
    AutoCompact,
    CompactThreshold,
    ScrubSecrets,
    StreamerMode,
}

pub struct SettingItem {
    pub id: SettingId,
    pub label: &'static str,
    pub description: &'static str,
}

pub const SETTINGS_ITEMS: &[SettingItem] = &[
    SettingItem {
        id: SettingId::AgentMode,
        label: "Agent Mode",
        description: "'ask': prompt before edits & commands. 'auto': auto-approve safe workspace actions. 'turbo': unrestricted zero-prompt execution. 'plan': read-only exploration.",
    },
    SettingItem {
        id: SettingId::Verbosity,
        label: "Tool Call Verbosity",
        description: "'high': one line per call. 'medium': consolidated verbs (2 Read, 1 Edited). 'low': all calls on one line.",
    },
    SettingItem {
        id: SettingId::ToolShowArgs,
        label: "  Tools: Show Args",
        description: "Show file paths and command previews inside collapsed tool calls (off = tool name only).",
    },
    SettingItem {
        id: SettingId::ToolArgWidth,
        label: "  Tools: Arg Width",
        description: "Cap on collapsed tool argument preview columns ('auto' uses full terminal width).",
    },
    SettingItem {
        id: SettingId::ToolShowElapsed,
        label: "  Tools: Show Elapsed",
        description: "Display live elapsed duration next to running tool calls.",
    },
    SettingItem {
        id: SettingId::ToolShowExpandHint,
        label: "  Tools: Expand Hint",
        description: "Show '(ctrl+o to expand)' / '(ctrl+o to collapse)' hints on tool groups.",
    },
    SettingItem {
        id: SettingId::ToolShowOutputArgs,
        label: "  Tools: Raw Args Line",
        description: "Include the raw JSON 'args:' header line when a tool call is expanded.",
    },
    SettingItem {
        id: SettingId::ToolMaxOutputLines,
        label: "  Tools: Max Out Lines",
        description: "Maximum lines of tool stdout/output shown when expanded.",
    },
    SettingItem {
        id: SettingId::ToolMaxDiffLines,
        label: "  Tools: Max Diff Lines",
        description: "Maximum diff lines shown when an Edit/Create tool call is expanded.",
    },
    SettingItem {
        id: SettingId::ThinkingBlocks,
        label: "Thinking Blocks",
        description: "Show expandable reasoning traces emitted by thinking-capable models (e.g. DeepSeek R1, Nemotron, Claude).",
    },
    SettingItem {
        id: SettingId::MicroAnimations,
        label: "Micro-Animations",
        description: "Master switch for all TUI animations (individual components can also be toggled below).",
    },
    SettingItem {
        id: SettingId::AnimMascotBlink,
        label: "  Anim: Mascot Blink",
        description: "Hydra mascot eye blinking while idle and temporary happy/error mood flashes.",
    },
    SettingItem {
        id: SettingId::AnimComposerShimmer,
        label: "  Anim: Composer Shimmer",
        description: "Traveling gradient shimmer along the composer divider line while working.",
    },
    SettingItem {
        id: SettingId::AnimSpinners,
        label: "  Anim: Spinners & Dots",
        description: "Animated braille spinners and pulsing tool status dots (off = static dot).",
    },
    SettingItem {
        id: SettingId::AnimPulse,
        label: "  Anim: Cyan Pulse Glow",
        description: "Breathing cyan color pulse on streaming cursor, thinking header, and working line.",
    },
    SettingItem {
        id: SettingId::AnimWorkingWords,
        label: "  Anim: Working Words",
        description: "Rotate playful words (Discombobulating, Marinating, etc.) instead of static 'Working'.",
    },
    SettingItem {
        id: SettingId::AnimTransitions,
        label: "  Anim: Open Transitions",
        description: "Smooth expand transitions when opening the startup box and modal dialogs.",
    },
    SettingItem {
        id: SettingId::ShowTimestamps,
        label: "Show Timestamps",
        description: "Display local HH:MM:SS timestamps on user prompts and turn summary lines.",
    },
    SettingItem {
        id: SettingId::ShowPerfMetrics,
        label: "Show tok/s & Elapsed",
        description: "Show live and final generation throughput (tok/s) and total elapsed time since the last user message.",
    },
    SettingItem {
        id: SettingId::AutoExpandTools,
        label: "Auto-Expand Tools",
        description: "Automatically expand tool call diffs and command outputs instead of collapsing them behind (ctrl+o to expand).",
    },
    SettingItem {
        id: SettingId::AutoResume,
        label: "Auto-Resume Session",
        description: "Automatically resume the most recent saved session for the current folder on startup (use --new to start fresh).",
    },
    SettingItem {
        id: SettingId::RelativeTime,
        label: "Relative Time",
        description: "Format elapsed durations concisely (e.g. 0.4s, 8s, 1m 12s).",
    },
    SettingItem {
        id: SettingId::ContextWindow,
        label: "Context Window",
        description: "Token budget used to calculate the ctx % meter and remaining context gauge in the bottom bar.",
    },
    SettingItem {
        id: SettingId::MaxOutputTokens,
        label: "Max Output Tokens",
        description: "Maximum completion tokens requested per model turn.",
    },
    SettingItem {
        id: SettingId::PreventRateLimits,
        label: "Prevent Rate Limits",
        description: "Shared sliding-window request pacer with 5% headroom and proactive header throttling (NIM: 40, Gemini/Groq: 30, others: 60 RPM).",
    },
    SettingItem {
        id: SettingId::ResumeOnRateLimit,
        label: "Resume on Rate Limit",
        description: "Automatically wait for Retry-After / reset headers on HTTP 429 and resume up to 3 times.",
    },
    SettingItem {
        id: SettingId::RequestsPerMinute,
        label: "Requests / Minute",
        description: "'auto' follows the provider's documented budget. Override globally if your tier differs.",
    },
    SettingItem {
        id: SettingId::VisionModel,
        label: "Vision Model Route",
        description: "Auto-switch to this model when [Image N] media is attached (default: same as active model).",
    },
    SettingItem {
        id: SettingId::FastModel,
        label: "Fast Model Route",
        description: "Lightweight model used for quick side tasks like /btw, /commit, and Delegate subagents (default: same as active model).",
    },
    SettingItem {
        id: SettingId::AutoCompact,
        label: "Auto-Compact",
        description: "Automatically compact older conversation turns when estimated context reaches the threshold percentage.",
    },
    SettingItem {
        id: SettingId::CompactThreshold,
        label: "Compact Threshold",
        description: "Context window percentage that triggers automatic compaction (default: 80%).",
    },
    SettingItem {
        id: SettingId::ScrubSecrets,
        label: "Scrub Secrets",
        description: "Redact detected API keys, bearer tokens, and private keys from tool outputs before sending to providers.",
    },
    SettingItem {
        id: SettingId::StreamerMode,
        label: "Streamer Mode",
        description: "Hide OS usernames in paths, fully mask API keys & custom URLs in /providers, and redact cloud account/org IDs from errors.",
    },
];

pub fn filtered_settings(query: &str) -> Vec<&'static SettingItem> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return SETTINGS_ITEMS.iter().collect();
    }
    SETTINGS_ITEMS
        .iter()
        .filter(|s| {
            s.label.to_lowercase().contains(&q) || s.description.to_lowercase().contains(&q)
        })
        .collect()
}

pub fn setting_value(app: &App, id: SettingId) -> (String, Color) {
    match id {
        SettingId::AgentMode => (
            app.config.permission_mode.label().to_string(),
            permission_mode_color(app.config.permission_mode),
        ),
        SettingId::Verbosity => (app.config.verbosity.label().to_string(), ACCENT_BRIGHT),
        SettingId::ToolShowArgs => on_off(app.config.tool_display.show_args),
        SettingId::ToolArgWidth => {
            if app.config.tool_display.arg_preview_cols == 0 {
                ("auto".to_string(), ACCENT_BRIGHT)
            } else {
                (format!("{} cols", app.config.tool_display.arg_preview_cols), TEXT_PRIMARY)
            }
        }
        SettingId::ToolShowElapsed => on_off(app.config.tool_display.show_elapsed),
        SettingId::ToolShowExpandHint => on_off(app.config.tool_display.show_expand_hint),
        SettingId::ToolShowOutputArgs => on_off(app.config.tool_display.show_output_args),
        SettingId::ToolMaxOutputLines => (
            format!("{} lines", app.config.tool_display.max_output_lines),
            TEXT_PRIMARY,
        ),
        SettingId::ToolMaxDiffLines => (
            format!("{} lines", app.config.tool_display.max_diff_lines),
            TEXT_PRIMARY,
        ),
        SettingId::ThinkingBlocks => on_off(app.config.thinking_enabled),
        SettingId::MicroAnimations => on_off(app.config.animations_enabled),
        SettingId::AnimMascotBlink => on_off(app.config.anim_parts.mascot_blink),
        SettingId::AnimComposerShimmer => on_off(app.config.anim_parts.composer_shimmer),
        SettingId::AnimSpinners => on_off(app.config.anim_parts.spinners),
        SettingId::AnimPulse => on_off(app.config.anim_parts.pulse),
        SettingId::AnimWorkingWords => on_off(app.config.anim_parts.working_words),
        SettingId::AnimTransitions => on_off(app.config.anim_parts.transitions),
        SettingId::ShowTimestamps => on_off(app.config.show_timestamps),
        SettingId::ShowPerfMetrics => on_off(app.config.show_perf_metrics),
        SettingId::AutoExpandTools => on_off(app.config.auto_expand_tools),
        SettingId::AutoResume => on_off(app.config.auto_resume),
        SettingId::RelativeTime => on_off(app.config.relative_time),
        SettingId::ContextWindow => {
            if app.config.context_window == 0 {
                let inferred = crate::config::providers::inferred_context_window(&app.active_model());
                (
                    format!(
                        "auto ({})",
                        crate::config::providers::format_context_window(inferred)
                    ),
                    ACCENT_BRIGHT,
                )
            } else {
                (
                    crate::config::providers::format_context_window(app.config.context_window),
                    TEXT_PRIMARY,
                )
            }
        }
        SettingId::MaxOutputTokens => (app.config.max_output_tokens.to_string(), TEXT_PRIMARY),
        SettingId::PreventRateLimits => on_off(app.config.prevent_rate_limits),
        SettingId::ResumeOnRateLimit => on_off(app.config.resume_on_rate_limit),
        SettingId::RequestsPerMinute => {
            if app.config.requests_per_minute == 0 {
                let doc = crate::agent::rate_limits::documented_rpm(&app.config.active_provider)
                    .map(|r| format!("auto ({r} rpm)"))
                    .unwrap_or_else(|| "auto (unlimited)".to_string());
                (doc, ACCENT_BRIGHT)
            } else {
                (format!("{} rpm", app.config.requests_per_minute), TEXT_PRIMARY)
            }
        }
        SettingId::VisionModel => (
            app.config
                .vision_model
                .clone()
                .unwrap_or_else(|| "same as active".to_string()),
            if app.config.vision_model.is_some() { ACCENT_BRIGHT } else { TEXT_DIM },
        ),
        SettingId::FastModel => (
            app.config
                .fast_model
                .clone()
                .unwrap_or_else(|| "same as active".to_string()),
            if app.config.fast_model.is_some() { ACCENT_BRIGHT } else { TEXT_DIM },
        ),
        SettingId::AutoCompact => on_off(app.config.auto_compact),
        SettingId::CompactThreshold => (
            format!("{}%", app.config.auto_compact_threshold),
            ACCENT_BRIGHT,
        ),
        SettingId::ScrubSecrets => on_off(app.config.scrub_secrets),
        SettingId::StreamerMode => on_off(app.config.streamer_mode),
    }
}

fn on_off(v: bool) -> (String, Color) {
    if v {
        ("on".to_string(), STATUS_OK)
    } else {
        ("off".to_string(), TEXT_DIM)
    }
}

const CONTEXT_CHOICES: &[u64] = &[0, 32_000, 64_000, 128_000, 200_000, 256_000, 1_000_000];
const MAX_OUT_CHOICES: &[u32] = &[2048, 4096, 8192, 16384];
const RPM_CHOICES: &[u32] = &[0, 10, 20, 30, 40, 60, 120];

pub fn cycle_setting(app: &mut App, id: SettingId, forward: bool) {
    match id {
        SettingId::AgentMode => {
            app.config.permission_mode = if forward {
                app.config.permission_mode.next()
            } else {
                match app.config.permission_mode {
                    PermissionMode::Ask => PermissionMode::Plan,
                    PermissionMode::Auto => PermissionMode::Ask,
                    PermissionMode::Turbo => PermissionMode::Auto,
                    PermissionMode::Plan => PermissionMode::Turbo,
                }
            };
            app.sync_live_permission_mode();
        }
        SettingId::Verbosity => {
            app.config.verbosity = app.config.verbosity.toggle();
        }
        SettingId::ToolShowArgs => {
            app.config.tool_display.show_args = !app.config.tool_display.show_args;
        }
        SettingId::ToolArgWidth => {
            const WIDTHS: &[u16] = &[0, 40, 60, 80, 120];
            let cur = WIDTHS
                .iter()
                .position(|&w| w == app.config.tool_display.arg_preview_cols)
                .unwrap_or(0);
            let next = if forward {
                (cur + 1) % WIDTHS.len()
            } else if cur == 0 {
                WIDTHS.len() - 1
            } else {
                cur - 1
            };
            app.config.tool_display.arg_preview_cols = WIDTHS[next];
        }
        SettingId::ToolShowElapsed => {
            app.config.tool_display.show_elapsed = !app.config.tool_display.show_elapsed;
        }
        SettingId::ToolShowExpandHint => {
            app.config.tool_display.show_expand_hint = !app.config.tool_display.show_expand_hint;
        }
        SettingId::ToolShowOutputArgs => {
            app.config.tool_display.show_output_args = !app.config.tool_display.show_output_args;
        }
        SettingId::ToolMaxOutputLines => {
            const CAPS: &[u16] = &[8, 16, 24, 48, 100];
            let cur = CAPS
                .iter()
                .position(|&c| c == app.config.tool_display.max_output_lines)
                .unwrap_or(2);
            let next = if forward {
                (cur + 1) % CAPS.len()
            } else if cur == 0 {
                CAPS.len() - 1
            } else {
                cur - 1
            };
            app.config.tool_display.max_output_lines = CAPS[next];
        }
        SettingId::ToolMaxDiffLines => {
            const CAPS: &[u16] = &[12, 24, 40, 80, 160];
            let cur = CAPS
                .iter()
                .position(|&c| c == app.config.tool_display.max_diff_lines)
                .unwrap_or(2);
            let next = if forward {
                (cur + 1) % CAPS.len()
            } else if cur == 0 {
                CAPS.len() - 1
            } else {
                cur - 1
            };
            app.config.tool_display.max_diff_lines = CAPS[next];
        }
        SettingId::ThinkingBlocks => {
            app.config.thinking_enabled = !app.config.thinking_enabled;
        }
        SettingId::MicroAnimations => {
            app.config.animations_enabled = !app.config.animations_enabled;
            app.anim.sync_settings(app.config.animations_enabled, app.config.anim_parts);
        }
        SettingId::AnimMascotBlink => {
            app.config.anim_parts.mascot_blink = !app.config.anim_parts.mascot_blink;
            app.anim.sync_settings(app.config.animations_enabled, app.config.anim_parts);
        }
        SettingId::AnimComposerShimmer => {
            app.config.anim_parts.composer_shimmer = !app.config.anim_parts.composer_shimmer;
            app.anim.sync_settings(app.config.animations_enabled, app.config.anim_parts);
        }
        SettingId::AnimSpinners => {
            app.config.anim_parts.spinners = !app.config.anim_parts.spinners;
            app.anim.sync_settings(app.config.animations_enabled, app.config.anim_parts);
        }
        SettingId::AnimPulse => {
            app.config.anim_parts.pulse = !app.config.anim_parts.pulse;
            app.anim.sync_settings(app.config.animations_enabled, app.config.anim_parts);
        }
        SettingId::AnimWorkingWords => {
            app.config.anim_parts.working_words = !app.config.anim_parts.working_words;
            app.anim.sync_settings(app.config.animations_enabled, app.config.anim_parts);
        }
        SettingId::AnimTransitions => {
            app.config.anim_parts.transitions = !app.config.anim_parts.transitions;
            app.anim.sync_settings(app.config.animations_enabled, app.config.anim_parts);
        }
        SettingId::ShowTimestamps => {
            app.config.show_timestamps = !app.config.show_timestamps;
        }
        SettingId::ShowPerfMetrics => {
            app.config.show_perf_metrics = !app.config.show_perf_metrics;
        }
        SettingId::AutoExpandTools => {
            app.config.auto_expand_tools = !app.config.auto_expand_tools;
            app.tools_expanded_default = app.config.auto_expand_tools;
        }
        SettingId::AutoResume => {
            app.config.auto_resume = !app.config.auto_resume;
        }
        SettingId::RelativeTime => {
            app.config.relative_time = !app.config.relative_time;
        }
        SettingId::ContextWindow => {
            let cur = CONTEXT_CHOICES
                .iter()
                .position(|&c| c == app.config.context_window)
                .unwrap_or(0);
            let next = if forward {
                (cur + 1) % CONTEXT_CHOICES.len()
            } else if cur == 0 {
                CONTEXT_CHOICES.len() - 1
            } else {
                cur - 1
            };
            app.config.context_window = CONTEXT_CHOICES[next];
        }
        SettingId::MaxOutputTokens => {
            let cur = MAX_OUT_CHOICES
                .iter()
                .position(|&c| c == app.config.max_output_tokens)
                .unwrap_or(2);
            let next = if forward {
                (cur + 1) % MAX_OUT_CHOICES.len()
            } else if cur == 0 {
                MAX_OUT_CHOICES.len() - 1
            } else {
                cur - 1
            };
            app.config.max_output_tokens = MAX_OUT_CHOICES[next];
        }
        SettingId::PreventRateLimits => {
            app.config.prevent_rate_limits = !app.config.prevent_rate_limits;
        }
        SettingId::ResumeOnRateLimit => {
            app.config.resume_on_rate_limit = !app.config.resume_on_rate_limit;
        }
        SettingId::AutoCompact => {
            app.config.auto_compact = !app.config.auto_compact;
        }
        SettingId::CompactThreshold => {
            const THRESHOLDS: &[u8] = &[60, 70, 75, 80, 85, 90];
            let cur = THRESHOLDS
                .iter()
                .position(|&c| c == app.config.auto_compact_threshold)
                .unwrap_or(3);
            let next = if forward {
                (cur + 1) % THRESHOLDS.len()
            } else if cur == 0 {
                THRESHOLDS.len() - 1
            } else {
                cur - 1
            };
            app.config.auto_compact_threshold = THRESHOLDS[next];
        }
        SettingId::ScrubSecrets => {
            app.config.scrub_secrets = !app.config.scrub_secrets;
        }
        SettingId::StreamerMode => {
            app.config.streamer_mode = !app.config.streamer_mode;
        }
        SettingId::RequestsPerMinute => {
            let cur = RPM_CHOICES
                .iter()
                .position(|&c| c == app.config.requests_per_minute)
                .unwrap_or(0);
            let next = if forward {
                (cur + 1) % RPM_CHOICES.len()
            } else if cur == 0 {
                RPM_CHOICES.len() - 1
            } else {
                cur - 1
            };
            app.config.requests_per_minute = RPM_CHOICES[next];
        }
        SettingId::VisionModel => {
            let models = app.model_modal.models.clone();
            if models.is_empty() {
                app.config.vision_model = None;
            } else {
                app.config.vision_model = cycle_optional_model(app.config.vision_model.as_deref(), &models, forward);
            }
        }
        SettingId::FastModel => {
            let models = app.model_modal.models.clone();
            if models.is_empty() {
                app.config.fast_model = None;
            } else {
                app.config.fast_model = cycle_optional_model(app.config.fast_model.as_deref(), &models, forward);
            }
        }
    }
    let _ = app.config.save();
}

fn cycle_optional_model(current: Option<&str>, models: &[String], forward: bool) -> Option<String> {
    let total = models.len() + 1; // index 0 = None ("same as active")
    let cur_idx = match current {
        None => 0,
        Some(c) => models.iter().position(|m| m == c).map(|i| i + 1).unwrap_or(0),
    };
    let next_idx = if forward {
        (cur_idx + 1) % total
    } else if cur_idx == 0 {
        total - 1
    } else {
        cur_idx - 1
    };
    if next_idx == 0 { None } else { Some(models[next_idx - 1].clone()) }
}

/// AGY-style Settings dialog (matches uploaded img1 inside a crisp rounded modal).
pub fn render_config_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 84, 82, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " Settings ",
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
    if inner.height < 12 || inner.width < 36 {
        return;
    }

    let pad_x = inner.x + 2;
    let content_w = inner.width.saturating_sub(4);
    let mut y = inner.y + 1;

    // 1. Search bar with subtle underline (exact AGY img1 layout)
    let search_line = Line::from(vec![
        Span::styled("Search: ", Style::default().fg(TEXT_PRIMARY)),
        Span::styled(
            if app.config_search.is_empty() {
                ""
            } else {
                &app.config_search
            },
            Style::default().fg(ACCENT_BRIGHT),
        ),
        Span::styled("▌", Style::default().fg(ACCENT_BRIGHT)),
    ]);
    frame.render_widget(Paragraph::new(search_line), Rect::new(pad_x, y, content_w, 1));
    y += 1;
    let bar_w = 24usize.min(content_w as usize);
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!("        {}", "─".repeat(bar_w.saturating_sub(8).max(12))),
            Style::default().fg(BORDER_SUBTLE),
        )),
        Rect::new(pad_x, y, content_w, 1),
    );
    y += 2;

    // 2. Two-column filtered settings list
    let items = filtered_settings(&app.config_search);
    let reserve_bottom = 6u16; // desc (2) + range (1) + config path (1) + keyboard (1) + gap
    let list_h = (inner.y + inner.height)
        .saturating_sub(y + reserve_bottom)
        .max(3) as usize;
    let total = items.len();
    let sel_idx = app
        .config_selected_idx
        .min(total.saturating_sub(1));
    let start = sel_idx.saturating_sub(list_h.saturating_sub(1));
    let end = (start + list_h).min(total);
    let label_col_w = 28usize.min((content_w as usize).saturating_sub(14));

    if items.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  No matching settings",
                Style::default().fg(TEXT_DIM),
            )),
            Rect::new(pad_x, y, content_w, 1),
        );
    } else {
        for (i, item) in items[start..end].iter().enumerate() {
            let abs = start + i;
            let sel = abs == sel_idx;
            let (val, val_color) = setting_value(app, item.id);
            let bg = if sel { SURFACE_ELEVATED } else { SURFACE_MODAL };
            let prefix = if sel { "> " } else { "  " };
            let line = Line::from(vec![
                Span::styled(
                    prefix,
                    Style::default()
                        .fg(ACCENT_BLUE)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{:<width$}", item.label, width = label_col_w),
                    Style::default()
                        .fg(if sel { ACCENT_BLUE } else { TEXT_PRIMARY })
                        .bg(bg)
                        .add_modifier(if sel { Modifier::BOLD } else { Modifier::empty() }),
                ),
                Span::styled(
                    val,
                    Style::default()
                        .fg(if sel { ACCENT_BLUE } else { val_color })
                        .bg(bg)
                        .add_modifier(if sel { Modifier::BOLD } else { Modifier::empty() }),
                ),
            ]);
            frame.render_widget(Paragraph::new(line), Rect::new(pad_x, y + i as u16, content_w, 1));
        }
    }

    // 3. Description block for currently highlighted item (exact AGY img1 layout)
    let desc_y = (inner.y + inner.height).saturating_sub(5);
    if let Some(active_item) = items.get(sel_idx) {
        let wrapped = wrap_text(active_item.description, content_w as usize);
        for (i, line) in wrapped.iter().take(2).enumerate() {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    line.clone(),
                    Style::default().fg(TEXT_MUTED),
                )),
                Rect::new(pad_x, desc_y + i as u16, content_w, 1),
            );
        }
    }

    // 4. Range counter `[1-10 of 10 items]` + config path
    let range_y = (inner.y + inner.height).saturating_sub(2);
    let range_text = if total == 0 {
        "[0 items]".to_string()
    } else {
        format!("[{}-{} of {} items]", start + 1, end, total)
    };
    let cfg_path_str = crate::agent::scrub::redact_path_for_display(
        &config_path().display().to_string(),
        app.config.streamer_mode,
    );
    let path_disp = truncate_middle(
        &cfg_path_str,
        (content_w as usize).saturating_sub(range_text.len() + 6),
    );
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(range_text, Style::default().fg(TEXT_DIM)),
            Span::styled(format!("   {path_disp}"), Style::default().fg(TEXT_DIM)),
        ])),
        Rect::new(pad_x, range_y, content_w, 1),
    );

    // 5. AGY Keyboard footer line
    let foot_y = (inner.y + inner.height).saturating_sub(1);
    let foot = Line::from(vec![
        Span::styled("Keyboard: ", Style::default().fg(TEXT_MUTED)),
        Span::styled("↑/↓", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" Nav  ", Style::default().fg(TEXT_DIM)),
        Span::styled("←/→", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" Change  ", Style::default().fg(TEXT_DIM)),
        Span::styled("enter", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" Select  ", Style::default().fg(TEXT_DIM)),
        Span::styled("esc", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" Clear Search/Exit", Style::default().fg(TEXT_DIM)),
    ]);
    frame.render_widget(Paragraph::new(foot), Rect::new(pad_x, foot_y, content_w, 1));
}

pub fn render_help_modal(frame: &mut Frame, area: Rect, app: &App) {
    let rect = centered_rect(area, 66, 68, app.anim.modal_progress);
    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Span::styled(
            " ◈ AgenticHydraCLI Shortcuts ",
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

    let items = [
        ("Enter", "Send prompt or execute selected command / @file"),
        ("Ctrl+K", "Open unified Command Palette"),
        ("Shift+Enter", "Insert newline in composer"),
        ("Tab", "Complete slash command, /cd folder, or @file"),
        ("@<query>", "Search files, @git, @staged, @errors"),
        ("Ctrl+V", "Paste clipboard image [Image N] (or verbosity)"),
        ("Alt+V", "Toggle High (img4) ↔ Low (img5) verbosity"),
        ("Ctrl+X", "Remove last attached image"),
        ("Ctrl+O", "Expand / collapse tools, diffs, media & thoughts"),
        ("Shift+Tab", "Cycle mode: ask → auto → turbo → plan"),
        ("Ctrl+P", "Open /providers API key setup screen"),
        ("Esc", "Dismiss /btw, cancel turn, close dropdown/modal"),
    ];

    let mut lines = vec![Line::from("")];
    for (k, d) in items {
        lines.push(Line::from(vec![
            Span::styled(
                format!("  {k:<14}"),
                Style::default()
                    .fg(ACCENT_BLUE)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(d, Style::default().fg(TEXT_MUTED)),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("  Press ", Style::default().fg(TEXT_DIM)),
        Span::styled("Esc", Style::default().fg(ACCENT_BLUE)),
        Span::styled(" to close", Style::default().fg(TEXT_DIM)),
    ]));

    frame.render_widget(Paragraph::new(lines), inner);
}
