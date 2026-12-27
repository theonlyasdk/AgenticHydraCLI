use std::collections::BTreeSet;

use crate::agent::message::{estimate_context_tokens, ChatMessage, Role};

/// Minimum number of trailing messages preserved verbatim during compaction.
pub const DEFAULT_KEEP_TAIL: usize = 4;

/// Deterministic context compaction that preserves the system prompt and recent tail
/// while summarizing earlier user requests, assistant conclusions, and touched files.
pub fn compact_history(messages: &[ChatMessage], keep_tail: usize) -> (Vec<ChatMessage>, u64, u64) {
    let before = estimate_context_tokens(messages);
    let has_system = messages
        .first()
        .map(|m| matches!(m.role, Role::System))
        .unwrap_or(false);
    let start_idx = usize::from(has_system);

    if messages.len() <= start_idx + keep_tail + 1 {
        return (messages.to_vec(), before, before);
    }

    let split_at = messages.len() - keep_tail;
    let middle = &messages[start_idx..split_at];

    let mut user_goals = Vec::new();
    let mut assistant_notes = Vec::new();
    let mut tools_used = BTreeSet::new();
    let mut files_touched = BTreeSet::new();

    for msg in middle {
        match msg.role {
            Role::User => {
                let first_line = msg
                    .content
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim();
                if !first_line.is_empty() && !first_line.starts_with("[Compacted context") {
                    user_goals.push(truncate_chars(first_line, 140));
                }
            }
            Role::Assistant => {
                for tc in &msg.tool_calls {
                    tools_used.insert(tc.name.clone());
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&tc.arguments) {
                        if let Some(p) = val.get("path").and_then(|v| v.as_str()) {
                            files_touched.insert(truncate_chars(p, 80));
                        }
                    }
                }
                let text = msg.content.trim();
                if !text.is_empty() {
                    let line = text
                        .lines()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or(text)
                        .trim();
                    assistant_notes.push(truncate_chars(line, 140));
                }
            }
            Role::Tool => {}
            Role::System => {}
        }
    }

    let mut summary = String::from("[Compacted context summary of earlier turns]\n");
    if !user_goals.is_empty() {
        summary.push_str("\nUser requests:\n");
        for g in user_goals.iter().take(8) {
            summary.push_str(&format!("- {g}\n"));
        }
        if user_goals.len() > 8 {
            summary.push_str(&format!("- ... (+{} more requests)\n", user_goals.len() - 8));
        }
    }
    if !files_touched.is_empty() {
        summary.push_str("\nFiles referenced or edited:\n");
        let list: Vec<&str> = files_touched.iter().take(16).map(|s| s.as_str()).collect();
        summary.push_str(&format!("- {}\n", list.join(", ")));
    }
    if !tools_used.is_empty() {
        let list: Vec<&str> = tools_used.iter().map(|s| s.as_str()).collect();
        summary.push_str(&format!("\nTools used: {}\n", list.join(", ")));
    }
    if !assistant_notes.is_empty() {
        summary.push_str("\nKey earlier findings:\n");
        for n in assistant_notes.iter().rev().take(5).rev() {
            summary.push_str(&format!("- {n}\n"));
        }
    }

    let mut compacted = Vec::with_capacity(keep_tail + 2);
    if has_system {
        compacted.push(messages[0].clone());
    }
    compacted.push(ChatMessage::user(summary));
    // Ensure we don't start the tail with an orphaned tool message lacking its assistant tool_call
    let mut tail_start = split_at;
    while tail_start < messages.len() && matches!(messages[tail_start].role, Role::Tool) {
        tail_start += 1;
    }
    compacted.extend_from_slice(&messages[tail_start..]);

    let after = estimate_context_tokens(&compacted);
    (compacted, before, after)
}

/// Returns true when `estimated_tokens` meets or exceeds the configured compaction percentage.
pub fn should_auto_compact(estimated_tokens: u64, context_window: u64, threshold_pct: u8) -> bool {
    if context_window == 0 || threshold_pct == 0 {
        return false;
    }
    let limit = context_window.saturating_mul(threshold_pct.clamp(40, 98) as u64) / 100;
    estimated_tokens >= limit
}

