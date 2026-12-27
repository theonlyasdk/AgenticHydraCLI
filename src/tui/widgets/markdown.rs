use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::tui::theme::{
    ACCENT_BLUE, ACCENT_BRIGHT, BORDER_SUBTLE, DIFF_ADD, DIFF_DEL, TEXT_DIM, TEXT_MUTED,
    TEXT_PRIMARY,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColAlign {
    Left,
    Right,
    Center,
}

/// Fast markdown-to-Ratatui-lines renderer with code blocks, GFM tables,
/// horizontal rules, headings, bold/italic, inline code, links, lists, and blockquotes.
pub fn render_markdown(source: &str, max_cols: usize, indent: &str) -> Vec<Line<'static>> {
    let indent_w = UnicodeWidthStr::width(indent);
    let usable = max_cols.saturating_sub(indent_w).max(10);
    let raw_lines: Vec<&str> = source.split('\n').collect();
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut in_code = false;
    let mut code_lang = String::new();
    let mut i = 0usize;

    while i < raw_lines.len() {
        let raw = raw_lines[i];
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
            i += 1;
            continue;
        }

        if in_code {
            lines.push(crate::tui::syntax::highlight_code_line(raw, &code_lang, indent));
            i += 1;
            continue;
        }

        if trimmed.is_empty() {
            push_blank_if_needed(&mut lines);
            i += 1;
            continue;
        }

        // Horizontal rule: ---, ***, ___
        if is_horizontal_rule(trimmed) {
            lines.push(Line::from(Span::styled(
                format!("{indent}{}", "─".repeat(usable)),
                Style::default().fg(BORDER_SUBTLE),
            )));
            i += 1;
            continue;
        }

        // GFM pipe table: header row + delimiter row + 0+ body rows (streaming-safe)
        if i + 1 < raw_lines.len() && line_has_unescaped_pipe(trimmed) {
            if let Some(alignments) = parse_table_alignments(raw_lines[i + 1]) {
                let header_cells = split_table_row(trimmed);
                if header_cells.len() == alignments.len() && !header_cells.is_empty() {
                    let mut body_rows: Vec<Vec<String>> = Vec::new();
                    let mut scan = i + 2;
                    while scan < raw_lines.len() {
                        let candidate = raw_lines[scan].trim_start();
                        if candidate.is_empty()
                            || candidate.starts_with("```")
                            || candidate.starts_with('#')
                            || is_horizontal_rule(candidate)
                            || !line_has_unescaped_pipe(candidate)
                        {
                            break;
                        }
                        let mut row = split_table_row(candidate);
                        row.resize(alignments.len(), String::new());
                        body_rows.push(row);
                        scan += 1;
                    }
                    lines.extend(render_table(
                        &header_cells,
                        &alignments,
                        &body_rows,
                        usable,
                        indent,
                    ));
                    i = scan;
                    continue;
                }
            }
        }

        // Heading
        if let Some(h) = trimmed.strip_prefix("### ") {
            let styled = parse_inline_spans_with_base(
                h,
                Style::default()
                    .fg(ACCENT_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            );
            for row in wrap_styled_spans(styled, usable) {
                let mut spans = Vec::with_capacity(row.len() + 1);
                spans.push(Span::raw(indent.to_string()));
                spans.extend(row);
                lines.push(Line::from(spans));
            }
            i += 1;
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("## ").or_else(|| trimmed.strip_prefix("# ")) {
            let styled = parse_inline_spans_with_base(
                h,
                Style::default()
                    .fg(TEXT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            );
            for row in wrap_styled_spans(styled, usable) {
                let mut spans = Vec::with_capacity(row.len() + 1);
                spans.push(Span::raw(indent.to_string()));
                spans.extend(row);
                lines.push(Line::from(spans));
            }
            i += 1;
            continue;
        }

        // Blockquote
        if let Some(bq) = trimmed
            .strip_prefix("> ")
            .or_else(|| if trimmed == ">" { Some("") } else { None })
        {
            let prefix_w = 2usize;
            let body_usable = usable.saturating_sub(prefix_w).max(8);
            let styled = parse_inline_spans_with_base(bq, Style::default().fg(TEXT_MUTED));
            let wrapped = wrap_styled_spans(styled, body_usable);
            for row in wrapped {
                let mut spans = Vec::with_capacity(row.len() + 2);
                spans.push(Span::raw(indent.to_string()));
                spans.push(Span::styled("│ ", Style::default().fg(BORDER_SUBTLE)));
                spans.extend(row);
                lines.push(Line::from(spans));
            }
            i += 1;
            continue;
        }

        // Unordered bullet item or numbered list item
        let (prefix_text, body, is_list) = if let Some(b) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            ("• ".to_string(), b, true)
        } else if let Some((num_prefix, rest)) = strip_numbered_list_prefix(trimmed) {
            (num_prefix.to_string(), rest, true)
        } else {
            (String::new(), raw, false)
        };

        let prefix_w = UnicodeWidthStr::width(prefix_text.as_str());
        let body_usable = usable.saturating_sub(prefix_w).max(8);
        let styled = parse_inline_spans(body);
        let wrapped = wrap_styled_spans(styled, body_usable);
        for (idx, row) in wrapped.into_iter().enumerate() {
            let mut spans = Vec::with_capacity(row.len() + 2);
            if idx == 0 {
                if is_list {
                    spans.push(Span::styled(
                        format!("{indent}{prefix_text}"),
                        Style::default().fg(TEXT_MUTED),
                    ));
                } else {
                    spans.push(Span::raw(indent.to_string()));
                }
            } else {
                spans.push(Span::raw(format!("{indent}{}", " ".repeat(prefix_w))));
            }
            spans.extend(row);
            lines.push(Line::from(spans));
        }

        i += 1;
    }

    while lines
        .last()
        .map(|l| l.spans.iter().all(|s| s.content.is_empty()))
        .unwrap_or(false)
    {
        lines.pop();
    }

    lines
}

fn push_blank_if_needed(lines: &mut Vec<Line<'static>>) {
    let prev_blank = lines
        .last()
        .map(|l| l.spans.iter().all(|s| s.content.is_empty()))
        .unwrap_or(true);
    if !prev_blank {
        lines.push(Line::from(""));
    }
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let t = trimmed.trim_end();
    let mut marker: Option<char> = None;
    let mut count = 0usize;
    for ch in t.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if matches!(ch, '-' | '*' | '_') {
            match marker {
                None => marker = Some(ch),
                Some(m) if m == ch => {}
                _ => return false,
            }
            count += 1;
        } else {
            return false;
        }
    }
    count >= 3
}

