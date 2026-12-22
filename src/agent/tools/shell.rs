use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::agent::tools::ToolExecutionOutput;

const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MAX_TIMEOUT_SECS: u64 = 600;
const MAX_STREAM_BYTES: usize = 256 * 1024;

pub async fn run_shell(
    args: &Value,
    cwd: &Path,
    cancel: CancellationToken,
    line_tx: Option<mpsc::UnboundedSender<String>>,
) -> ToolExecutionOutput {
    let Some(cmd_str) = args.get("command").and_then(|v| v.as_str()) else {
        return ToolExecutionOutput::err("Missing required argument: command");
    };
    let timeout_secs = args
        .get("timeout_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_TIMEOUT_SECS)
        .clamp(1, MAX_TIMEOUT_SECS);

    let mut command = if cfg!(windows) {
        let mut c = Command::new("powershell.exe");
        c.args(["-NoProfile", "-NonInteractive", "-Command", cmd_str]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", cmd_str]);
        c
    };

    command
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => return ToolExecutionOutput::err(format!("Failed to spawn shell: {e}")),
    };

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_tx = line_tx.clone();
    let err_tx = line_tx;

    let read_out = tokio::spawn(async move {
        let mut buf = String::new();
        if let Some(s) = stdout {
            let mut lines = BufReader::new(s).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(ref tx) = out_tx {
                    let _ = tx.send(line.clone());
                }
                if buf.len() < MAX_STREAM_BYTES {
                    buf.push_str(&line);
                    buf.push('\n');
                }
            }
        }
        buf
    });

    let read_err = tokio::spawn(async move {
        let mut buf = String::new();
        if let Some(s) = stderr {
            let mut lines = BufReader::new(s).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(ref tx) = err_tx {
                    let _ = tx.send(format!("[stderr] {line}"));
                }
                if buf.len() < MAX_STREAM_BYTES {
                    buf.push_str(&line);
                    buf.push('\n');
                }
            }
        }
        buf
    });

    let wait_res = tokio::select! {
        _ = cancel.cancelled() => {
            let _ = child.kill().await;
            read_out.abort();
            read_err.abort();
            return ToolExecutionOutput::err("Command cancelled by user.");
        }
        res = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait()) => res,
    };

    let status = match wait_res {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return ToolExecutionOutput::err(format!("Wait error: {e}")),
        Err(_) => {
            let _ = child.kill().await;
            return ToolExecutionOutput::err(format!("Command timed out after {timeout_secs}s."));
        }
    };

    let out_str = read_out.await.unwrap_or_default().trim_end().to_string();
    let err_str = read_err.await.unwrap_or_default().trim_end().to_string();

    let mut combined = String::new();
    if !out_str.is_empty() {
        combined.push_str(&out_str);
    }
    if !err_str.is_empty() {
        if !combined.is_empty() {
            combined.push_str("\n--- stderr ---\n");
        }
        combined.push_str(&err_str);
    }
    if combined.is_empty() {
        combined = format!("(exit {})", status.code().unwrap_or(-1));
    }

    if status.success() {
        ToolExecutionOutput::ok(combined)
    } else {
        ToolExecutionOutput::err(format!(
            "Exit code {}\n{combined}",
            status.code().unwrap_or(-1)
        ))
    }
}
