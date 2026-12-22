use std::path::Path;
use std::process::Command;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::agent::llm::{build_http_client, stream_chat, ProviderRuntime, StreamDelta};
use crate::agent::message::ChatMessage;
use crate::events::AppEvent;

pub fn get_staged_diff(cwd: &Path) -> Result<(String, String), String> {
    let diff_out = Command::new("git")
        .args(["diff", "--cached"])
        .current_dir(cwd)
        .output()
        .map_err(|e| format!("Failed to run git: {e}"))?;
    if !diff_out.status.success() {
        return Err(String::from_utf8_lossy(&diff_out.stderr).trim().to_string());
    }
    let diff = String::from_utf8_lossy(&diff_out.stdout).to_string();

    let log_out = Command::new("git")
        .args(["log", "-n", "5", "--oneline"])
        .current_dir(cwd)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();

    Ok((diff, log_out))
}

pub fn stage_all(cwd: &Path) -> Result<(), String> {
    let out = Command::new("git")
        .args(["add", "-A"])
        .current_dir(cwd)
        .output()
        .map_err(|e| format!("Failed to run git add: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn commit_with_message(cwd: &Path, message: &str) -> Result<String, String> {
    let trimmed = message.trim();
    if trimmed.is_empty() {
        return Err("Commit message is empty.".into());
    }
    let out = Command::new("git")
        .args(["commit", "-m", trimmed])
        .current_dir(cwd)
        .output()
        .map_err(|e| format!("Failed to run git commit: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Calls the active (or fast) agent model to generate a concise commit message from staged diff.
pub fn spawn_generate_commit_message(
    runtime: ProviderRuntime,
    diff: String,
    recent_log: String,
    app_tx: mpsc::UnboundedSender<AppEvent>,
) {
    tokio::spawn(async move {
        let cap = 16 * 1024;
        let clipped = if diff.len() > cap {
            format!("{}…\n[diff truncated at 16KB]", &diff[..diff.floor_char_boundary(cap)])
        } else {
            diff
        };
        let client = build_http_client();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();

        let prompt = format!(
            "Write a concise conventional git commit message for the staged diff below.\n\
             Recent commits for style reference:\n{recent_log}\n\
             Rules:\n\
             - Output ONLY the commit message (no markdown fences, no quotes, no commentary).\n\
             - First line: crisp imperative subject <= 72 chars (e.g. feat: add /usage sparkline).\n\
             - Optional brief bullet body only if multiple distinct changes.\n\n\
             Staged diff:\n{clipped}"
        );

        let msgs = vec![ChatMessage::user(prompt)];
        let collect = tokio::spawn(async move {
            let mut acc = String::new();
            while let Some(d) = rx.recv().await {
                if let StreamDelta::Text(t) = d {
                    acc.push_str(&t);
                }
            }
            acc
        });

        if runtime.rate_limit.prevent {
            let _ = crate::agent::rate_limits::acquire(
                &runtime.provider_id,
                runtime.rate_limit.rpm,
                &cancel,
            )
            .await;
        }
        let res = stream_chat(&client, &runtime, &msgs, &[], tx, cancel).await;
        let text = collect.await.unwrap_or_default();
        match res {
            Ok(()) => {
                let cleaned = text
                    .trim()
                    .trim_matches('`')
                    .trim()
                    .to_string();
                let _ = app_tx.send(AppEvent::CommitGenerated(Ok(cleaned)));
            }
            Err(e) => {
                let _ = app_tx.send(AppEvent::CommitGenerated(Err(e.to_string())));
            }
        }
    });
}