fn strip_numbered_list_prefix(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    if idx == 0 || idx > 4 || idx + 1 >= bytes.len() {
        return None;
    }
    if bytes[idx] == b'.' && bytes[idx + 1] == b' ' {
        Some((&s[..idx + 2], &s[idx + 2..]))
    } else {
        None
    }
}

fn line_has_unescaped_pipe(s: &str) -> bool {
    let mut in_code = false;
    let mut escaped = false;
    for ch in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '`' {
            in_code = !in_code;
            continue;
        }
        if ch == '|' && !in_code {
            return true;
        }
    }
    false
}

fn split_table_row(line: &str) -> Vec<String> {
    let mut s = line.trim();
    if let Some(stripped) = s.strip_prefix('|') {
        s = stripped;
    }
    // Strip a single trailing pipe only if it is not escaped.
    if s.ends_with('|') {
        let trailing_backslashes = s[..s.len() - 1]
            .chars()
            .rev()
            .take_while(|&c| c == '\\')
            .count();
        if trailing_backslashes % 2 == 0 {
            s = &s[..s.len() - 1];
        }
    }

    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut in_code = false;
    let mut escaped = false;

    for ch in s.chars() {
        if escaped {
            if ch == '|' {
                cur.push('|');
            } else {
                cur.push('\\');
                cur.push(ch);
            }
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '`' {
            in_code = !in_code;
            cur.push(ch);
            continue;
        }
        if ch == '|' && !in_code {
            cells.push(cur.trim().to_string());
            cur.clear();
            continue;
        }
        cur.push(ch);
    }
    if escaped {
        cur.push('\\');
    }
    cells.push(cur.trim().to_string());
    cells
}

fn parse_table_alignments(delim_line: &str) -> Option<Vec<ColAlign>> {
    let trimmed = delim_line.trim();
    if !trimmed.contains('-') {
        return None;
    }
    if !trimmed.contains('|') {
        return None;
    }
    let cells = split_table_row(trimmed);
    if cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(cells.len());
    for cell in cells {
        let c = cell.trim();
        if c.is_empty() {
            return None;
        }
        let left = c.starts_with(':');
        let right = c.ends_with(':');
        let inner_start = usize::from(left);
        let inner_end = c.len().saturating_sub(usize::from(right));
        if inner_start >= inner_end {
            return None;
        }
        if !c[inner_start..inner_end].chars().all(|ch| ch == '-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => ColAlign::Center,
            (false, true) => ColAlign::Right,
            _ => ColAlign::Left,
        });
    }
    Some(aligns)
}

