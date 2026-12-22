use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use crate::tui::anim::MascotMood;
use crate::tui::theme::{MASCOT_BODY, MASCOT_EYE, MASCOT_HIGHLIGHT, MASCOT_SHADE, STATUS_ERR};

// Pixel color codes:
// '.' = transparent
// 'H' = highlight crest (bright ice cyan)
// 'B' = main body (bright cyan)
// 'S' = shade / limbs (deeper cyan)
// 'E' = eye (dark)
// 'R' = error X eye

const FULL_IDLE: &[&str] = &[
    "..HH....HH..HH..",
    "..BB..BBBBBBBB..",
    "..BBBBBBBBBBBB..",
    "BBBBEEBBBBEEBBBB",
    "BBBBEEBBBBEEBBBB",
    "BBSSSSSSSSSSSSBB",
    "..SS.SS..SS.SS..",
    "................",
];

const FULL_BLINK: &[&str] = &[
    "..HH....HH..HH..",
    "..BB..BBBBBBBB..",
    "..BBBBBBBBBBBB..",
    "BBBBBBBBBBBBBBBB",
    "BBBBEEBBBBEEBBBB",
    "BBSSSSSSSSSSSSBB",
    "..SS.SS..SS.SS..",
    "................",
];

const FULL_HAPPY: &[&str] = &[
    "..HH....HH..HH..",
    "..BB..BBBBBBBB..",
    "..BBBBBBBBBBBB..",
    "BBBE..EBBBBE..EB",
    "BBBEEEEBBBBEEEEB",
    "BBSSSSSSSSSSSSBB",
    "..SS.SS..SS.SS..",
    "................",
];

const FULL_WORKING: &[&str] = &[
    "...HH..HH..HH...",
    "..BBBBBBBBBBBB..",
    "..BB..BBBBBBBB..",
    "BBBBEEBBBBEEBBBB",
    "BBBBBEEBBBBEEBBB",
    "BBSSSSSSSSSSSSBB",
    ".SS..SS..SS..SS.",
    "................",
];

const FULL_ERROR: &[&str] = &[
    "..HH....HH..HH..",
    "..BB..BBBBBBBB..",
    "..BBBBBBBBBBBB..",
    "BBBR..RBBBBR..RB",
    "BBBB..BBBBBB..BB",
    "BBSSSSSSSSSSSSBB",
    "..SS.SS..SS.SS..",
    "................",
];

const MINI_SPRITE: &[&str] = &[
    ".HH.HH.H.",
    ".BBBBBBB.",
    "BBEEBEEBB",
    "BSSSSSSSB",
    ".S.S.S.S.",
    ".........",
];

fn pixel_color(ch: char) -> Option<Color> {
    match ch {
        '.' => None,
        'H' => Some(MASCOT_HIGHLIGHT),
        'B' => Some(MASCOT_BODY),
        'S' => Some(MASCOT_SHADE),
        'E' => Some(MASCOT_EYE),
        'R' => Some(STATUS_ERR),
        _ => None,
    }
}

/// Renders a pixel grid with Unicode half-blocks (`▀`, `▄`, `█`) for crisp 2x vertical pixel density.
fn render_half_blocks(rows: &[&str], bg: Option<Color>) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut y = 0;
    while y < rows.len() {
        let top: Vec<char> = rows[y].chars().collect();
        let bot: Vec<char> = if y + 1 < rows.len() {
            rows[y + 1].chars().collect()
        } else {
            vec!['.'; top.len()]
        };

        let mut spans = Vec::with_capacity(top.len());
        let width = top.len().max(bot.len());
        for x in 0..width {
            let t = top.get(x).copied().and_then(pixel_color);
            let b = bot.get(x).copied().and_then(pixel_color);
            let (glyph, style) = match (t, b) {
                (Some(tc), Some(bc)) if tc == bc => ("█", Style::default().fg(tc)),
                (Some(tc), Some(bc)) => ("▀", Style::default().fg(tc).bg(bc)),
                (Some(tc), None) => {
                    let st = Style::default().fg(tc);
                    ("▀", if let Some(bgc) = bg { st.bg(bgc) } else { st })
                }
                (None, Some(bc)) => {
                    let st = Style::default().fg(bc);
                    ("▄", if let Some(bgc) = bg { st.bg(bgc) } else { st })
                }
                (None, None) => (" ", Style::default()),
            };
            spans.push(Span::styled(glyph, style));
        }
        lines.push(Line::from(spans));
        y += 2;
    }
    lines
}

pub fn render_full_mascot(mood: MascotMood) -> Vec<Line<'static>> {
    let sprite = match mood {
        MascotMood::Idle => FULL_IDLE,
        MascotMood::Blink => FULL_BLINK,
        MascotMood::Happy => FULL_HAPPY,
        MascotMood::Working => FULL_WORKING,
        MascotMood::Error => FULL_ERROR,
    };
    render_half_blocks(sprite, None)
}

pub fn render_mini_mascot(mood: MascotMood) -> Vec<Line<'static>> {
    let _ = mood;
    render_half_blocks(MINI_SPRITE, None)
}

pub const FULL_MASCOT_WIDTH: u16 = 16;
pub const MINI_MASCOT_WIDTH: u16 = 9;
