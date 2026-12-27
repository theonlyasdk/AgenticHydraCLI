use ratatui::style::Color;

use crate::config::PermissionMode;

// Bright Cyan Hydra palette
pub const ACCENT_PRIMARY: Color = Color::Rgb(34, 211, 238); // #22D3EE
pub const ACCENT_BRIGHT: Color = Color::Rgb(103, 232, 249); // #67E8F9
pub const ACCENT_BLUE: Color = Color::Rgb(56, 189, 248); // #38BDF8
pub const ACCENT_PURPLE: Color = Color::Rgb(168, 85, 247); // #A855F7

pub const MASCOT_BODY: Color = Color::Rgb(34, 211, 238); // Bright cyan body
pub const MASCOT_SHADE: Color = Color::Rgb(6, 182, 212); // Deeper cyan lower/limbs
pub const MASCOT_HIGHLIGHT: Color = Color::Rgb(165, 243, 252); // Soft ice crest highlight
pub const MASCOT_EYE: Color = Color::Rgb(10, 15, 24); // Crisp dark eyes

pub const TOOL_NAME: Color = Color::Rgb(218, 210, 128); // Soft muted yellow (matches agy)
pub const USAGE_AMBER: Color = Color::Rgb(250, 204, 21); // Token usage line (img5)

pub const STATUS_OK: Color = Color::Rgb(74, 222, 128); // Green tool dot (img4/5)
pub const STATUS_WARN: Color = Color::Rgb(251, 191, 36); // Amber auto badge (img3)
pub const STATUS_TURBO: Color = Color::Rgb(244, 114, 182); // Punchy magenta-pink turbo badge
pub const STATUS_ERR: Color = Color::Rgb(248, 113, 113); // Red error dot (img4)

pub const TEXT_PRIMARY: Color = Color::Rgb(241, 245, 249);
pub const THINKING_HEADER: Color = Color::Rgb(188, 196, 206); // Soft light grey when done
pub const THINKING_TEXT: Color = Color::Rgb(203, 213, 225); // Crisp non-italic thought prose
pub const TEXT_MUTED: Color = Color::Rgb(148, 163, 184);
pub const TEXT_DIM: Color = Color::Rgb(100, 116, 139);
pub const BORDER_SUBTLE: Color = Color::Rgb(55, 65, 81);
pub const SURFACE_MODAL: Color = Color::Rgb(13, 17, 23);
pub const SURFACE_ELEVATED: Color = Color::Rgb(20, 26, 36);
pub const DIFF_ADD: Color = Color::Rgb(74, 222, 128);
pub const DIFF_DEL: Color = Color::Rgb(248, 113, 113);

const GRADIENT_STOPS: &[(f32, (u8, u8, u8))] = &[
    (0.0, (34, 211, 238)),   // bright cyan
    (0.35, (56, 189, 248)),  // sky blue
    (0.68, (99, 102, 241)),  // indigo
    (1.0, (168, 85, 247)),   // purple
];

pub fn gradient_color(t: f32) -> Color {
    let clamped = t.rem_euclid(1.0);
    for pair in GRADIENT_STOPS.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if clamped >= t0 && clamped <= t1 {
            let local = (clamped - t0) / (t1 - t0).max(0.0001);
            let r = c0.0 as f32 + (c1.0 as f32 - c0.0 as f32) * local;
            let g = c0.1 as f32 + (c1.1 as f32 - c0.1 as f32) * local;
            let b = c0.2 as f32 + (c1.2 as f32 - c0.2 as f32) * local;
            return Color::Rgb(r.round() as u8, g.round() as u8, b.round() as u8);
        }
    }
    ACCENT_PRIMARY
}

/// Non-wrapping smooth gradient across 0..=1 for the AGY composer top line.
pub fn composer_rule_color(pos: f32, phase: f32, active: bool) -> Color {
    if !active {
        // Static left-to-right gradient: cyan -> sky -> indigo -> purple (matches img3!)
        let t = pos.clamp(0.0, 1.0);
        for pair in GRADIENT_STOPS.windows(2) {
            let (t0, c0) = pair[0];
            let (t1, c1) = pair[1];
            if t >= t0 && t <= t1 {
                let local = (t - t0) / (t1 - t0).max(0.0001);
                let r = c0.0 as f32 + (c1.0 as f32 - c0.0 as f32) * local;
                let g = c0.1 as f32 + (c1.1 as f32 - c0.1 as f32) * local;
                let b = c0.2 as f32 + (c1.2 as f32 - c0.2 as f32) * local;
                return Color::Rgb(r.round() as u8, g.round() as u8, b.round() as u8);
            }
        }
        return ACCENT_PRIMARY;
    }

    // Smooth traveling shimmer while streaming or running a tool
    let base = gradient_color(pos * 0.85 - phase);
    let Color::Rgb(r, g, b) = base else {
        return base;
    };
    let wave = ((pos * std::f32::consts::TAU - phase * std::f32::consts::TAU).sin() * 0.5 + 0.5).powf(4.0);
    let boost = (wave * 42.0).round() as u8;
    Color::Rgb(
        r.saturating_add(boost),
        g.saturating_add(boost),
        b.saturating_add(boost),
    )
}

pub fn permission_mode_color(mode: PermissionMode) -> Color {
    match mode {
        PermissionMode::Ask => ACCENT_BLUE,
        PermissionMode::Auto => STATUS_WARN,
        PermissionMode::Turbo => STATUS_TURBO,
        PermissionMode::Plan => ACCENT_PURPLE,
    }
}

pub fn pulse_cyan(phase: f32) -> Color {
    let wave = (phase * std::f32::consts::TAU).sin() * 0.5 + 0.5;
    let r = 8.0 + wave * 95.0;
    let g = 145.0 + wave * 87.0;
    let b = 178.0 + wave * 71.0;
    Color::Rgb(r.round() as u8, g.round() as u8, b.round() as u8)
}

pub fn ctx_color(pct: u8) -> Color {
    if pct >= 85 {
        STATUS_ERR
    } else if pct >= 65 {
        STATUS_WARN
    } else {
        STATUS_OK
    }
}
