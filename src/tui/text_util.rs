use std::time::Duration;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub fn truncate_middle(s: &str, max_cols: usize) -> String {
    if max_cols < 5 {
        return truncate_end(s, max_cols);
    }
    let width = UnicodeWidthStr::width(s);
    if width <= max_cols {
        return s.to_string();
    }

    let chars: Vec<char> = s.chars().collect();
    let keep = max_cols.saturating_sub(1); // room for '…'
    let head_target = (keep as f32 * 0.42).round() as usize;
    let tail_target = keep.saturating_sub(head_target);

    let mut head = String::new();
    let mut head_w = 0;
    for ch in &chars {
        let cw = ch.width().unwrap_or(0);
        if head_w + cw > head_target {
            break;
        }
        head.push(*ch);
        head_w += cw;
    }

    let mut tail_rev = Vec::new();
    let mut tail_w = 0;
    for ch in chars.iter().rev() {
        let cw = ch.width().unwrap_or(0);
        if tail_w + cw > tail_target {
            break;
        }
        tail_rev.push(*ch);
        tail_w += cw;
    }
    tail_rev.reverse();
    let tail: String = tail_rev.into_iter().collect();

    format!("{head}…{tail}")
}

pub fn truncate_end(s: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(s) <= max_cols {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    let limit = max_cols.saturating_sub(1);
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if w + cw > limit {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

pub fn single_line_preview(s: &str, max_cols: usize) -> String {
    let mut collapsed = String::with_capacity(s.len().min(max_cols * 2));
    let mut last_ws = false;
    for ch in s.trim().chars() {
        if ch.is_whitespace() {
            if !last_ws {
                collapsed.push(' ');
                last_ws = true;
            }
        } else {
            collapsed.push(ch);
            last_ws = false;
        }
    }
    truncate_end(&collapsed, max_cols)
}

pub fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}m", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn format_duration(d: Duration) -> String {
    let secs = d.as_secs_f64();
    if secs < 1.0 {
        format!("{:.1}s", secs)
    } else if secs < 60.0 {
        format!("{:.0}s", secs.round())
    } else {
        let total = d.as_secs();
        format!("{}m {}s", total / 60, total % 60)
    }
}

/// Word-wraps plain text into lines that fit within `max_cols`.
pub fn wrap_text(text: &str, max_cols: usize) -> Vec<String> {
    if max_cols < 4 {
        return text.lines().map(|l| l.to_string()).collect();
    }
    let mut out = Vec::new();
    for para in text.split('\n') {
        if para.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut line = String::new();
        let mut line_w = 0usize;
        for word in para.split(' ') {
            let ww = UnicodeWidthStr::width(word);
            if line.is_empty() {
                if ww <= max_cols {
                    line.push_str(word);
                    line_w = ww;
                } else {
                    // Hard-break long unbreakable token
                    let mut chunk = String::new();
                    let mut cw_sum = 0;
                    for ch in word.chars() {
                        let cw = ch.width().unwrap_or(0);
                        if cw_sum + cw > max_cols && !chunk.is_empty() {
                            out.push(std::mem::take(&mut chunk));
                            cw_sum = 0;
                        }
                        chunk.push(ch);
                        cw_sum += cw;
                    }
                    line = chunk;
                    line_w = cw_sum;
                }
            } else if line_w + 1 + ww <= max_cols {
                line.push(' ');
                line.push_str(word);
                line_w += 1 + ww;
            } else {
                out.push(std::mem::take(&mut line));
                if ww <= max_cols {
                    line.push_str(word);
                    line_w = ww;
                } else {
                    let mut chunk = String::new();
                    let mut cw_sum = 0;
                    for ch in word.chars() {
                        let cw = ch.width().unwrap_or(0);
                        if cw_sum + cw > max_cols && !chunk.is_empty() {
                            out.push(std::mem::take(&mut chunk));
                            cw_sum = 0;
                        }
                        chunk.push(ch);
                        cw_sum += cw;
                    }
                    line = chunk;
                    line_w = cw_sum;
                }
            }
        }
        out.push(line);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn middle_truncation_preserves_head_and_tail() {
        let p = r"C:\Users\User\Documents\GitHub\AgenticHydraCLI\src\tui\widgets\composer.rs";
        let t = truncate_middle(p, 36);
        assert!(UnicodeWidthStr::width(t.as_str()) <= 36);
        assert!(t.contains('…'));
        assert!(t.ends_with("composer.rs"));
    }

    #[test]
    fn token_formatter_matches_agy() {
        assert_eq!(format_tokens(688), "688");
        assert_eq!(format_tokens(462_800), "462.8k");
    }
}