fn render_table(
    header_cells: &[String],
    alignments: &[ColAlign],
    body_rows: &[Vec<String>],
    usable: usize,
    indent: &str,
) -> Vec<Line<'static>> {
    let num_cols = alignments.len();
    if num_cols == 0 {
        return Vec::new();
    }

    let padded_sep = num_cols <= 1 || usable >= num_cols * 4 + (num_cols - 1) * 3;
    let sep_text = if padded_sep { " │ " } else { "│" };
    let rule_joint = if padded_sep { "─┼─" } else { "┼" };
    let sep_w = UnicodeWidthStr::width(sep_text);
    let content_budget = usable
        .saturating_sub(sep_w * num_cols.saturating_sub(1))
        .max(num_cols);

    let header_spans: Vec<Vec<Span<'static>>> = header_cells
        .iter()
        .map(|cell| parse_inline_spans(cell))
        .collect();
    let body_spans: Vec<Vec<Vec<Span<'static>>>> = body_rows
        .iter()
        .map(|row| row.iter().map(|cell| parse_inline_spans(cell)).collect())
        .collect();

    let mut natural = vec![1usize; num_cols];
    let mut min_w = vec![1usize; num_cols];

    for c in 0..num_cols {
        let hw = spans_width(&header_spans[c]);
        natural[c] = natural[c].max(hw);
        let max_word = longest_word_width(&header_spans[c]);
        min_w[c] = min_w[c].max(max_word.min(12));
    }
    for row in &body_spans {
        for c in 0..num_cols {
            let cw = spans_width(&row[c]);
            natural[c] = natural[c].max(cw);
            let max_word = longest_word_width(&row[c]);
            min_w[c] = min_w[c].max(max_word.min(10));
        }
    }
    for c in 0..num_cols {
        min_w[c] = min_w[c].min(natural[c]).max(1);
    }

    let col_widths = compute_table_widths(&natural, &min_w, content_budget);
    let mut out: Vec<Line<'static>> = Vec::new();

    // Header row (clean borderless outer edges, subtle vertical dividers like agy)
    out.extend(render_table_row(
        &header_spans,
        &col_widths,
        alignments,
        sep_text,
        indent,
    ));

    // Header separator rule
    let mut rule = String::from(indent);
    for (c, &w) in col_widths.iter().enumerate() {
        if c > 0 {
            rule.push_str(rule_joint);
        }
        rule.push_str(&"─".repeat(w));
    }
    out.push(Line::from(Span::styled(
        rule,
        Style::default().fg(BORDER_SUBTLE),
    )));

    // Data rows
    for row in &body_spans {
        out.extend(render_table_row(row, &col_widths, alignments, sep_text, indent));
    }

    out
}

