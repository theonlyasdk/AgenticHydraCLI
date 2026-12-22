use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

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
pub struct McpToolInfo {
    pub server_name: String,
    pub tool_name: String,
    pub qualified_name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone)]
pub struct McpServerStatus {
    pub name: String,
    pub command: String,
    pub connected: bool,
    pub tool_names: Vec<String>,
    pub tools: Vec<McpToolInfo>,
    pub error: Option<String>,
}

/// Sanitizes a server and tool name into an LLM-compatible function name (`mcp__server__tool`).
pub fn qualify_mcp_tool_name(server: &str, tool: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect()
    };
    format!("mcp__{}__{}", clean(server), clean(tool))
}

async fn spawn_and_init(
    cfg: &McpServerConfig,
) -> Result<(Child, ChildStdin, BufReader<ChildStdout>), String> {
    let mut cmd = Command::new(&cfg.command);
    cmd.args(&cfg.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for (k, v) in &cfg.env {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Spawn failed: {e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Missing stdin pipe".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Missing stdout pipe".to_string())?;
    let mut reader = BufReader::new(stdout);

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
    send_json_line(&mut stdin, &init_req).await?;
    let _ = read_response_for_id(&mut reader, 1, Duration::from_secs(6)).await?;

    let notif = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    send_json_line(&mut stdin, &notif).await?;
    Ok((child, stdin, reader))
}

async fn send_json_line(stdin: &mut ChildStdin, payload: &Value) -> Result<(), String> {
    let line = format!("{payload}\n");
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("MCP write failed: {e}"))?;
    stdin
        .flush()
        .await
        .map_err(|e| format!("MCP flush failed: {e}"))
}

async fn read_response_for_id(
    reader: &mut BufReader<ChildStdout>,
    target_id: u64,
    timeout: Duration,
) -> Result<Value, String> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err("MCP response timed out".to_string());
        }
        let rem = deadline - now;
        let mut line = String::new();
        match tokio::time::timeout(rem, reader.read_line(&mut line)).await {
            Ok(Ok(0)) => return Err("MCP server closed stdout".to_string()),
            Ok(Ok(_)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if val.get("id").and_then(|v| v.as_u64()) == Some(target_id) {
                    return Ok(val);
                }
            }
            Ok(Err(e)) => return Err(format!("MCP read failed: {e}")),
            Err(_) => return Err("MCP response timed out".to_string()),
        }
    }
}

/// Performs a stdio MCP JSON-RPC 2.0 handshake (`initialize` + `tools/list`) and captures schemas.
pub async fn probe_mcp_server(cfg: McpServerConfig) -> McpServerStatus {
    let (mut child, mut stdin, mut reader) = match spawn_and_init(&cfg).await {
        Ok(triple) => triple,
        Err(err) => {
            return McpServerStatus {
                name: cfg.name,
                command: cfg.command,
                connected: false,
                tool_names: Vec::new(),
                tools: Vec::new(),
                error: Some(err),
            };
        }
    };

    let list_req = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} });
    let mut tool_names = Vec::new();
    let mut tools = Vec::new();
    let mut err_msg = None;

    if let Err(e) = send_json_line(&mut stdin, &list_req).await {
        err_msg = Some(e);
    } else {
        match read_response_for_id(&mut reader, 2, Duration::from_secs(6)).await {
            Ok(val) => {
                if let Some(arr) = val.pointer("/result/tools").and_then(|t| t.as_array()) {
                    for t in arr {
                        if let Some(n) = t.get("name").and_then(|v| v.as_str()) {
                            let desc = t
                                .get("description")
                                .and_then(|v| v.as_str())
                                .unwrap_or("MCP tool")
                                .to_string();
                            let schema = t
                                .get("inputSchema")
                                .cloned()
                                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                            tool_names.push(n.to_string());
                            tools.push(McpToolInfo {
                                server_name: cfg.name.clone(),
                                tool_name: n.to_string(),
                                qualified_name: qualify_mcp_tool_name(&cfg.name, n),
                                description: desc,
                                input_schema: schema,
                            });
                        }
                    }
                } else if let Some(e) = val.pointer("/error/message").and_then(|v| v.as_str()) {
                    err_msg = Some(e.to_string());
                }
            }
            Err(e) => {
                err_msg = Some(e);
            }
        }
    }

    let _ = child.kill().await;
    McpServerStatus {
        name: cfg.name,
        command: cfg.command,
        connected: err_msg.is_none(),
        tool_names,
        tools,
        error: err_msg,
    }
}

/// Calls an MCP tool via JSON-RPC 2.0 `tools/call` over stdio and flattens text/JSON content blocks.
pub async fn call_mcp_tool(
    cfg: &McpServerConfig,
    tool_name: &str,
    arguments: &Value,
) -> Result<String, String> {
    let (mut child, mut stdin, mut reader) = spawn_and_init(cfg).await?;
    let call_req = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": tool_name,
            "arguments": arguments
        }
    });
    send_json_line(&mut stdin, &call_req).await?;
    let resp = read_response_for_id(&mut reader, 3, Duration::from_secs(30)).await;
    let _ = child.kill().await;

    let val = resp?;
    if let Some(err_msg) = val.pointer("/error/message").and_then(|v| v.as_str()) {
        return Err(err_msg.to_string());
    }

    let is_error = val
        .pointer("/result/isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let text = if let Some(arr) = val.pointer("/result/content").and_then(|c| c.as_array()) {
        let mut parts = Vec::new();
        for item in arr {
            if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                parts.push(t.to_string());
            } else {
                parts.push(item.to_string());
            }
        }
        parts.join("\n")
    } else if let Some(result) = val.get("result") {
        serde_json::to_string_pretty(result).unwrap_or_else(|_| result.to_string())
    } else {
        "(empty MCP response)".to_string()
    };

    if is_error {
        Err(text)
    } else {
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualifies_names_safely() {
        assert_eq!(
            qualify_mcp_tool_name("github-mcp", "list.issues"),
            "mcp__github-mcp__list_issues"
        );
    }
}
