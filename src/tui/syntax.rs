use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::tui::theme::{
    ACCENT_BLUE, ACCENT_BRIGHT, ACCENT_PURPLE, STATUS_OK, STATUS_WARN, TEXT_DIM, TEXT_PRIMARY,
    TOOL_NAME,
};

const KW_COLOR: Color = ACCENT_PURPLE;
const STR_COLOR: Color = STATUS_OK;
const NUM_COLOR: Color = STATUS_WARN;
const TYPE_COLOR: Color = TOOL_NAME;
const COMMENT_COLOR: Color = TEXT_DIM;
const IDENT_FN_COLOR: Color = ACCENT_BLUE;

/// Fast, zero-dependency syntax highlighter for fenced code blocks.
pub fn highlight_code_line(raw: &str, lang: &str, indent: &str) -> Line<'static> {
    let l = lang.trim().to_lowercase();
    let mut spans = vec![Span::styled(
        format!("{indent}│ "),
        Style::default().fg(TEXT_DIM),
    )];

    if l == "diff" || l == "patch" {
        let color = if raw.starts_with('+') {
            STATUS_OK
        } else if raw.starts_with('-') {
            Color::Rgb(248, 113, 113)
        } else if raw.starts_with("@@") {
            ACCENT_BRIGHT
        } else {
            TEXT_PRIMARY
        };
        spans.push(Span::styled(raw.to_string(), Style::default().fg(color)));
        return Line::from(spans);
    }

    let keywords: &[&str] = match l.as_str() {
        "rs" | "rust" => &[
            "fn", "let", "mut", "pub", "struct", "enum", "impl", "trait", "for", "while", "loop",
            "if", "else", "match", "return", "use", "mod", "crate", "async", "await", "where",
            "const", "static", "ref", "move", "self", "Self", "true", "false", "in", "as", "type",
        ],
        "py" | "python" => &[
            "def", "class", "import", "from", "return", "if", "elif", "else", "for", "while",
            "with", "as", "try", "except", "finally", "async", "await", "True", "False", "None",
            "and", "or", "not", "in", "lambda", "pass", "yield",
        ],
        "js" | "ts" | "jsx" | "tsx" | "javascript" | "typescript" => &[
            "function", "const", "let", "var", "return", "if", "else", "for", "while", "import",
            "export", "from", "class", "async", "await", "new", "try", "catch", "true", "false",
            "null", "undefined", "interface", "type", "extends",
        ],
        "ps1" | "powershell" | "pwsh" => &[
            "function", "param", "if", "else", "elseif", "foreach", "for", "while", "return",
            "try", "catch", "finally", "true", "false", "null", "in", "and", "or",
        ],
        "json" | "toml" => &["true", "false", "null"],
        _ => &[],
    };

    if keywords.is_empty() && l != "html" && l != "xml" {
        spans.push(Span::styled(
            raw.to_string(),
            Style::default().fg(ACCENT_BRIGHT),
        ));
        return Line::from(spans);
    }

    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;

    let hash_comment = matches!(l.as_str(), "py" | "python" | "toml" | "ps1" | "powershell" | "pwsh");
    let slash_comment = matches!(
        l.as_str(),
        "rs" | "rust" | "js" | "ts" | "jsx" | "tsx" | "javascript" | "typescript"
    );

    while i < chars.len() {
        let ch = chars[i];

        // Line comments
        if (slash_comment && ch == '/' && i + 1 < chars.len() && chars[i + 1] == '/')
            || (hash_comment && ch == '#')
        {
            let rest: String = chars[i..].iter().collect();
            spans.push(Span::styled(
                rest,
                Style::default()
                    .fg(COMMENT_COLOR)
                    .add_modifier(Modifier::ITALIC),
            ));
            break;
        }

        // Strings "..." or '...'
        if ch == '"' || ch == '\'' {
            let quote = ch;
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            spans.push(Span::styled(s, Style::default().fg(STR_COLOR)));
            continue;
        }

        // Numbers
        if ch.is_ascii_digit() {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_')
            {
                i += 1;
            }
            let num: String = chars[start..i].iter().collect();
            spans.push(Span::styled(num, Style::default().fg(NUM_COLOR)));
            continue;
        }

        // HTML tags
        if (l == "html" || l == "xml") && ch == '<' {
            let start = i;
            i += 1;
            while i < chars.len() && chars[i] != '>' && !chars[i].is_whitespace() {
                i += 1;
            }
            let tag: String = chars[start..i].iter().collect();
            spans.push(Span::styled(tag, Style::default().fg(KW_COLOR)));
            continue;
        }

        // Identifiers / keywords / types / function calls
        if ch.is_ascii_alphabetic() || ch == '_' || ch == '$' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '!') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let next_is_paren = chars.get(i) == Some(&'(');
            let style = if keywords.contains(&word.as_str()) {
                Style::default().fg(KW_COLOR).add_modifier(Modifier::BOLD)
            } else if word.ends_with('!') || next_is_paren {
                Style::default().fg(IDENT_FN_COLOR)
            } else if word.starts_with(|c: char| c.is_ascii_uppercase()) {
                Style::default().fg(TYPE_COLOR)
            } else {
                Style::default().fg(TEXT_PRIMARY)
            };
            spans.push(Span::styled(word, style));
            continue;
        }

        spans.push(Span::styled(ch.to_string(), Style::default().fg(TEXT_PRIMARY)));
        i += 1;
    }

    Line::from(spans)
}