fn compute_table_widths(natural: &[usize], min_w: &[usize], budget: usize) -> Vec<usize> {
    let n = natural.len();
    let mut widths = natural.to_vec();
    let nat_sum: usize = natural.iter().sum();

    if nat_sum <= budget {
        // Stretch comfortably across available width (like agy), while avoiding
        // absurd whitespace on tiny 2-word tables.
        let extra_avail = budget - nat_sum;
        let max_extra = (nat_sum / 2).max(24).min(extra_avail);
        if max_extra > 0 && nat_sum > 0 && n > 1 {
            let mut assigned = 0usize;
            for c in 0..n {
                let add = (max_extra * natural[c]) / nat_sum;
                widths[c] += add;
                assigned += add;
            }
            let mut rem = max_extra - assigned;
            let mut order: Vec<usize> = (0..n).collect();
            order.sort_by(|&a, &b| natural[b].cmp(&natural[a]));
            let mut idx = 0usize;
            while rem > 0 {
                let c = order[idx % n];
                widths[c] += 1;
                rem -= 1;
                idx += 1;
            }
        }
        return widths;
    }

    // Water-fill shrink: trim the widest columns first so narrow columns like
    // Priority / Effort stay crisp on a single line.
    let mut total = nat_sum;
    while total > budget {
        let best_above_min = (0..n)
            .filter(|&c| widths[c] > min_w[c])
            .max_by_key(|&c| widths[c]);
        let target = best_above_min.or_else(|| {
            (0..n)
                .filter(|&c| widths[c] > 1)
                .max_by_key(|&c| widths[c])
        });
        let Some(c) = target else {
            break;
        };
        widths[c] -= 1;
        total -= 1;
    }
    widths
}

fn render_table_row(
    cells: &[Vec<Span<'static>>],
    widths: &[usize],
    alignments: &[ColAlign],
    sep_text: &str,
    indent: &str,
) -> Vec<Line<'static>> {
    let wrapped_cells: Vec<Vec<Vec<Span<'static>>>> = cells
        .iter()
        .enumerate()
        .map(|(c, cell_spans)| wrap_styled_spans(cell_spans.clone(), widths[c]))
        .collect();
    let row_height = wrapped_cells.iter().map(|c| c.len()).max().unwrap_or(1);
    let mut lines = Vec::with_capacity(row_height);

    for line_idx in 0..row_height {
        let mut spans: Vec<Span<'static>> = Vec::new();
        spans.push(Span::raw(indent.to_string()));
        for c in 0..widths.len() {
            if c > 0 {
                spans.push(Span::styled(
                    sep_text.to_string(),
                    Style::default().fg(BORDER_SUBTLE),
                ));
            }
            let cell_line = wrapped_cells[c].get(line_idx);
            let content_w = cell_line.map(|l| spans_width(l)).unwrap_or(0);
            let pad = widths[c].saturating_sub(content_w);
            let (pad_left, pad_right) = match alignments[c] {
                ColAlign::Left => (0, pad),
                ColAlign::Right => (pad, 0),
                ColAlign::Center => (pad / 2, pad - pad / 2),
            };
            if pad_left > 0 {
                spans.push(Span::raw(" ".repeat(pad_left)));
            }
            if let Some(cl) = cell_line {
                spans.extend(cl.iter().cloned());
            }
            if pad_right > 0 {
                spans.push(Span::raw(" ".repeat(pad_right)));
            }
        }
        lines.push(Line::from(spans));
    }

    lines
}

