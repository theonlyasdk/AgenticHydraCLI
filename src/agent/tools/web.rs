use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use serde_json::Value;

use crate::agent::llm::{format_http_error, format_reqwest_error};
use crate::agent::tools::ToolExecutionOutput;

const MAX_FETCH_BYTES: usize = 256 * 1024;
const MAX_RETURN_CHARS: usize = 32_000;

fn build_web_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .user_agent("Mozilla/5.0 (compatible; AgenticHydraCLI/0.2.0)")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub async fn web_fetch(args: &Value) -> ToolExecutionOutput {
    let Some(raw_url) = args.get("url").and_then(|v| v.as_str()).map(str::trim) else {
        return ToolExecutionOutput::err("Missing required argument: url");
    };
    if !raw_url.starts_with("http://") && !raw_url.starts_with("https://") {
        return ToolExecutionOutput::err("URL must start with http:// or https://");
    }

    let client = build_web_client();
    let resp = match client.get(raw_url).send().await {
        Ok(r) => r,
        Err(e) => {
            return ToolExecutionOutput::err(format_reqwest_error(
                &e,
                &format!("fetching {raw_url}"),
                None,
            ));
        }
    };

    let status = resp.status();
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();

    if !status.is_success() {
        return ToolExecutionOutput::err(format_http_error(
            status,
            &format!("fetching {raw_url}"),
            None,
        ));
    }

    let bytes = match resp.bytes().await {
        Ok(b) => b,
        Err(e) => {
            return ToolExecutionOutput::err(format_reqwest_error(
                &e,
                &format!("reading response body from {raw_url}"),
                None,
            ));
        }
    };
    let clipped = if bytes.len() > MAX_FETCH_BYTES {
        &bytes[..MAX_FETCH_BYTES]
    } else {
        &bytes[..]
    };
    let raw_text = String::from_utf8_lossy(clipped).to_string();

    let formatted = if content_type.contains("html") || raw_text.contains("<html") || raw_text.contains("<body") {
        html_to_text(&raw_text)
    } else {
        raw_text
    };

    let truncated = if formatted.len() > MAX_RETURN_CHARS {
        let end = formatted.floor_char_boundary(MAX_RETURN_CHARS);
        format!("{}\n\n... [truncated at {MAX_RETURN_CHARS} chars]", &formatted[..end])
    } else {
        formatted
    };

    if truncated.trim().is_empty() {
        ToolExecutionOutput::ok(format!("Fetched {raw_url} (empty readable text)"))
    } else {
        ToolExecutionOutput::ok(format!("URL: {raw_url}\n\n{truncated}"))
    }
}

pub async fn web_search(args: &Value) -> ToolExecutionOutput {
    let Some(query) = args.get("query").and_then(|v| v.as_str()).map(str::trim) else {
        return ToolExecutionOutput::err("Missing required argument: query");
    };
    if query.is_empty() {
        return ToolExecutionOutput::err("query must not be empty");
    }
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(5)
        .clamp(1, 10) as usize;

    let client = build_web_client();
    let encoded = url_encode(query);
    let url = format!("https://html.duckduckgo.com/html/?q={encoded}");
    let resp = match client.get(&url).send().await {
        Ok(r) => r,
        Err(e) => {
            return ToolExecutionOutput::err(format_reqwest_error(
                &e,
                &format!("searching the web for \"{query}\""),
                None,
            ));
        }
    };
    if !resp.status().is_success() {
        return ToolExecutionOutput::err(format_http_error(
            resp.status(),
            &format!("searching for \"{query}\""),
            None,
        ));
    }
    let body = match resp.text().await {
        Ok(t) => t,
        Err(e) => {
            return ToolExecutionOutput::err(format_reqwest_error(
                &e,
                "reading search response",
                None,
            ));
        }
    };

    let results = parse_ddg_results(&body, max_results);
    if results.is_empty() {
        return ToolExecutionOutput::ok(format!("No search results parsed for \"{query}\"."));
    }

    let mut out = format!("Search results for \"{query}\":\n\n");
    for (idx, (title, href, snippet)) in results.iter().enumerate() {
        out.push_str(&format!("{}. {}\n   {}\n", idx + 1, title, href));
        if !snippet.is_empty() {
            out.push_str(&format!("   {}\n", snippet));
        }
        out.push('\n');
    }
    ToolExecutionOutput::ok(out.trim_end().to_string())
}

