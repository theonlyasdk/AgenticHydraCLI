use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::agent::message::{TranscriptItem, TranscriptKind};

pub fn export_session(
    cwd: &Path,
    session_id: &str,
    model: &str,
    items: &[TranscriptItem],
    format: &str,
) -> Result<PathBuf> {
    let fmt = format.trim().to_lowercase();
    let (ext, content) = match fmt.as_str() {
        "html" | "htm" => ("html", render_html(session_id, model, items)),
        "json" => ("json", render_json(session_id, model, items)),
        _ => ("md", render_markdown(session_id, model, items)),
    };
    let path = cwd.join(format!("hydra-export-{session_id}.{ext}"));
    std::fs::write(&path, content)?;
    Ok(path)
}

fn render_markdown(session_id: &str, model: &str, items: &[TranscriptItem]) -> String {
    let mut out = format!("# AgenticHydraCLI Session `{session_id}`\n\nModel: `{model}`\n\n---\n\n");
    for item in items {
        match &item.kind {
            TranscriptKind::UserPrompt { text, timestamp, .. } => {
                out.push_str(&format!("### User ({timestamp})\n\n{text}\n\n"));
            }
            TranscriptKind::AssistantText { text, .. } => {
                out.push_str(&format!("### Assistant\n\n{text}\n\n"));
            }
            TranscriptKind::Thinking { text, tokens, .. } => {
                out.push_str(&format!(
                    "<details><summary>Thought ({tokens} tokens)</summary>\n\n{text}\n\n</details>\n\n"
                ));
            }
            TranscriptKind::ToolGroup { calls, .. } => {
                for c in calls {
                    out.push_str(&format!("- `{}`(`{}`)\n", c.tool_name, c.args_preview));
                }
                out.push('\n');
            }
            TranscriptKind::UsageSummary { usage, timestamp, .. } => {
                out.push_str(&format!(
                    "> {} in | {} out | {} thinking | {timestamp}\n\n",
                    usage.input_tokens, usage.output_tokens, usage.thinking_tokens
                ));
            }
            _ => {}
        }
    }
    out
}

fn render_json(session_id: &str, model: &str, items: &[TranscriptItem]) -> String {
    let entries: Vec<serde_json::Value> = items
        .iter()
        .filter_map(|item| match &item.kind {
            TranscriptKind::UserPrompt { text, timestamp, .. } => {
                Some(serde_json::json!({ "role": "user", "timestamp": timestamp, "text": text }))
            }
            TranscriptKind::AssistantText { text, .. } => {
                Some(serde_json::json!({ "role": "assistant", "text": text }))
            }
            TranscriptKind::ToolGroup { calls, .. } => Some(serde_json::json!({
                "role": "tools",
                "calls": calls.iter().map(|c| serde_json::json!({ "tool": c.tool_name, "args": c.args_preview, "output": c.output })).collect::<Vec<_>>()
            })),
            _ => None,
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({
        "session_id": session_id,
        "model": model,
        "entries": entries
    }))
    .unwrap_or_default()
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn render_html(session_id: &str, model: &str, items: &[TranscriptItem]) -> String {
    let mut body = String::new();
    for item in items {
        match &item.kind {
            TranscriptKind::UserPrompt { text, timestamp, .. } => {
                body.push_str(&format!(
                    "<div class='msg user'><div class='meta'>User · {timestamp}</div><pre>{}</pre></div>\n",
                    escape_html(text)
                ));
            }
            TranscriptKind::AssistantText { text, .. } => {
                body.push_str(&format!(
                    "<div class='msg assistant'><div class='meta'>Hydra</div><pre>{}</pre></div>\n",
                    escape_html(text)
                ));
            }
            TranscriptKind::ToolGroup { calls, .. } => {
                for c in calls {
                    body.push_str(&format!(
                        "<div class='tool'>● <b>{}</b>({})</div>\n",
                        escape_html(&c.tool_name),
                        escape_html(&c.args_preview)
                    ));
                }
            }
            TranscriptKind::UsageSummary { usage, timestamp, .. } => {
                body.push_str(&format!(
                    "<div class='usage'>{} in | {} out | {} thinking | {timestamp}</div>\n",
                    usage.input_tokens, usage.output_tokens, usage.thinking_tokens
                ));
            }
            _ => {}
        }
    }

    format!(
        "<!doctype html><html><head><meta charset='utf-8'><title>Hydra {session_id}</title>\
         <style>body{{background:#0d1117;color:#f1f5f9;font-family:ui-monospace,Consolas,monospace;max-width:900px;margin:2rem auto;padding:0 1rem}}\
         h1{{color:#22d3ee}}.msg{{border-left:3px solid #334155;padding:.6rem 1rem;margin:1rem 0;background:#141a24;border-radius:6px}}\
         .user{{border-color:#38bdf8}}.meta{{color:#94a3b8;font-size:.85rem;margin-bottom:.3rem}}\
         pre{{white-space:pre-wrap;margin:0;font-family:inherit}}.tool{{color:#eab308;margin:.3rem 0}}.usage{{color:#facc15;font-size:.9rem}}</style></head>\
         <body><h1>AgenticHydraCLI · {session_id}</h1><p style='color:#94a3b8'>Model: {model}</p>{body}</body></html>"
    )
}
