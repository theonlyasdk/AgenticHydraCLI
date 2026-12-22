use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct McpServerStatus {
    pub name: String,
    pub command: String,
    pub connected: bool,
    pub tool_names: Vec<String>,
    pub error: Option<String>,
}

/// Performs a lightweight stdio MCP JSON-RPC 2.0 handshake (`initialize` + `tools/list`).
pub async fn probe_mcp_server(cfg: McpServerConfig) -> McpServerStatus {
    let mut cmd = Command::new(&cfg.command);
    cmd.args(&cfg.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for (k, v) in &cfg.env {
        cmd.env(k, v);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return McpServerStatus {
                name: cfg.name,
                command: cfg.command,
                connected: false,
                tool_names: Vec::new(),
                error: Some(format!("Spawn failed: {e}")),
            };
        }
    };

    let Some(mut stdin) = child.stdin.take() else {
        return McpServerStatus {
            name: cfg.name,
            command: cfg.command,
            connected: false,
            tool_names: Vec::new(),
            error: Some("Missing stdin pipe".into()),
        };
    };
    let Some(stdout) = child.stdout.take() else {
        return McpServerStatus {
            name: cfg.name,
            command: cfg.command,
            connected: false,
            tool_names: Vec::new(),
            error: Some("Missing stdout pipe".into()),
        };
    };

    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "AgenticHydraCLI", "version": env!("CARGO_PKG_VERSION") }
        }
    });
    let init_line = format!("{init_req}\n");
    if let Err(e) = stdin.write_all(init_line.as_bytes()).await {
        return McpServerStatus {
            name: cfg.name,
            command: cfg.command,
            connected: false,
            tool_names: Vec::new(),
            error: Some(format!("Write init failed: {e}")),
        };
    }
    let _ = stdin.flush().await;

    let mut lines = BufReader::new(stdout).lines();
    let init_resp = tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await;
    if !matches!(init_resp, Ok(Ok(Some(_)))) {
        return McpServerStatus {
            name: cfg.name,
            command: cfg.command,
            connected: false,
            tool_names: Vec::new(),
            error: Some("Initialize timed out".into()),
        };
    }

    let notif = format!("{}\n", json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    let _ = stdin.write_all(notif.as_bytes()).await;
    let list_req = format!("{}\n", json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }));
    let _ = stdin.write_all(list_req.as_bytes()).await;
    let _ = stdin.flush().await;

    let mut tool_names = Vec::new();
    let mut err_msg = None;
    match tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await {
        Ok(Ok(Some(raw))) => {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                if let Some(arr) = val.pointer("/result/tools").and_then(|t| t.as_array()) {
                    for t in arr {
                        if let Some(n) = t.get("name").and_then(|v| v.as_str()) {
                            tool_names.push(n.to_string());
                        }
                    }
                } else if let Some(e) = val.pointer("/error/message").and_then(|v| v.as_str()) {
                    err_msg = Some(e.to_string());
                }
            }
        }
        _ => {
            err_msg = Some("tools/list timed out".into());
        }
    }

    let _ = child.kill().await;
    McpServerStatus {
        name: cfg.name,
        command: cfg.command,
        connected: err_msg.is_none(),
        tool_names,
        error: err_msg,
    }
}