fn spans_width(spans: &[Span<'static>]) -> usize {
    spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum()
}

fn longest_word_width(spans: &[Span<'static>]) -> usize {
    let mut max_w = 0usize;
    let mut cur_w = 0usize;
    for span in spans {
        for ch in span.content.chars() {
            if ch.is_whitespace() {
                max_w = max_w.max(cur_w);
                cur_w = 0;
            } else {
                cur_w += ch.width().unwrap_or(0);
            }
        }
    }
    max_w.max(cur_w)
}

fn parse_inline_spans(text: &str) -> Vec<Span<'static>> {
    parse_inline_spans_with_base(text, Style::default().fg(TEXT_PRIMARY))
}

fn parse_inline_spans_with_base(text: &str, base: Style) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut buf = String::new();

    let flush = |b: &mut String, out: &mut Vec<Span<'static>>| {
        if !b.is_empty() {
            out.push(Span::styled(std::mem::take(b), base));
        }
    };

    while i < chars.len() {
        // Inline code `...` -> blue highlight
        if chars[i] == '`' {
            if let Some(end) = chars[i + 1..].iter().position(|&c| c == '`') {
                flush(&mut buf, &mut spans);
                let code: String = chars[i + 1..i + 1 + end].iter().collect();
                let mut code_style = base.fg(ACCENT_BLUE);
                if base.add_modifier.contains(Modifier::BOLD) {
                    code_style = code_style.add_modifier(Modifier::BOLD);
                }
                spans.push(Span::styled(code, code_style));
                i += end + 2;
                continue;
            }
        }

        // Bold+Italic ***...***
        if chars[i] == '*'
            && i + 2 < chars.len()
            && chars[i + 1] == '*'
            && chars[i + 2] == '*'
            && !chars
                .get(i + 3)
                .map(|c| c.is_whitespace())
                .unwrap_or(true)
        {
            if let Some(end) = chars[i + 3..]
                .windows(3)
                .position(|w| w[0] == '*' && w[1] == '*' && w[2] == '*')
            {
                if end > 0 && !chars[i + 3 + end - 1].is_whitespace() {
                    flush(&mut buf, &mut spans);
                    let inner: String = chars[i + 3..i + 3 + end].iter().collect();
                    let style = base.add_modifier(Modifier::BOLD | Modifier::ITALIC);
                    spans.extend(parse_inline_spans_with_base(&inner, style));
                    i += end + 6;
                    continue;
                }
            }
        }

        // Bold **...**
        if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '*' {
            if let Some(end) = chars[i + 2..]
                .windows(2)
                .position(|w| w[0] == '*' && w[1] == '*')
            {
                if end > 0
                    && !chars[i + 2].is_whitespace()
                    && !chars[i + 2 + end - 1].is_whitespace()
                {
                    flush(&mut buf, &mut spans);
                    let inner: String = chars[i + 2..i + 2 + end].iter().collect();
                    spans.extend(parse_inline_spans_with_base(
                        &inner,
                        base.add_modifier(Modifier::BOLD),
                    ));
                    i += end + 4;
                    continue;
                }
            }
        }

        // Italic *...* (require non-space inside delimiters)
        if chars[i] == '*'
            && i + 1 < chars.len()
            && !chars[i + 1].is_whitespace()
            && chars[i + 1] != '*'
        {
            if let Some(end) = chars[i + 1..].iter().position(|&c| c == '*') {
                if end > 0 && !chars[i + 1 + end - 1].is_whitespace() {
                    flush(&mut buf, &mut spans);
                    let inner: String = chars[i + 1..i + 1 + end].iter().collect();
                    spans.extend(parse_inline_spans_with_base(
                        &inner,
                        base.add_modifier(Modifier::ITALIC),
                    ));
                    i += end + 2;
                    continue;
                }
            }
        }

        // Markdown link [label](url)
        if chars[i] == '[' {
            if let Some(close_bracket) = chars[i + 1..].iter().position(|&c| c == ']') {
                let after = i + 1 + close_bracket + 1;
                if chars.get(after) == Some(&'(') {
                    if let Some(close_paren) = chars[after + 1..].iter().position(|&c| c == ')') {
                        let label: String = chars[i + 1..i + 1 + close_bracket].iter().collect();
                        if !label.is_empty() {
                            flush(&mut buf, &mut spans);
                            spans.push(Span::styled(
                                label,
                                base.fg(ACCENT_BLUE).add_modifier(Modifier::UNDERLINED),
                            ));
                            i = after + 1 + close_paren + 1;
                            continue;
                        }
                    }
                }
            }
        }

        // Bare URLs https://... / http://... -> underlined
        if chars[i] == 'h'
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
                base.add_modifier(Modifier::UNDERLINED),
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

/// Wraps already-styled spans to `max_cols` using unicode display width,
/// preserving styles across line breaks.
fn wrap_styled_spans(spans: Vec<Span<'static>>, max_cols: usize) -> Vec<Vec<Span<'static>>> {
    let limit = max_cols.max(1);
    let mut styled_chars: Vec<(char, Style)> = Vec::new();
    for span in spans {
        for ch in span.content.chars() {
            styled_chars.push((ch, span.style));
        }
    }

    if styled_chars.is_empty() {
        return vec![Vec::new()];
    }

    // Group into alternating whitespace and non-whitespace tokens.
    let mut tokens: Vec<(bool, Vec<(char, Style)>)> = Vec::new();
    for (ch, style) in styled_chars {
        let is_ws = ch.is_whitespace();
        if let Some((last_ws, last_chars)) = tokens.last_mut() {
            if *last_ws == is_ws {
                last_chars.push((ch, style));
                continue;
            }
        }
        tokens.push((is_ws, vec![(ch, style)]));
    }

    let mut out_lines: Vec<Vec<(char, Style)>> = Vec::new();
    let mut cur_line: Vec<(char, Style)> = Vec::new();
    let mut cur_w = 0usize;
    let mut pending_ws: Vec<(char, Style)> = Vec::new();

    for (is_ws, tok) in tokens {
        if is_ws {
            if !cur_line.is_empty() {
                pending_ws.extend(tok);
            }
            continue;
        }

        let tok_w: usize = tok.iter().map(|(c, _)| c.width().unwrap_or(0)).sum();
        let ws_w: usize = pending_ws
            .iter()
            .map(|(c, _)| c.width().unwrap_or(0))
            .sum();

        if cur_line.is_empty() {
            if tok_w <= limit {
                cur_line.extend(tok);
                cur_w = tok_w;
            } else {
                push_hard_wrapped(&tok, limit, &mut out_lines, &mut cur_line, &mut cur_w);
            }
        } else if cur_w + ws_w + tok_w <= limit {
            cur_line.extend(std::mem::take(&mut pending_ws));
            cur_line.extend(tok);
            cur_w += ws_w + tok_w;
        } else {
            pending_ws.clear();
            out_lines.push(std::mem::take(&mut cur_line));
            cur_w = 0;
            if tok_w <= limit {
                cur_line.extend(tok);
                cur_w = tok_w;
            } else {
                push_hard_wrapped(&tok, limit, &mut out_lines, &mut cur_line, &mut cur_w);
            }
        }
    }

    if !cur_line.is_empty() || out_lines.is_empty() {
        out_lines.push(cur_line);
    }

    out_lines.into_iter().map(compress_styled_chars).collect()
}

fn push_hard_wrapped(
    tok: &[(char, Style)],
    limit: usize,
    out_lines: &mut Vec<Vec<(char, Style)>>,
    cur_line: &mut Vec<(char, Style)>,
    cur_w: &mut usize,
) {
    for &(ch, style) in tok {
        let cw = ch.width().unwrap_or(0);
        if *cur_w + cw > limit && !cur_line.is_empty() {
            out_lines.push(std::mem::take(cur_line));
            *cur_w = 0;
        }
        cur_line.push((ch, style));
        *cur_w += cw;
    }
}

fn compress_styled_chars(chars: Vec<(char, Style)>) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut buf = String::new();
    let mut cur_style: Option<Style> = None;

    for (ch, style) in chars {
        match cur_style {
            Some(s) if s == style => buf.push(ch),
            Some(s) => {
                spans.push(Span::styled(std::mem::take(&mut buf), s));
                buf.push(ch);
                cur_style = Some(style);
            }
            None => {
                buf.push(ch);
                cur_style = Some(style);
            }
        }
    }
    if let Some(s) = cur_style {
        if !buf.is_empty() {
            spans.push(Span::styled(buf, s));
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn renders_gfm_table_with_clean_borders_and_alignment() {
        let md = "\
| Project | Space freed |
|:--------|------------:|
| C:\\VoxTether | 7.6 GiB |
| C:\\Hydra | 1.7 GiB |";
        let lines = render_markdown(md, 60, "  ");
        assert_eq!(lines.len(), 4);
        let texts: Vec<String> = lines.iter().map(line_text).collect();

        // No raw markdown pipes or leading/trailing outer borders.
        assert!(!texts[0].contains('|'));
        assert!(texts[0].starts_with("  Project"));
        assert!(texts[0].contains(" │ "));
        assert!(texts[0].trim_end().ends_with("Space freed"));

        // Header divider uses continuous box drawing.
        assert!(texts[1].contains("─┼─"));
        assert!(!texts[1].contains('-'));

        // Right-aligned values end at the same column as the header.
        assert_eq!(
            UnicodeWidthStr::width(texts[0].as_str()),
            UnicodeWidthStr::width(texts[2].as_str())
        );
        assert_eq!(
            UnicodeWidthStr::width(texts[2].as_str()),
            UnicodeWidthStr::width(texts[3].as_str())
        );
        assert!(texts[2].trim_end().ends_with("7.6 GiB"));
        assert!(texts[3].trim_end().ends_with("1.7 GiB"));
    }

    #[test]
    fn wraps_wide_table_cells_and_preserves_inline_styles() {
        let md = "\
| Priority | Action | Effort | Why |
|----------|--------|--------|-----|
| 1 | **Contact form** with Formspree/Netlify Forms | 5 min | Capture leads |
| 2 | **Dark mode** (`prefers-color-scheme`) | 10 min | Modern UX |";
        let lines = render_markdown(md, 62, "  ");
        let texts: Vec<String> = lines.iter().map(line_text).collect();

        // Header + rule + wrapped rows, all without raw pipes or raw ** / `.
        for t in &texts {
            assert!(!t.contains('|'), "unexpected raw pipe in: {t}");
            assert!(!t.contains("**"), "unexpected raw bold marker in: {t}");
            assert!(!t.contains('`'), "unexpected raw backtick in: {t}");
            assert!(
                UnicodeWidthStr::width(t.as_str()) <= 62,
                "row exceeded max_cols: {} ({t})",
                UnicodeWidthStr::width(t.as_str())
            );
        }

        // Inline code inside table cell keeps ACCENT_BLUE styling.
        let has_blue_code = lines.iter().any(|l| {
            l.spans
                .iter()
                .any(|s| s.content.contains("prefers-color-scheme") && s.style.fg == Some(ACCENT_BLUE))
        });
        assert!(has_blue_code, "expected blue inline code inside table cell");
    }

    #[test]
    fn renders_horizontal_rules_and_keeps_underscores_in_identifiers() {
        let md = "\
- Split into `_header.html`, `_footer.html` and _foo_bar_baz_

---

1. First item that wraps cleanly onto the next line when narrow
2. Second item";
        let lines = render_markdown(md, 44, "  ");
        let texts: Vec<String> = lines.iter().map(line_text).collect();

        assert!(texts.iter().any(|t| t.contains("_foo_bar_baz_")));
        assert!(texts.iter().any(|t| t.starts_with("  ────") && !t.contains("---")));
        assert!(texts.iter().any(|t| t.starts_with("  1. First")));
    }

    #[test]
    fn keeps_bold_style_across_line_wraps() {
        let md = "**This is a long bold phrase that definitely wraps onto two lines**";
        let lines = render_markdown(md, 28, "  ");
        assert!(lines.len() >= 2);
        for l in &lines {
            let bold_spans = l
                .spans
                .iter()
                .filter(|s| !s.content.trim().is_empty())
                .all(|s| s.style.add_modifier.contains(Modifier::BOLD));
            assert!(bold_spans, "expected bold preserved across wrap: {:?}", l);
            assert!(!line_text(l).contains("**"));
        }
    }

    #[test]
    fn ignores_pipes_inside_inline_code_when_splitting_table_cells() {
        let row = split_table_row("| `a | b` | val\\|ue |");
        assert_eq!(row, vec!["`a | b`", "val|ue"]);
    }
}
