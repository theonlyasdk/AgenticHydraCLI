use std::collections::HashSet;
use std::time::Duration;

use tokio::sync::oneshot;

use crate::agent::llm::ModelInfo;
use crate::agent::mcp::McpServerStatus;
use crate::agent::message::{ChatMessage, ToolStatus, Usage};
use crate::agent::snapshots::FileSnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionDecision {
    AllowOnce,
    AllowSession,
    Deny,
}

#[derive(Debug)]
pub struct PermissionRequest {
    pub tool_name: String,
    pub preview: String,
    pub respond_to: oneshot::Sender<PermissionDecision>,
}

#[derive(Debug)]
pub enum AgentEvent {
    TurnStarted,
    ThinkingDelta {
        text: String,
    },
    ThinkingDone {
        elapsed: Duration,
        tokens: u64,
    },
    TextDelta {
        text: String,
    },
    ToolStarted {
        call_id: String,
        tool_name: String,
        args_preview: String,
        args_raw: String,
    },
    ToolOutputLine {
        call_id: String,
        line: String,
    },
    SnapshotCreated(FileSnapshot),
    ToolFinished {
        call_id: String,
        status: ToolStatus,
        output: String,
        diff: Option<String>,
        elapsed: Duration,
    },
    UsageUpdate {
        usage: Usage,
    },
    RateLimitWait {
        wait_ms: u64,
    },
    RateLimitCleared,
    Compacted {
        before: u64,
        after: u64,
        auto: bool,
    },
    SecretsScrubbed {
        count: usize,
    },
    ProviderFailover {
        from: String,
        to: String,
        reason: String,
    },
    TodoUpdated {
        items: Vec<(String, bool)>,
    },
    PermissionNeeded(PermissionRequest),
    TurnFinished {
        cancelled: bool,
        history: Vec<ChatMessage>,
        allowed_tools: HashSet<String>,
    },
    TurnError {
        message: String,
        history: Vec<ChatMessage>,
        allowed_tools: HashSet<String>,
    },
    BtwDelta {
        text: String,
    },
    BtwDone,
    BtwError {
        message: String,
    },
}

#[derive(Debug, Clone)]
pub enum ModelProbeResult {
    Ok(Duration),
    RateLimited(String),
    Failed(String),
}

#[derive(Debug)]
pub enum ProviderEvent {
    ModelsFetched {
        provider_id: String,
        result: Result<Vec<ModelInfo>, String>,
    },
    TestFinished {
        provider_id: String,
        result: Result<Duration, String>,
    },
    ModelProbeStarted {
        provider_id: String,
        model: String,
    },
    ModelProbeResult {
        provider_id: String,
        model: String,
        result: ModelProbeResult,
    },
    ModelProbeFinished {
        provider_id: String,
        ok_count: usize,
        failed_count: usize,
        rate_limited_count: usize,
    },
}

#[derive(Debug)]
pub enum AppEvent {
    Agent(AgentEvent),
    Provider(ProviderEvent),
    CommitGenerated(Result<String, String>),
    McpProbed(Vec<McpServerStatus>),
    VerifyFinished { passed: bool, output: String, cmd: String },
    CompactFinished {
        compacted: Vec<ChatMessage>,
        before: u64,
        after: u64,
        used_llm: bool,
    },
    PromptEnhanced(Result<String, String>),
}