/// Uses the configured fast/active LLM to summarize older turns into a crisp handoff block.
/// Falls back cleanly to deterministic `compact_history` on any error or if it doesn't shrink tokens.
pub async fn compact_history_llm(
    runtime: &crate::agent::llm::ProviderRuntime,
    messages: &[ChatMessage],
    keep_tail: usize,
) -> (Vec<ChatMessage>, u64, u64, bool) {
    let before = estimate_context_tokens(messages);
    let has_system = messages
        .first()
        .map(|m| matches!(m.role, Role::System))
        .unwrap_or(false);
    let start_idx = usize::from(has_system);

    if messages.len() <= start_idx + keep_tail + 1 {
        return (messages.to_vec(), before, before, false);
    }

    let split_at = messages.len() - keep_tail;
    let middle = &messages[start_idx..split_at];

    let mut transcript = String::new();
    const MAX_TRANSCRIPT_BYTES: usize = 24 * 1024;
    for msg in middle {
        if transcript.len() >= MAX_TRANSCRIPT_BYTES {
            transcript.push_str("\n… [truncated]\n");
            break;
        }
        let tag = match msg.role {
            Role::User => "USER",
            Role::Assistant => "ASSISTANT",
            Role::Tool => "TOOL",
            Role::System => "SYSTEM",
        };
        let body = if msg.content.len() > 1200 {
            format!("{}…", &msg.content[..msg.content.floor_char_boundary(1200)])
        } else {
            msg.content.clone()
        };
        if !body.trim().is_empty() {
            transcript.push_str(&format!("[{tag}] {body}\n"));
        }
        for tc in &msg.tool_calls {
            transcript.push_str(&format!("[CALL] {}({})\n", tc.name, truncate_chars(&tc.arguments, 120)));
        }
    }

    let client = crate::agent::llm::build_http_client();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = tokio_util::sync::CancellationToken::new();
    let req_msgs = vec![
        ChatMessage::system(
            "Compress the conversation segment below into a crisp, factual context summary. \
             Preserve: (1) user goals & constraints, (2) files created/edited/inspected, \
             (3) key findings/decisions/test results, (4) unresolved blockers or next steps. \
             Output plain bullet points under 250 words. No preamble.",
        ),
        ChatMessage::user(transcript),
    ];

    if runtime.rate_limit.prevent
        && !crate::agent::rate_limits::acquire(&runtime.provider_id, runtime.rate_limit.rpm, &cancel).await
    {
        let (c, b, a) = compact_history(messages, keep_tail);
        return (c, b, a, false);
    }

    let collect = tokio::spawn(async move {
        let mut acc = String::new();
        while let Some(d) = rx.recv().await {
            if let crate::agent::llm::StreamDelta::Text(t) = d {
                acc.push_str(&t);
            }
        }
        acc
    });

    let res = crate::agent::llm::stream_chat(&client, runtime, &req_msgs, &[], tx, cancel).await;
    let summary_body = collect.await.unwrap_or_default().trim().to_string();

    if res.is_ok() && !summary_body.is_empty() {
        let mut compacted = Vec::with_capacity(keep_tail + 2);
        if has_system {
            compacted.push(messages[0].clone());
        }
        compacted.push(ChatMessage::user(format!(
            "[Compacted context summary of earlier turns]\n\n{summary_body}"
        )));
        let mut tail_start = split_at;
        while tail_start < messages.len() && matches!(messages[tail_start].role, Role::Tool) {
            tail_start += 1;
        }
        compacted.extend_from_slice(&messages[tail_start..]);
        let after = estimate_context_tokens(&compacted);
        if after < before {
            return (compacted, before, after, true);
        }
    }

    let (c, b, a) = compact_history(messages, keep_tail);
    (c, b, a, false)
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let prefix: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{prefix}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::message::ToolCall;

    #[test]
    fn compacts_middle_and_keeps_system_and_tail() {
        let mut hist = vec![ChatMessage::system("system")];
        for i in 0..8 {
            hist.push(ChatMessage::user(format!("Request {i}: inspect src/file_{i}.rs")));
            hist.push(ChatMessage::assistant(
                format!("Checked file_{i}.rs and verified logic. {}", "details ".repeat(20)),
                vec![ToolCall {
                    id: format!("c{i}"),
                    name: "Read".into(),
                    arguments: format!(r#"{{"path":"src/file_{i}.rs"}}"#),
                }],
            ));
            hist.push(ChatMessage::tool_result(
                format!("c{i}"),
                "Read",
                "x".repeat(400),
            ));
        }

        let (out, before, after) = compact_history(&hist, 4);
        assert!(after < before);
        assert!(matches!(out[0].role, Role::System));
        assert!(out[1].content.contains("Compacted context summary"));
        assert!(out[1].content.contains("src/file_0.rs"));
        assert!(out.len() <= 6);
    }

    #[test]
    fn threshold_check_works() {
        assert!(!should_auto_compact(70_000, 100_000, 80));
        assert!(should_auto_compact(80_000, 100_000, 80));
        assert!(should_auto_compact(95_000, 100_000, 80));
        assert!(!should_auto_compact(95_000, 0, 80));
    }
}
