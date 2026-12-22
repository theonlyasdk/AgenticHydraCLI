use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::tui::text_util::wrap_text;
use crate::tui::theme::{
    ACCENT_BLUE, ACCENT_BRIGHT, DIFF_ADD, DIFF_DEL, TEXT_DIM, TEXT_MUTED, TEXT_PRIMARY,
};

/// Fast markdown-to-Ratatui-lines renderer with code blocks, inline code highlights (blue like img5),
/// headings, bold/italic, bullets, and underlined URLs.
pub fn render_markdown(source: &str, max_cols: usize, indent: &str) -> Vec<Line<'static>> {
    let usable = max_cols.saturating_sub(indent.len()).max(10);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut in_code = false;
    let mut code_lang = String::new();

    for raw in source.split('\n') {
        let trimmed = raw.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            if !in_code {
                in_code = true;
                code_lang = rest.trim().to_string();
                let header = if code_lang.is_empty() {
                    format!("{indent}┌─ code")
                } else {
                    format!("{indent}┌─ {code_lang}")
                };
                lines.push(Line::from(Span::styled(
                    header,
                    Style::default().fg(TEXT_DIM),
                )));
            } else {
                in_code = false;
                code_lang.clear();
                lines.push(Line::from(Span::styled(
                    format!("{indent}└─"),
                    Style::default().fg(TEXT_DIM),
                )));
            }
            continue;
        }

        if in_code {
            lines.push(crate::tui::syntax::highlight_code_line(raw, &code_lang, indent));
            continue;
        }

        if trimmed.is_empty() {
            lines.push(Line::from(""));
            continue;
        }

        // Heading
        if let Some(h) = trimmed.strip_prefix("### ") {
            for w in wrap_text(h, usable) {
                lines.push(Line::from(vec![
                    Span::raw(indent.to_string()),
                    Span::styled(
                        w,
                        Style::default()
                            .fg(ACCENT_BRIGHT)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]));
            }
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("## ").or_else(|| trimmed.strip_prefix("# ")) {
            for w in wrap_text(h, usable) {
                lines.push(Line::from(vec![
                    Span::raw(indent.to_string()),
                    Span::styled(
                        w,
                        Style::default()
                            .fg(TEXT_PRIMARY)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]));
            }
            continue;
        }

        // Bullet item
        let (prefix, body) = if let Some(b) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            (format!("{indent}• "), b)
        } else {
            (indent.to_string(), raw)
        };

        let body_usable = usable.saturating_sub(prefix.len().saturating_sub(indent.len())).max(8);
        let wrapped = wrap_text(body, body_usable);
        for (idx, chunk) in wrapped.into_iter().enumerate() {
            let mut spans = Vec::new();
            if idx == 0 {
                spans.push(Span::styled(prefix.clone(), Style::default().fg(TEXT_MUTED)));
            } else {
                let cont = " ".repeat(prefix.chars().count());
                spans.push(Span::raw(cont));
            }
            spans.extend(parse_inline_spans(&chunk));
            lines.push(Line::from(spans));
        }
    }

    lines
}

fn parse_inline_spans(text: &str) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut buf = String::new();

    let flush = |b: &mut String, out: &mut Vec<Span<'static>>| {
        if !b.is_empty() {
            out.push(Span::styled(
                std::mem::take(b),
                Style::default().fg(TEXT_PRIMARY),
            ));
        }
    };

    while i < chars.len() {
        // Inline code `...` -> blue highlight (matches img5!)
        if chars[i] == '`' {
            if let Some(end) = chars[i + 1..].iter().position(|&c| c == '`') {
                flush(&mut buf, &mut spans);
                let code: String = chars[i + 1..i + 1 + end].iter().collect();
                spans.push(Span::styled(code, Style::default().fg(ACCENT_BLUE)));
                i += end + 2;
                continue;
            }
        }

        // Bold **...**
        if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '*' {
            if let Some(end) = chars[i + 2..]
                .windows(2)
                .position(|w| w[0] == '*' && w[1] == '*')
            {
                flush(&mut buf, &mut spans);
                let bold: String = chars[i + 2..i + 2 + end].iter().collect();
                spans.push(Span::styled(
                    bold,
                    Style::default()
                        .fg(TEXT_PRIMARY)
                        .add_modifier(Modifier::BOLD),
                ));
                i += end + 4;
                continue;
            }
        }

        // URLs https://... -> underlined
        if (chars[i] == 'h')
            && (chars[i..].starts_with(&['h', 't', 't', 'p', 's', ':', '/', '/'])
                || chars[i..].starts_with(&['h', 't', 't', 'p', ':', '/', '/']))
        {
            flush(&mut buf, &mut spans);
            let mut end = i;
            while end < chars.len() && !chars[end].is_whitespace() && chars[end] != ')' {
                end += 1;
            }
            let url: String = chars[i..end].iter().collect();
            spans.push(Span::styled(
                url,
                Style::default()
                    .fg(TEXT_PRIMARY)
                    .add_modifier(Modifier::UNDERLINED),
            ));
            i = end;
            continue;
        }

        buf.push(chars[i]);
        i += 1;
    }

    flush(&mut buf, &mut spans);
    spans
}

pub fn render_diff_lines(diff: &str, indent: &str, max_lines: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (idx, raw) in diff.lines().enumerate() {
        if idx >= max_lines {
            lines.push(Line::from(Span::styled(
                format!("{indent}… (+{} more diff lines)", diff.lines().count() - max_lines),
                Style::default().fg(TEXT_DIM),
            )));
            break;
        }
        let color = if raw.starts_with('+') {
            DIFF_ADD
        } else if raw.starts_with('-') {
            DIFF_DEL
        } else {
            TEXT_DIM
        };
        lines.push(Line::from(Span::styled(
            format!("{indent}{raw}"),
            Style::default().fg(color),
        )));
    }
    lines
}