pub fn html_to_text(html: &str) -> String {
    static STRIP_BLOCKS: OnceLock<Regex> = OnceLock::new();
    static BLOCK_TAGS: OnceLock<Regex> = OnceLock::new();
    static ALL_TAGS: OnceLock<Regex> = OnceLock::new();
    static MULTI_WS: OnceLock<Regex> = OnceLock::new();

    let strip_blocks = STRIP_BLOCKS.get_or_init(|| {
        Regex::new(r"(?is)<(?:script|style|noscript|svg|head)\b[^>]*>.*?</(?:script|style|noscript|svg|head)>").unwrap()
    });
    let block_tags = BLOCK_TAGS.get_or_init(|| {
        Regex::new(r"(?i)</?(?:p|div|br|li|tr|h[1-6]|section|article|header|footer|pre|blockquote)\b[^>]*>").unwrap()
    });
    let all_tags = ALL_TAGS.get_or_init(|| Regex::new(r"(?s)<[^>]+>").unwrap());
    let multi_ws = MULTI_WS.get_or_init(|| Regex::new(r"[ \t]+").unwrap());

    let no_blocks = strip_blocks.replace_all(html, " ");
    let with_newlines = block_tags.replace_all(&no_blocks, "\n");
    let stripped = all_tags.replace_all(&with_newlines, "");
    let decoded = decode_entities(&stripped);

    let mut lines = Vec::new();
    let mut prev_blank = true;
    for raw_line in decoded.lines() {
        let collapsed = multi_ws.replace_all(raw_line.trim(), " ").trim().to_string();
        if collapsed.is_empty() {
            if !prev_blank {
                lines.push(String::new());
                prev_blank = true;
            }
        } else {
            lines.push(collapsed);
            prev_blank = false;
        }
    }
    lines.join("\n").trim().to_string()
}

fn parse_ddg_results(html: &str, max_results: usize) -> Vec<(String, String, String)> {
    static LINK_RE: OnceLock<Regex> = OnceLock::new();
    static SNIPPET_RE: OnceLock<Regex> = OnceLock::new();
    static TAG_RE: OnceLock<Regex> = OnceLock::new();

    let link_re = LINK_RE.get_or_init(|| {
        Regex::new(r#"(?is)<a[^>]*class="[^"]*result__a[^"]*"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap()
    });
    let snippet_re = SNIPPET_RE.get_or_init(|| {
        Regex::new(r#"(?is)class="[^"]*result__snippet[^"]*"[^>]*>(.*?)</(?:a|div|span)>"#).unwrap()
    });
    let tag_re = TAG_RE.get_or_init(|| Regex::new(r"(?s)<[^>]+>").unwrap());

    let snippets: Vec<String> = snippet_re
        .captures_iter(html)
        .map(|c| {
            let s = tag_re.replace_all(&c[1], "");
            decode_entities(&s).split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .collect();

    let mut out = Vec::new();
    for (idx, cap) in link_re.captures_iter(html).take(max_results).enumerate() {
        let href = unwrap_ddg_redirect(&decode_entities(&cap[1]));
        let title_raw = tag_re.replace_all(&cap[2], "");
        let title = decode_entities(&title_raw)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let snippet = snippets.get(idx).cloned().unwrap_or_default();
        if !title.is_empty() && !href.is_empty() {
            out.push((title, href, snippet));
        }
    }
    out
}

fn unwrap_ddg_redirect(raw: &str) -> String {
    if let Some(pos) = raw.find("uddg=") {
        let tail = &raw[pos + 5..];
        let encoded = tail.split('&').next().unwrap_or(tail);
        return url_decode(encoded);
    }
    raw.to_string()
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&nbsp;", " ")
}

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn url_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_html_to_clean_text() {
        let html = "<html><head><title>X</title><style>body{}</style></head><body><h1>Hello</h1><script>alert(1)</script><p>World &amp; Rust</p></body></html>";
        let txt = html_to_text(html);
        assert!(txt.contains("Hello"));
        assert!(txt.contains("World & Rust"));
        assert!(!txt.contains("alert(1)"));
        assert!(!txt.contains("<h1>"));
    }

    #[test]
    fn unwraps_ddg_redirect_url() {
        let raw = "//duckduckgo.com/l/?uddg=https%3A%2F%2Frust-lang.org%2F&rut=abc";
        assert_eq!(unwrap_ddg_redirect(raw), "https://rust-lang.org/");
    }
}
