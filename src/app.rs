use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::agent::compact::{compact_history, DEFAULT_KEEP_TAIL};
use crate::agent::git_commit::{commit_with_message, get_staged_diff, spawn_generate_commit_message, stage_all};
use crate::agent::llm::{build_http_client, fetch_models, test_connection, ModelInfo, ProviderRuntime};
use crate::agent::mcp::{probe_mcp_server, McpServerStatus, McpToolInfo};
use crate::agent::memory::{generate_hydra_md, load_project_memory, ProjectMemory};
use crate::agent::message::{
    current_timestamp, estimate_context_tokens, estimate_tokens_from_chars, ChatMessage,
    ImageAttachment, NoticeLevel, ToolCallEntry, ToolStatus, TranscriptItem, TranscriptKind, Usage,
};
use crate::agent::prompt::build_system_prompt;
use crate::agent::rate_limits::{is_rate_limit_notice, rate_limit_notice, RateLimitPolicy};
use crate::agent::snapshots::FileSnapshot;
use crate::agent::{spawn_agent_turn, spawn_btw_query, AgentTurnParams};
use crate::commands::custom::{interpolate_template, load_custom_commands, CustomPromptCommand};
use crate::commands::{filter_commands, SlashCommand};
use crate::config::export::export_session;
use crate::config::project::ProjectSettings;
use crate::config::providers::{find_preset, PROVIDER_PRESETS};
use crate::config::secrets::{delete_key, resolve_key, store_key, KeySource};
use crate::config::sessions::{
    delete_session, derive_session_title, list_sessions, load_session, new_session_id,
    save_session, SavedSession, SavedTurn, SessionMeta,
};
use crate::config::usage_store::UsageStore;
use crate::config::{config_path, AppConfig, PermissionMode, Verbosity};
use crate::events::{AgentEvent, AppEvent, PermissionDecision, PermissionRequest, ProviderEvent};
use crate::tui::anim::{AnimState, MascotMood, ToastLevel};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Startup,
    Chat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveModal {
    None,
    Providers,
    Models,
    Config,
    Help,
    Sessions,
    Diff,
    Tasks,
    Context,
    Palette,
    Usage,
    Commit,
    Plan,
    Rewind,
    Mcp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SplitPaneMode {
    #[default]
    Off,
    Diff,
    Tasks,
    Context,
}

impl SplitPaneMode {
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Diff,
            Self::Diff => Self::Tasks,
            Self::Tasks => Self::Context,
            Self::Context => Self::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Diff => "diff",
            Self::Tasks => "tasks",
            Self::Context => "context",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CommitModalState {
    pub message: String,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CheckpointEntry {
    pub timestamp: String,
    pub preview: String,
    pub history_len: usize,
    pub transcript_len: usize,
    pub snapshot_len: usize,
}

#[derive(Debug, Clone)]
pub struct ShellTaskEntry {
    pub call_id: String,
    pub command: String,
    pub started_label: String,
    pub started_at: Instant,
    pub elapsed: Option<Duration>,
    pub running: bool,
    pub success: bool,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BtwState {
    pub question: String,
    pub answer: String,
    pub loading: bool,
    pub error: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderField {
    ApiKey,
    BaseUrl,
    Model,
}

impl ProviderField {
    pub fn next(self) -> Self {
        match self {
            Self::ApiKey => Self::BaseUrl,
            Self::BaseUrl => Self::Model,
            Self::Model => Self::ApiKey,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::ApiKey => Self::Model,
            Self::BaseUrl => Self::ApiKey,
            Self::Model => Self::BaseUrl,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ProviderTestState {
    Idle,
    Testing,
    Ok(Duration),
    Failed,
}

pub struct ProviderModalState {
    pub selected_idx: usize,
    pub field: ProviderField,
    pub focus_sidebar: bool,
    pub api_key_input: String,
    pub base_url_input: String,
    pub model_input: String,
    pub key_source: KeySource,
    pub reveal_key: bool,
    pub test_state: ProviderTestState,
    pub fetching_models: bool,
    pub fetched_models: HashMap<String, Vec<ModelInfo>>,
    pub model_picker_open: bool,
    pub model_picker_idx: usize,
    pub dirty_key: bool,
    pub status_line: Option<(String, bool)>,
}

impl ProviderModalState {
    pub fn new(cfg: &AppConfig) -> Self {
        let selected_idx = PROVIDER_PRESETS
            .iter()
            .position(|p| p.id == cfg.active_provider)
            .unwrap_or(0);
        let mut s = Self {
            selected_idx,
            field: ProviderField::ApiKey,
            focus_sidebar: false,
            api_key_input: String::new(),
            base_url_input: String::new(),
            model_input: String::new(),
            key_source: KeySource::None,
            reveal_key: false,
            test_state: ProviderTestState::Idle,
            fetching_models: false,
            fetched_models: HashMap::new(),
            model_picker_open: false,
            model_picker_idx: 0,
            dirty_key: false,
            status_line: None,
        };
        s.load_selected(cfg);
        s
    }

    pub fn current_preset(&self) -> &'static crate::config::providers::ProviderPreset {
        &PROVIDER_PRESETS[self.selected_idx.min(PROVIDER_PRESETS.len() - 1)]
    }

    pub fn load_selected(&mut self, cfg: &AppConfig) {
        let preset = self.current_preset();
        let (_, src) = resolve_key(cfg, preset.id);
        self.key_source = src;
        self.api_key_input.clear();
        self.dirty_key = false;
        self.reveal_key = false;
        self.base_url_input = cfg.effective_base_url(preset.id);
        self.model_input = cfg.effective_model(preset.id);
        self.test_state = ProviderTestState::Idle;
        self.model_picker_open = false;
        self.model_picker_idx = 0;
        self.status_line = None;
    }

    pub fn available_models(&self) -> Vec<String> {
        let preset = self.current_preset();
        let list: Vec<String> = if let Some(fetched) = self.fetched_models.get(preset.id) {
            if !fetched.is_empty() {
                fetched.iter().map(|m| m.id.clone()).collect()
            } else {
                preset.fallback_models.iter().map(|s| (*s).to_string()).collect()
            }
        } else {
            preset.fallback_models.iter().map(|s| (*s).to_string()).collect()
        };

        let filter = self.model_input.trim().to_lowercase();
        if filter.is_empty() {
            return list;
        }
        let filtered: Vec<String> = list
            .iter()
            .filter(|m| m.to_lowercase().contains(&filter))
            .cloned()
            .collect();
        if filtered.is_empty() { list } else { filtered }
    }
}

pub struct ModelModalState {
    pub query: String,
    pub selected_idx: usize,
    pub fetching: bool,
    pub models: Vec<String>,
}

#[derive(Default)]
pub struct ComposerState {
    pub text: String,
    /// Byte index inside `text` where cursor sits.
    pub cursor: usize,
    pub history: Vec<String>,
    pub history_idx: Option<usize>,
    pub history_draft: String,
    pub slash_selected: usize,
    pub slash_scroll: usize,
}

impl ComposerState {
    pub fn insert_str(&mut self, s: &str) {
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
        self.history_idx = None;
        self.clamp_slash();
    }

    pub fn insert_char(&mut self, ch: char) {
        self.text.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
        self.history_idx = None;
        self.clamp_slash();
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let prev = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
        self.clamp_slash();
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        let next = self.text[self.cursor..]
            .chars()
            .next()
            .map(|c| self.cursor + c.len_utf8())
            .unwrap_or(self.cursor);
        self.text.drain(self.cursor..next);
        self.clamp_slash();
    }

    pub fn move_left(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.cursor = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }

    pub fn move_right(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        self.cursor = self.text[self.cursor..]
            .chars()
            .next()
            .map(|c| self.cursor + c.len_utf8())
            .unwrap_or(self.cursor);
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.text.len();
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.history_idx = None;
        self.slash_selected = 0;
        self.slash_scroll = 0;
    }

    pub fn slash_dropdown_open(&self) -> bool {
        self.text.starts_with('/') && !self.text.contains(' ') && !self.text.contains('\n')
    }

    pub fn filtered_slash(&self) -> Vec<&'static SlashCommand> {
        if !self.slash_dropdown_open() {
            return Vec::new();
        }
        filter_commands(&self.text)
    }

    pub fn clamp_slash(&mut self) {
        let len = self.filtered_slash().len();
        if len == 0 {
            self.slash_selected = 0;
            self.slash_scroll = 0;
        } else if self.slash_selected >= len {
            self.slash_selected = len - 1;
        }
    }

    pub fn slash_next(&mut self, visible: usize) {
        let len = self.filtered_slash().len();
        if len == 0 {
            return;
        }
        self.slash_selected = (self.slash_selected + 1) % len;
        if self.slash_selected < self.slash_scroll {
            self.slash_scroll = self.slash_selected;
        } else if self.slash_selected >= self.slash_scroll + visible {
            self.slash_scroll = self.slash_selected + 1 - visible;
        }
    }

    pub fn slash_prev(&mut self, visible: usize) {
        let len = self.filtered_slash().len();
        if len == 0 {
            return;
        }
        self.slash_selected = if self.slash_selected == 0 {
            len - 1
        } else {
            self.slash_selected - 1
        };
        if self.slash_selected < self.slash_scroll {
            self.slash_scroll = self.slash_selected;
        } else if self.slash_selected >= self.slash_scroll + visible {
            self.slash_scroll = self.slash_selected + 1 - visible;
        }
    }
}

pub struct App {
    pub should_quit: bool,
    pub cwd: PathBuf,
    pub config: AppConfig,
    pub view: ViewMode,
    pub modal: ActiveModal,
    pub provider_modal: ProviderModalState,
    pub model_modal: ModelModalState,
    pub config_selected_idx: usize,
    pub config_search: String,
    pub session_id: String,
    pub session_title: String,
    pub sessions_cache: Vec<SessionMeta>,
    pub sessions_query: String,
    pub sessions_selected: usize,
    pub snapshots: Vec<FileSnapshot>,
    pub diff_selected: usize,
    pub shell_tasks: Vec<ShellTaskEntry>,
    pub tasks_selected: usize,
    pub last_failed_bash_output: Option<String>,
    pub project_memory: Option<ProjectMemory>,
    pub palette_query: String,
    pub palette_selected: usize,
    pub btw: Option<BtwState>,
    pub click_rows: Vec<(u16, u64)>,
    pub media_strip_row: Option<u16>,
    pub usage_store: UsageStore,
    pub session_requests: u64,
    pub commit: CommitModalState,
    pub plan_steps: Vec<(String, bool)>,
    pub awaiting_plan_capture: bool,
    pub checkpoints: Vec<CheckpointEntry>,
    pub rewind_selected: usize,
    pub custom_commands: Vec<CustomPromptCommand>,
    pub mcp_statuses: Vec<McpServerStatus>,
    pub mcp_probing: bool,
    pub project_settings: Option<ProjectSettings>,
    pub queued_messages: VecDeque<(String, Vec<ImageAttachment>)>,
    pub split_pane: SplitPaneMode,
    pub verify_retries: u8,
    pub turn_edited_files: bool,
    pub composer: ComposerState,
    pub pending_images: Vec<ImageAttachment>,
    pub media_expanded: bool,
    pub next_image_id: usize,
    pub file_index: Vec<String>,
    pub at_selected: usize,
    pub at_scroll: usize,
    pub cd_selected: usize,
    pub cd_scroll: usize,
    pub turn_started_at: Option<Instant>,
    pub first_token_at: Option<Instant>,
    pub streamed_chars: usize,
    pub transcript: Vec<TranscriptItem>,
    pub next_item_id: u64,
    pub history: Vec<ChatMessage>,
    pub allowed_tools: HashSet<String>,
    pub total_usage: Usage,
    pub last_turn_usage: Usage,
    pub context_tokens: u64,
    pub scroll_from_bottom: usize,
    pub max_scroll: usize,
    pub is_working: bool,
    pub current_turn_id: u64,
    pub cancel_token: Option<CancellationToken>,
    pub pending_permission: Option<PermissionRequest>,
    pub anim: AnimState,
    pub app_tx: mpsc::UnboundedSender<AppEvent>,
    pub last_ctrl_c: Option<Instant>,
    pub last_slash_opened: Option<String>,
    pub tools_expanded_default: bool,
    pub http_client: reqwest::Client,
}

impl App {
    pub fn new(
        cwd: PathBuf,
        config: AppConfig,
        app_tx: mpsc::UnboundedSender<AppEvent>,
    ) -> Self {
        let anim = AnimState::new(config.animations_enabled);
        let provider_modal = ProviderModalState::new(&config);
        let active_model_list = PROVIDER_PRESETS
            .iter()
            .find(|p| p.id == config.active_provider)
            .map(|p| p.fallback_models.iter().map(|s| (*s).to_string()).collect())
            .unwrap_or_default();

        let tools_expanded_default = config.auto_expand_tools;
        let file_index = crate::tui::file_index::scan_workspace_files(&cwd);
        let project_memory = load_project_memory(&cwd);
        let sessions_cache = list_sessions();
        let usage_store = UsageStore::load();
        let custom_commands = load_custom_commands(&cwd);
        let project_settings = ProjectSettings::load(&cwd);

        Self {
            should_quit: false,
            cwd,
            config,
            view: ViewMode::Startup,
            modal: ActiveModal::None,
            provider_modal,
            model_modal: ModelModalState {
                query: String::new(),
                selected_idx: 0,
                fetching: false,
                models: active_model_list,
            },
            config_selected_idx: 0,
            config_search: String::new(),
            session_id: new_session_id(),
            session_title: String::new(),
            sessions_cache,
            sessions_query: String::new(),
            sessions_selected: 0,
            snapshots: Vec::new(),
            diff_selected: 0,
            shell_tasks: Vec::new(),
            tasks_selected: 0,
            last_failed_bash_output: None,
            project_memory,
            palette_query: String::new(),
            palette_selected: 0,
            btw: None,
            click_rows: Vec::new(),
            media_strip_row: None,
            usage_store,
            session_requests: 0,
            commit: CommitModalState::default(),
            plan_steps: Vec::new(),
            awaiting_plan_capture: false,
            checkpoints: Vec::new(),
            rewind_selected: 0,
            custom_commands,
            mcp_statuses: Vec::new(),
            mcp_probing: false,
            project_settings,
            queued_messages: VecDeque::new(),
            split_pane: SplitPaneMode::Off,
            verify_retries: 0,
            turn_edited_files: false,
            composer: ComposerState::default(),
            pending_images: Vec::new(),
            media_expanded: false,
            next_image_id: 1,
            file_index,
            at_selected: 0,
            at_scroll: 0,
            cd_selected: 0,
            cd_scroll: 0,
            turn_started_at: None,
            first_token_at: None,
            streamed_chars: 0,
            transcript: Vec::new(),
            next_item_id: 1,
            history: Vec::new(),
            allowed_tools: HashSet::new(),
            total_usage: Usage::default(),
            last_turn_usage: Usage::default(),
            context_tokens: 0,
            scroll_from_bottom: 0,
            max_scroll: 0,
            is_working: false,
            current_turn_id: 0,
            cancel_token: None,
            pending_permission: None,
            anim,
            app_tx,
            last_ctrl_c: None,
            last_slash_opened: None,
            tools_expanded_default,
            http_client: build_http_client(),
        }
    }

    pub fn active_provider_preset(&self) -> &'static crate::config::providers::ProviderPreset {
        find_preset(&self.config.active_provider).unwrap_or(&PROVIDER_PRESETS[0])
    }

    pub fn active_model(&self) -> String {
        self.config.effective_model(&self.config.active_provider)
    }

    pub fn active_key_status(&self) -> KeySource {
        resolve_key(&self.config, &self.config.active_provider).1
    }

    pub fn context_pct(&self) -> u8 {
        if self.config.context_window == 0 {
            return 0;
        }
        let pct = (self.context_tokens as f64 / self.config.context_window as f64) * 100.0;
        pct.round().clamp(0.0, 100.0) as u8
    }

    pub fn push_item(&mut self, kind: TranscriptKind) -> u64 {
        let id = self.next_item_id;
        self.next_item_id += 1;
        self.transcript.push(TranscriptItem::new(id, kind));
        id
    }

    pub fn log_slash_echo(&mut self, command: impl Into<String>, note: impl Into<String>) {
        self.view = ViewMode::Chat;
        self.push_item(TranscriptKind::SlashEcho {
            command: command.into(),
            note: note.into(),
        });
        self.scroll_from_bottom = 0;
    }

    pub fn active_at_span(&self) -> Option<(usize, usize, String)> {
        let cursor = self.composer.cursor.min(self.composer.text.len());
        let before = &self.composer.text[..cursor];
        let at_pos = before.rfind('@')?;
        // Ensure '@' is at start of input or preceded by whitespace
        if at_pos > 0 {
            let prev = before[..at_pos].chars().next_back()?;
            if !prev.is_whitespace() {
                return None;
            }
        }
        let query = &before[at_pos + 1..];
        if query.contains(char::is_whitespace) {
            return None;
        }
        Some((at_pos, cursor, query.to_string()))
    }

    pub fn at_dropdown_open(&self) -> bool {
        !self.composer.slash_dropdown_open() && self.active_at_span().is_some()
    }

    pub fn filtered_at_files(&self) -> Vec<String> {
        let Some((_, _, query)) = self.active_at_span() else {
            return Vec::new();
        };
        crate::tui::file_index::filter_files_with_virtual(&self.file_index, &query, 40)
    }

    pub fn insert_selected_at_file(&mut self) -> bool {
        let Some((at_pos, cursor, _)) = self.active_at_span() else {
            return false;
        };
        let chosen = self
            .filtered_at_files()
            .get(self.at_selected)
            .cloned();
        let Some(path) = chosen else {
            return false;
        };
        let replacement = format!("@{path} ");
        self.composer.text.replace_range(at_pos..cursor, &replacement);
        self.composer.cursor = at_pos + replacement.len();
        self.at_selected = 0;
        self.at_scroll = 0;
        true
    }

    pub fn filtered_sessions(&self) -> Vec<&SessionMeta> {
        let q = self.sessions_query.trim().to_lowercase();
        if q.is_empty() {
            return self.sessions_cache.iter().collect();
        }
        self.sessions_cache
            .iter()
            .filter(|s| {
                s.title.to_lowercase().contains(&q)
                    || s.model.to_lowercase().contains(&q)
                    || s.cwd.to_string_lossy().to_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn persist_current_session(&mut self) {
        if self.history.is_empty() {
            return;
        }
        if self.session_title.is_empty() {
            if let Some(first_user) = self
                .transcript
                .iter()
                .find_map(|i| match &i.kind {
                    TranscriptKind::UserPrompt { text, .. } => Some(text.as_str()),
                    _ => None,
                })
            {
                self.session_title = derive_session_title(first_user);
            } else {
                self.session_title = "Untitled session".to_string();
            }
        }
        let preview_turns: Vec<SavedTurn> = self
            .transcript
            .iter()
            .filter_map(|item| match &item.kind {
                TranscriptKind::UserPrompt { text, timestamp, .. } => Some(SavedTurn {
                    role: "user".into(),
                    text: text.clone(),
                    timestamp: timestamp.clone(),
                }),
                TranscriptKind::AssistantText { text, .. } => Some(SavedTurn {
                    role: "assistant".into(),
                    text: text.clone(),
                    timestamp: String::new(),
                }),
                _ => None,
            })
            .collect();

        let saved = SavedSession {
            id: self.session_id.clone(),
            title: self.session_title.clone(),
            cwd: self.cwd.clone(),
            provider_id: self.config.active_provider.clone(),
            model: self.active_model(),
            updated_at: current_timestamp(),
            updated_epoch: chrono::Utc::now().timestamp(),
            total_usage: self.total_usage,
            history: self.history.clone(),
            preview_turns,
        };
        if save_session(&saved).is_ok() {
            self.sessions_cache = list_sessions();
        }
    }

    pub fn resume_session_path(&mut self, path: &std::path::Path) {
        let Ok(s) = load_session(path) else {
            self.anim.show_toast("Could not load session", ToastLevel::Error, Duration::from_secs(2));
            return;
        };
        self.cancel_turn();
        self.session_id = s.id;
        self.session_title = s.title.clone();
        if s.cwd.is_dir() {
            self.cwd = s.cwd;
            self.file_index = crate::tui::file_index::scan_workspace_files(&self.cwd);
            self.project_memory = load_project_memory(&self.cwd);
        }
        self.total_usage = s.total_usage;
        self.history = s.history;
        self.context_tokens = estimate_context_tokens(&self.history);
        self.transcript.clear();
        for t in s.preview_turns {
            if t.role == "user" {
                self.push_item(TranscriptKind::UserPrompt {
                    text: t.text,
                    timestamp: t.timestamp,
                    attached_summary: None,
                });
            } else {
                self.push_item(TranscriptKind::AssistantText {
                    text: t.text,
                    streaming: false,
                });
            }
        }
        self.view = ViewMode::Chat;
        self.scroll_from_bottom = 0;
        self.modal = ActiveModal::None;
        self.anim.show_toast(
            format!("Resumed: {}", s.title),
            ToastLevel::Success,
            Duration::from_secs(2),
        );
    }

    pub fn resume_latest_session(&mut self) {
        if let Some(latest) = self.sessions_cache.first().cloned() {
            self.resume_session_path(&latest.path);
        }
    }

    pub fn delete_selected_session(&mut self) {
        let target = self
            .filtered_sessions()
            .get(self.sessions_selected)
            .map(|s| s.path.clone());
        if let Some(p) = target {
            let _ = delete_session(&p);
            self.sessions_cache = list_sessions();
            let len = self.filtered_sessions().len();
            if self.sessions_selected >= len && len > 0 {
                self.sessions_selected = len - 1;
            }
        }
    }

    pub fn undo_snapshot_at(&mut self, idx: usize) {
        if let Some(snap) = self.snapshots.get_mut(idx) {
            match snap.revert() {
                Ok(msg) => {
                    self.anim.show_toast(msg.clone(), ToastLevel::Success, Duration::from_secs(2));
                    if self.modal == ActiveModal::None {
                        self.log_slash_echo("/undo", msg);
                    }
                }
                Err(e) => {
                    self.anim.show_toast(e.clone(), ToastLevel::Warn, Duration::from_secs(2));
                    if self.modal == ActiveModal::None {
                        self.log_slash_echo("/undo", e);
                    }
                }
            }
        } else {
            self.log_slash_echo("/undo", "Nothing to undo in this session.");
        }
    }

    pub fn prune_tool_outputs(&mut self) {
        let mut saved_chars = 0usize;
        for m in &mut self.history {
            if matches!(m.role, crate::agent::message::Role::Tool) && m.content.len() > 240 {
                saved_chars += m.content.len() - 60;
                m.content = format!(
                    "{}… [pruned by /context]",
                    &m.content[..m.content.floor_char_boundary(60)]
                );
            }
        }
        self.context_tokens = estimate_context_tokens(&self.history);
        let est = estimate_tokens_from_chars(saved_chars);
        self.anim.show_toast(
            format!("Pruned ~{est} tokens of old tool outputs"),
            ToastLevel::Success,
            Duration::from_secs(2),
        );
    }

    pub fn toggle_item_by_id(&mut self, id: u64) {
        for item in &mut self.transcript {
            if item.id == id {
                match &mut item.kind {
                    TranscriptKind::ToolGroup { expanded, .. } => {
                        *expanded = !*expanded;
                        item.touch();
                    }
                    TranscriptKind::Thinking { expanded, .. } => {
                        *expanded = !*expanded;
                        item.touch();
                    }
                    _ => {}
                }
                break;
            }
        }
    }

    pub fn open_commit_modal(&mut self) {
        self.modal = ActiveModal::Commit;
        self.last_slash_opened = Some("/commit".into());
        self.anim.trigger_modal_open();
        self.start_commit_draft();
    }

    pub fn start_commit_draft(&mut self) {
        self.commit = CommitModalState {
            message: String::new(),
            loading: true,
            error: None,
        };
        let (diff, recent_log) = match get_staged_diff(&self.cwd) {
            Ok(pair) => pair,
            Err(e) => {
                self.commit.loading = false;
                self.commit.error = Some(e);
                return;
            }
        };
        if diff.trim().is_empty() {
            self.commit.loading = false;
            self.commit.error = Some(
                "No staged changes found. Press 's' to stage all (git add -A) and draft a commit message."
                    .to_string(),
            );
            return;
        }
        let preset = self.active_provider_preset();
        let (api_key, _) = resolve_key(&self.config, preset.id);
        if preset.requires_key && api_key.is_none() {
            self.commit.loading = false;
            self.commit.error = Some("No API key configured. Run /providers first.".into());
            return;
        }
        let model = self
            .config
            .fast_model
            .clone()
            .unwrap_or_else(|| self.active_model());
        let runtime = ProviderRuntime {
            provider_id: preset.id.to_string(),
            api_style: preset.api_style,
            base_url: self.config.effective_base_url(preset.id),
            api_key,
            model,
            max_output_tokens: 256,
            thinking_enabled: false,
            rate_limit: RateLimitPolicy::for_provider(
                preset.id,
                self.config.prevent_rate_limits,
                self.config.resume_on_rate_limit,
                self.config.requests_per_minute,
            ),
        };
        spawn_generate_commit_message(runtime, diff, recent_log, self.app_tx.clone());
    }

    pub fn stage_all_and_draft_commit(&mut self) {
        match stage_all(&self.cwd) {
            Ok(()) => self.start_commit_draft(),
            Err(e) => {
                self.commit.loading = false;
                self.commit.error = Some(e);
            }
        }
    }

    pub fn execute_staged_commit(&mut self) {
        if self.commit.loading || self.commit.message.trim().is_empty() {
            return;
        }
        let msg = self.commit.message.clone();
        match commit_with_message(&self.cwd, &msg) {
            Ok(out) => {
                self.modal = ActiveModal::None;
                self.log_slash_echo("/commit", out.lines().next().unwrap_or("Committed!"));
                self.anim.show_toast("Committed!", ToastLevel::Success, Duration::from_secs(2));
            }
            Err(e) => {
                self.commit.error = Some(e);
            }
        }
    }

    pub fn trigger_mcp_probe(&mut self) {
        let servers = self.config.mcp_servers.clone();
        if servers.is_empty() {
            self.mcp_statuses.clear();
            self.mcp_probing = false;
            return;
        }
        self.mcp_probing = true;
        let tx = self.app_tx.clone();
        tokio::spawn(async move {
            let mut results = Vec::with_capacity(servers.len());
            for s in servers {
                results.push(probe_mcp_server(s).await);
            }
            let _ = tx.send(AppEvent::McpProbed(results));
        });
    }

    pub fn detect_verify_command(&self) -> Option<String> {
        if let Some(ref custom) = self.config.verify_command {
            if !custom.trim().is_empty() {
                return Some(custom.clone());
            }
        }
        if self.cwd.join("Cargo.toml").is_file() {
            Some("cargo check --tests".to_string())
        } else if self.cwd.join("package.json").is_file() {
            Some("npm test".to_string())
        } else if self.cwd.join("pyproject.toml").is_file() {
            Some("pytest".to_string())
        } else {
            None
        }
    }

    pub fn spawn_verify_check(&self, cmd: String) {
        let cwd = self.cwd.clone();
        let tx = self.app_tx.clone();
        tokio::spawn(async move {
            let out = if cfg!(windows) {
                tokio::process::Command::new("powershell.exe")
                    .args(["-NoProfile", "-NonInteractive", "-Command", &cmd])
                    .current_dir(&cwd)
                    .output()
                    .await
            } else {
                tokio::process::Command::new("sh")
                    .args(["-c", &cmd])
                    .current_dir(&cwd)
                    .output()
                    .await
            };
            match out {
                Ok(o) => {
                    let stdout = String::from_utf8_lossy(&o.stdout);
                    let stderr = String::from_utf8_lossy(&o.stderr);
                    let combined = format!("{stdout}\n{stderr}").trim().to_string();
                    let _ = tx.send(AppEvent::VerifyFinished {
                        passed: o.status.success(),
                        output: combined,
                        cmd,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::VerifyFinished {
                        passed: false,
                        output: format!("Failed to run verify command: {e}"),
                        cmd,
                    });
                }
            }
        });
    }

    pub fn fork_current_session(&mut self, from_checkpoint: Option<usize>) {
        if let Some(idx) = from_checkpoint {
            if let Some(cp) = self.checkpoints.get(idx).cloned() {
                self.history.truncate(cp.history_len);
                self.transcript.truncate(cp.transcript_len);
            }
        }
        self.session_id = format!("{}_fork", new_session_id());
        self.session_title = format!("{} (fork)", self.session_title.trim());
        self.persist_current_session();
        self.modal = ActiveModal::None;
        self.log_slash_echo("/fork", format!("Forked new session: {}", self.session_id));
        self.anim.show_toast("Forked session branch!", ToastLevel::Success, Duration::from_secs(2));
    }

    pub fn rewind_to_checkpoint(&mut self, idx: usize) {
        let Some(cp) = self.checkpoints.get(idx).cloned() else {
            return;
        };
        self.history.truncate(cp.history_len);
        self.transcript.truncate(cp.transcript_len);
        self.checkpoints.truncate(idx);
        // Revert snapshots created after checkpoint
        while self.snapshots.len() > cp.snapshot_len {
            if let Some(mut snap) = self.snapshots.pop() {
                let _ = snap.revert();
            }
        }
        self.context_tokens = estimate_context_tokens(&self.history);
        self.modal = ActiveModal::None;
        self.log_slash_echo("/rewind", format!("Rewound to [{}] {}", cp.timestamp, cp.preview));
    }

    pub fn send_programmatic_prompt(&mut self, prompt: String) {
        self.composer.text = prompt;
        self.composer.cursor = self.composer.text.len();
        self.submit_composer();
    }

    pub fn pop_queued_message(&mut self) {
        if let Some((text, imgs)) = self.queued_messages.pop_back() {
            if self.composer.text.is_empty() {
                self.composer.text = text;
                self.composer.cursor = self.composer.text.len();
            } else {
                self.composer.text.push('\n');
                self.composer.text.push_str(&text);
                self.composer.cursor = self.composer.text.len();
            }
            self.pending_images.extend(imgs);
            self.anim.show_toast("Popped queued message", ToastLevel::Info, Duration::from_secs(2));
        }
    }

    pub fn copy_last_assistant(&mut self) {
        let Some(text) = self.transcript.iter().rev().find_map(|item| match &item.kind {
            TranscriptKind::AssistantText { text, .. } if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        }) else {
            self.anim.show_toast("No assistant message to copy", ToastLevel::Warn, Duration::from_secs(2));
            return;
        };
        match crate::tui::clipboard::copy_text_to_clipboard(&text) {
            Ok(()) => {
                let chars = text.chars().count();
                self.anim.show_toast(
                    format!("Copied reply ({chars} chars)"),
                    ToastLevel::Success,
                    Duration::from_secs(2),
                );
            }
            Err(e) => {
                self.anim.show_toast(e, ToastLevel::Error, Duration::from_secs(2));
            }
        }
    }

    pub fn copy_last_code_block(&mut self, idx_1based: usize) {
        let Some(text) = self.transcript.iter().rev().find_map(|item| match &item.kind {
            TranscriptKind::AssistantText { text, .. } if text.contains("```") => Some(text.clone()),
            _ => None,
        }) else {
            self.anim.show_toast("No fenced code block found", ToastLevel::Warn, Duration::from_secs(2));
            return;
        };
        let blocks = crate::tui::clipboard::extract_code_blocks(&text);
        if blocks.is_empty() {
            self.anim.show_toast("No fenced code block found", ToastLevel::Warn, Duration::from_secs(2));
            return;
        }
        let target_idx = idx_1based.saturating_sub(1).min(blocks.len() - 1);
        let code = &blocks[target_idx];
        match crate::tui::clipboard::copy_text_to_clipboard(code) {
            Ok(()) => {
                let lines = code.lines().count();
                self.anim.show_toast(
                    format!("Copied code block #{}/{} ({lines} lines)", target_idx + 1, blocks.len()),
                    ToastLevel::Success,
                    Duration::from_secs(2),
                );
            }
            Err(e) => {
                self.anim.show_toast(e, ToastLevel::Error, Duration::from_secs(2));
            }
        }
    }

    pub fn edit_last_prompt(&mut self) {
        if self.is_working {
            self.anim.show_toast("Cancel the running turn first (Esc)", ToastLevel::Warn, Duration::from_secs(2));
            return;
        }
        let Some(last_prompt) = self.transcript.iter().rev().find_map(|item| match &item.kind {
            TranscriptKind::UserPrompt { text, .. } => Some(text.clone()),
            _ => None,
        }) else {
            self.log_slash_echo("/edit", "No previous prompt to edit.");
            return;
        };
        if !self.checkpoints.is_empty() {
            let idx = self.checkpoints.len() - 1;
            let cp = self.checkpoints[idx].clone();
            self.history.truncate(cp.history_len);
            self.transcript.truncate(cp.transcript_len);
            self.checkpoints.truncate(idx);
            while self.snapshots.len() > cp.snapshot_len {
                if let Some(mut snap) = self.snapshots.pop() {
                    let _ = snap.revert();
                }
            }
            self.context_tokens = estimate_context_tokens(&self.history);
        }
        self.composer.text = last_prompt;
        self.composer.cursor = self.composer.text.len();
        self.anim.show_toast("Loaded last prompt for editing", ToastLevel::Info, Duration::from_secs(2));
    }

    pub fn open_palette_modal(&mut self) {
        self.palette_query.clear();
        self.palette_selected = 0;
        self.modal = ActiveModal::Palette;
        self.anim.trigger_modal_open();
    }

    pub fn attach_image(&mut self, img: ImageAttachment) {
        let label = img.label.clone();
        let src = img.source_desc.clone();
        let kb = crate::tui::clipboard::format_bytes(img.bytes_len);
        self.pending_images.push(img);
        self.next_image_id += 1;
        // Insert inline highlighted `[Image N]` token at cursor with spacing
        let prefix = if self.composer.cursor > 0
            && !self.composer.text[..self.composer.cursor].ends_with([' ', '\n'])
        {
            " "
        } else {
            ""
        };
        self.composer.insert_str(&format!("{prefix}{label} "));
        self.anim.show_toast(
            format!("Attached {label} ({src}, {kb})"),
            ToastLevel::Success,
            Duration::from_secs(2),
        );
    }

    pub fn remove_last_image(&mut self) {
        if let Some(removed) = self.pending_images.pop() {
            let token_space = format!("{} ", removed.label);
            if self.composer.text.contains(&token_space) {
                self.composer.text = self.composer.text.replacen(&token_space, "", 1);
            } else {
                self.composer.text = self.composer.text.replacen(&removed.label, "", 1);
            }
            self.composer.cursor = self.composer.cursor.min(self.composer.text.len());
            self.anim.show_toast(
                format!("Removed {}", removed.label),
                ToastLevel::Info,
                Duration::from_millis(1400),
            );
        }
    }

    pub fn live_tok_per_sec(&self) -> Option<f32> {
        let start = self.first_token_at.or(self.turn_started_at)?;
        let secs = start.elapsed().as_secs_f32();
        if secs < 0.25 || self.streamed_chars == 0 {
            return None;
        }
        let est = estimate_tokens_from_chars(self.streamed_chars) as f32;
        Some(est / secs)
    }

    pub fn active_cd_arg(&self) -> Option<(usize, &str)> {
        let text = self.composer.text.as_str();
        if let Some(rest) = text.strip_prefix("/cd ") {
            Some((4, rest))
        } else if let Some(rest) = text.strip_prefix("/cwd ") {
            Some((5, rest))
        } else {
            None
        }
    }

    pub fn cd_dropdown_open(&self) -> bool {
        !self.composer.text.contains('\n') && self.active_cd_arg().is_some()
    }

    pub fn cd_completions(&self) -> Vec<String> {
        let Some((_, arg)) = self.active_cd_arg() else {
            return Vec::new();
        };
        crate::tui::file_index::list_dir_completions(&self.cwd, arg, 60)
    }

    pub fn complete_selected_cd(&mut self) -> bool {
        let Some((prefix_len, _)) = self.active_cd_arg() else {
            return false;
        };
        let list = self.cd_completions();
        let Some(chosen) = list.get(self.cd_selected).cloned() else {
            return false;
        };
        let prefix = self.composer.text[..prefix_len].to_string();
        let formatted = if chosen.contains(' ') {
            format!("\"{chosen}\"")
        } else {
            chosen
        };
        self.composer.text = format!("{prefix}{formatted}");
        self.composer.cursor = self.composer.text.len();
        self.cd_selected = 0;
        self.cd_scroll = 0;
        true
    }

    pub fn submit_composer(&mut self) {
        if self.composer.slash_dropdown_open() {
            let matches = self.composer.filtered_slash();
            if let Some(cmd) = matches.get(self.composer.slash_selected) {
                let name = cmd.name.to_string();
                if name == "/cd" {
                    // Open subfolder picker right away instead of immediately executing bare /cd
                    self.composer.text = "/cd ".to_string();
                    self.composer.cursor = self.composer.text.len();
                    self.cd_selected = 0;
                    self.cd_scroll = 0;
                    return;
                }
                self.composer.clear();
                self.execute_slash(&name);
                return;
            }
        }

        if self.cd_dropdown_open() {
            let list = self.cd_completions();
            if let Some(chosen) = list.get(self.cd_selected).cloned() {
                let prefix = self.composer.text[..self.active_cd_arg().map(|(p, _)| p).unwrap_or(4)]
                    .trim()
                    .to_string();
                self.composer.clear();
                self.cd_selected = 0;
                self.cd_scroll = 0;
                self.execute_slash(&format!("{prefix} {chosen}"));
                return;
            }
        }

        if self.at_dropdown_open() && self.insert_selected_at_file() {
            return;
        }

        let input = self.composer.text.trim().to_string();
        if input.is_empty() && self.pending_images.is_empty() {
            return;
        }

        // Save prompt history
        if !input.is_empty() && self.composer.history.last().map(|s| s.as_str()) != Some(input.as_str()) {
            self.composer.history.push(input.clone());
        }
        self.composer.clear();

        if input.starts_with('/') && self.pending_images.is_empty() {
            self.execute_slash(&input);
            return;
        }

        if self.is_working {
            let queued_images = std::mem::take(&mut self.pending_images);
            let qcount = self.queued_messages.len() + 1;
            self.queued_messages.push_back((input, queued_images));
            self.anim.show_toast(
                format!("Queued follow-up (#{qcount}) — alt+q to pop"),
                ToastLevel::Info,
                Duration::from_secs(2),
            );
            return;
        }

        let preset = self.active_provider_preset();
        let (api_key, _) = resolve_key(&self.config, preset.id);
        if preset.requires_key && api_key.is_none() {
            self.open_providers_modal(Some(format!(
                "Add an API key for {} (or set {}) to start chatting.",
                preset.display_name, preset.env_var
            )));
            return;
        }

        let images = std::mem::take(&mut self.pending_images);
        let attached_summary = if images.is_empty() {
            None
        } else if images.len() == 1 {
            let im = &images[0];
            Some(format!(
                "1 media attached ({}, {}, {})",
                im.source_desc,
                crate::tui::clipboard::format_bytes(im.bytes_len),
                im.mime_type
            ))
        } else {
            let total: usize = images.iter().map(|i| i.bytes_len).sum();
            Some(format!(
                "{} media attached ({})",
                images.len(),
                crate::tui::clipboard::format_bytes(total)
            ))
        };

        // Expand `@file`, `@git`, `@staged`, and `@errors` references directly into LLM payload
        let mut llm_prompt = input.clone();
        let mentions = crate::tui::file_index::extract_file_mentions(&input);
        let mut attached_files_ctx = String::new();
        for rel in mentions {
            match rel.as_str() {
                "git" => {
                    if let Ok(out) = std::process::Command::new("git")
                        .args(["status", "-s"])
                        .current_dir(&self.cwd)
                        .output()
                    {
                        let status = String::from_utf8_lossy(&out.stdout);
                        let diff_out = std::process::Command::new("git")
                            .args(["diff"])
                            .current_dir(&self.cwd)
                            .output()
                            .ok()
                            .map(|d| String::from_utf8_lossy(&d.stdout).to_string())
                            .unwrap_or_default();
                        let cap = 16 * 1024;
                        let body = if diff_out.len() > cap {
                            format!("{}…[truncated]", &diff_out[..diff_out.floor_char_boundary(cap)])
                        } else {
                            diff_out
                        };
                        attached_files_ctx.push_str(&format!("\n\n--- @git status & diff ---\n{status}\n{body}\n--- End @git ---"));
                    }
                }
                "staged" => {
                    if let Ok(out) = std::process::Command::new("git")
                        .args(["diff", "--cached"])
                        .current_dir(&self.cwd)
                        .output()
                    {
                        let body = String::from_utf8_lossy(&out.stdout);
                        let cap = 16 * 1024;
                        let clipped = if body.len() > cap {
                            &body[..body.floor_char_boundary(cap)]
                        } else {
                            &body
                        };
                        attached_files_ctx.push_str(&format!("\n\n--- @staged diff ---\n{clipped}\n--- End @staged ---"));
                    }
                }
                "errors" => {
                    if let Some(ref err_out) = self.last_failed_bash_output {
                        attached_files_ctx.push_str(&format!("\n\n--- @errors (last failed command) ---\n{err_out}\n--- End @errors ---"));
                    }
                }
                _ => {
                    let full = self.cwd.join(&rel);
                    if full.is_file() {
                        if let Ok(content) = std::fs::read_to_string(&full) {
                            let cap = 16 * 1024;
                            let body = if content.len() > cap {
                                format!("{}...\n[truncated at 16KB]", &content[..content.floor_char_boundary(cap)])
                            } else {
                                content
                            };
                            attached_files_ctx.push_str(&format!("\n\n--- Referenced file: {rel} ---\n{body}\n--- End {rel} ---"));
                        }
                    }
                }
            }
        }
        if !attached_files_ctx.is_empty() {
            llm_prompt.push_str(&attached_files_ctx);
        }

        // Smart model routing: auto-use vision_model when images are attached
        let routed_model = if !images.is_empty() {
            if let Some(ref vm) = self.config.vision_model {
                self.anim.show_toast(
                    format!("Vision route → {vm}"),
                    ToastLevel::Info,
                    Duration::from_millis(1600),
                );
                vm.clone()
            } else {
                self.active_model()
            }
        } else {
            self.active_model()
        };

        self.view = ViewMode::Chat;
        self.scroll_from_bottom = 0;
        self.last_turn_usage = Usage::default();
        self.turn_started_at = Some(Instant::now());
        self.first_token_at = None;
        self.streamed_chars = 0;
        self.turn_edited_files = false;
        let ts_now = current_timestamp();
        self.checkpoints.push(CheckpointEntry {
            timestamp: ts_now.clone(),
            preview: input.lines().next().unwrap_or("").chars().take(48).collect(),
            history_len: self.history.len(),
            transcript_len: self.transcript.len(),
            snapshot_len: self.snapshots.len(),
        });

        self.push_item(TranscriptKind::UserPrompt {
            text: if input.is_empty() {
                "[Image attached]".to_string()
            } else {
                input
            },
            timestamp: ts_now,
            attached_summary,
        });

        // Build or update system prompt at index 0 (with project memory HYDRA.md / AGENTS.md / CLAUDE.md)
        let sys_prompt = build_system_prompt(
            &self.cwd,
            self.config.permission_mode,
            &routed_model,
            self.project_memory.as_ref(),
        );
        if let Some(first) = self.history.first_mut() {
            if matches!(first.role, crate::agent::message::Role::System) {
                first.content = sys_prompt;
            } else {
                self.history.insert(0, ChatMessage::system(sys_prompt));
            }
        } else {
            self.history.push(ChatMessage::system(sys_prompt));
        }

        self.history.push(ChatMessage::user_with_images(llm_prompt, images));
        self.context_tokens = estimate_context_tokens(&self.history);

        self.current_turn_id += 1;
        let cancel = CancellationToken::new();
        self.cancel_token = Some(cancel.clone());
        self.is_working = true;

        let runtime = ProviderRuntime {
            provider_id: preset.id.to_string(),
            api_style: preset.api_style,
            base_url: self.config.effective_base_url(preset.id),
            api_key,
            model: routed_model,
            max_output_tokens: self.config.max_output_tokens,
            thinking_enabled: self.config.thinking_enabled,
            rate_limit: RateLimitPolicy::for_provider(
                preset.id,
                self.config.prevent_rate_limits,
                self.config.resume_on_rate_limit,
                self.config.requests_per_minute,
            ),
        };

        let mcp_tools: Vec<McpToolInfo> = self
            .mcp_statuses
            .iter()
            .flat_map(|s| s.tools.iter().cloned())
            .collect();
        let project_trusted = self.config.is_project_trusted(&self.cwd);

        spawn_agent_turn(
            AgentTurnParams {
                _turn_id: self.current_turn_id,
                runtime,
                fast_model: self.config.fast_model.clone(),
                cwd: self.cwd.clone(),
                mode: self.config.permission_mode,
                history: self.history.clone(),
                session_allowed_tools: self.allowed_tools.clone(),
                cancel,
                mcp_servers: self.config.mcp_servers.clone(),
                mcp_tools,
                hooks: self.config.hooks.clone(),
                project_settings: self.project_settings.clone(),
                project_trusted,
                scrub_secrets: self.config.scrub_secrets,
                auto_compact: self.config.auto_compact,
                auto_compact_threshold: self.config.auto_compact_threshold,
                context_window: self.config.context_window,
                max_steps: crate::agent::MAX_AGENT_STEPS,
            },
            self.app_tx.clone(),
        );
    }

    pub fn execute_slash(&mut self, raw: &str) {
        let mut parts = raw.trim().splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("").to_lowercase();
        let arg = parts.next().unwrap_or("").trim();

        match cmd.as_str() {
            "/providers" | "/keys" | "/api" => {
                self.open_providers_modal(None);
            }
            "/import" => {
                let target_path = if !arg.is_empty() {
                    Some(PathBuf::from(crate::config::import::strip_quotes(arg)))
                } else {
                    crate::config::import::find_latest_downloads_config()
                };
                match target_path {
                    Some(path) => {
                        match crate::config::import::import_hydra_mobile_config(&mut self.config, &path) {
                            Ok(summary) => {
                                let _ = self.config.save();
                                self.provider_modal = ProviderModalState::new(&self.config);
                                let msg = format!("Imported {} ({})", path.file_name().unwrap_or_default().to_string_lossy(), summary.format_short());
                                self.log_slash_echo("/import", msg);
                                self.anim.show_toast(
                                    format!("Imported {} keys → {}", summary.imported_keys.len(), summary.active_model),
                                    ToastLevel::Success,
                                    Duration::from_secs(3),
                                );
                            }
                            Err(e) => {
                                self.log_slash_echo("/import", format!("Import failed: {e}"));
                                self.anim.show_toast("Import failed", ToastLevel::Error, Duration::from_secs(3));
                            }
                        }
                    }
                    None => {
                        self.log_slash_echo(
                            "/import",
                            "Usage: /import \"C:\\path\\to\\hydra-config.json\" (no hydra-config*.json found in Downloads)",
                        );
                    }
                }
            }
            "/model" | "/models" => {
                if !arg.is_empty() {
                    let pid = self.config.active_provider.clone();
                    self.config.set_provider_model(&pid, arg.to_string());
                    let _ = self.config.save();
                    self.log_slash_echo(raw, format!("Switched model to {arg}"));
                    self.anim.show_toast(format!("Model → {arg}"), ToastLevel::Success, Duration::from_secs(2));
                } else {
                    self.open_model_modal();
                }
            }
            "/config" | "/settings" => {
                self.config_search.clear();
                self.config_selected_idx = 0;
                self.modal = ActiveModal::Config;
                self.last_slash_opened = Some("/config".into());
                self.anim.trigger_modal_open();
            }
            "/verbosity" | "/v" => {
                self.config.verbosity = match arg.to_lowercase().as_str() {
                    "high" | "verbose" | "full" => Verbosity::High,
                    "med" | "medium" | "summary" => Verbosity::Medium,
                    "low" | "compact" | "quiet" => Verbosity::Low,
                    _ => self.config.verbosity.toggle(),
                };
                let _ = self.config.save();
                self.log_slash_echo(
                    "/verbosity",
                    format!("Verbosity set to {}", self.config.verbosity.label()),
                );
            }
            "/mode" | "/perm" | "/permissions" => {
                self.config.permission_mode = match arg.to_lowercase().as_str() {
                    "ask" => PermissionMode::Ask,
                    "auto" => PermissionMode::Auto,
                    "turbo" => PermissionMode::Turbo,
                    "plan" => PermissionMode::Plan,
                    _ => self.config.permission_mode.next(),
                };
                let _ = self.config.save();
                self.log_slash_echo(
                    "/mode",
                    format!(
                        "Permission mode → {} ({})",
                        self.config.permission_mode.label(),
                        self.config.permission_mode.description()
                    ),
                );
            }
            "/thinking" => {
                self.config.thinking_enabled = !self.config.thinking_enabled;
                let _ = self.config.save();
                self.log_slash_echo(
                    "/thinking",
                    if self.config.thinking_enabled {
                        "Thinking blocks enabled"
                    } else {
                        "Thinking blocks hidden"
                    },
                );
            }
            "/sessions" | "/resume" | "/history" => {
                self.sessions_cache = list_sessions();
                self.sessions_query.clear();
                self.sessions_selected = 0;
                self.modal = ActiveModal::Sessions;
                self.last_slash_opened = Some("/sessions".into());
                self.anim.trigger_modal_open();
            }
            "/diff" | "/changes" => {
                self.diff_selected = self.snapshots.len().saturating_sub(1);
                self.modal = ActiveModal::Diff;
                self.last_slash_opened = Some("/diff".into());
                self.anim.trigger_modal_open();
            }
            "/undo" | "/revert" => {
                if let Some(idx) = self.snapshots.iter().rposition(|s| !s.reverted) {
                    self.undo_snapshot_at(idx);
                } else {
                    self.log_slash_echo("/undo", "No unreverted edits to undo.");
                }
            }
            "/tasks" | "/jobs" => {
                self.tasks_selected = self.shell_tasks.len().saturating_sub(1);
                self.modal = ActiveModal::Tasks;
                self.last_slash_opened = Some("/tasks".into());
                self.anim.trigger_modal_open();
            }
            "/context" | "/ctx" => {
                self.modal = ActiveModal::Context;
                self.last_slash_opened = Some("/context".into());
                self.anim.trigger_modal_open();
            }
            "/palette" | "/cmd" => {
                self.open_palette_modal();
            }
            "/usage" | "/quota" => {
                self.modal = ActiveModal::Usage;
                self.last_slash_opened = Some("/usage".into());
                self.anim.trigger_modal_open();
            }
            "/commit" => {
                self.open_commit_modal();
            }
            "/plan" => {
                if arg.is_empty() {
                    self.modal = ActiveModal::Plan;
                    self.last_slash_opened = Some("/plan".into());
                    self.anim.trigger_modal_open();
                } else {
                    self.config.permission_mode = PermissionMode::Plan;
                    self.awaiting_plan_capture = true;
                    self.plan_steps.clear();
                    let plan_prompt = format!(
                        "Create a concise numbered implementation checklist (3-8 short steps, formatted as `1. Step...`) for this goal without editing any files:\n\n{arg}"
                    );
                    self.send_programmatic_prompt(plan_prompt);
                }
            }
            "/fork" | "/branch" => {
                self.fork_current_session(None);
            }
            "/rewind" | "/checkpoint" => {
                self.rewind_selected = self.checkpoints.len().saturating_sub(1);
                self.modal = ActiveModal::Rewind;
                self.last_slash_opened = Some("/rewind".into());
                self.anim.trigger_modal_open();
            }
            "/mcp" => {
                self.modal = ActiveModal::Mcp;
                self.last_slash_opened = Some("/mcp".into());
                self.anim.trigger_modal_open();
                self.trigger_mcp_probe();
            }
            "/verify" => {
                if !arg.is_empty() {
                    self.config.verify_command = Some(arg.to_string());
                    self.config.verify_enabled = true;
                    let _ = self.config.save();
                    self.log_slash_echo("/verify", format!("Enabled auto-verify: `{arg}`"));
                } else {
                    self.config.verify_enabled = !self.config.verify_enabled;
                    let _ = self.config.save();
                    let cmd = self.detect_verify_command().unwrap_or_else(|| "none detected".into());
                    self.log_slash_echo(
                        "/verify",
                        if self.config.verify_enabled {
                            format!("Auto-verify ON ({cmd})")
                        } else {
                            "Auto-verify OFF".to_string()
                        },
                    );
                }
            }
            "/export" => {
                let fmt = if arg.is_empty() { "md" } else { arg };
                match export_session(
                    &self.cwd,
                    &self.session_id,
                    &self.active_model(),
                    &self.transcript,
                    fmt,
                ) {
                    Ok(path) => {
                        self.log_slash_echo("/export", format!("Exported → {}", path.display()));
                        self.anim.show_toast("Exported session", ToastLevel::Success, Duration::from_secs(2));
                    }
                    Err(e) => {
                        self.log_slash_echo("/export", format!("Export failed: {e}"));
                    }
                }
            }
            "/split" | "/pane" => {
                self.split_pane = match arg.to_lowercase().as_str() {
                    "diff" => SplitPaneMode::Diff,
                    "tasks" => SplitPaneMode::Tasks,
                    "context" | "ctx" => SplitPaneMode::Context,
                    "off" | "close" | "none" => SplitPaneMode::Off,
                    _ => self.split_pane.next(),
                };
                self.log_slash_echo("/split", format!("Side pane → {}", self.split_pane.label()));
            }
            "/init" => {
                let target = self.cwd.join("HYDRA.md");
                let content = generate_hydra_md(&self.cwd);
                match std::fs::write(&target, &content) {
                    Ok(()) => {
                        self.project_memory = load_project_memory(&self.cwd);
                        self.log_slash_echo("/init", format!("Created {}", target.display()));
                        self.anim.show_toast("Generated HYDRA.md", ToastLevel::Success, Duration::from_secs(2));
                    }
                    Err(e) => {
                        self.log_slash_echo("/init", format!("Failed: {e}"));
                    }
                }
            }
            "/btw" | "/side" => {
                if arg.is_empty() {
                    self.log_slash_echo("/btw", "Usage: /btw <quick side question>");
                } else {
                    let preset = self.active_provider_preset();
                    let (api_key, _) = resolve_key(&self.config, preset.id);
                    if preset.requires_key && api_key.is_none() {
                        self.open_providers_modal(Some("Add an API key first.".into()));
                    } else {
                        let model = self
                            .config
                            .fast_model
                            .clone()
                            .unwrap_or_else(|| self.active_model());
                        self.btw = Some(BtwState {
                            question: arg.to_string(),
                            answer: String::new(),
                            loading: true,
                            error: false,
                        });
                        let runtime = ProviderRuntime {
                            provider_id: preset.id.to_string(),
                            api_style: preset.api_style,
                            base_url: self.config.effective_base_url(preset.id),
                            api_key,
                            model,
                            max_output_tokens: 512,
                            thinking_enabled: false,
                            rate_limit: RateLimitPolicy::for_provider(
                                preset.id,
                                self.config.prevent_rate_limits,
                                self.config.resume_on_rate_limit,
                                self.config.requests_per_minute,
                            ),
                        };
                        spawn_btw_query(runtime, arg.to_string(), self.app_tx.clone());
                    }
                }
            }
            "/clear" | "/new" | "/reset" => {
                self.cancel_turn();
                self.transcript.clear();
                self.history.clear();
                self.snapshots.clear();
                self.session_id = new_session_id();
                self.session_title.clear();
                self.total_usage = Usage::default();
                self.last_turn_usage = Usage::default();
                self.context_tokens = 0;
                self.scroll_from_bottom = 0;
                self.view = ViewMode::Startup;
                self.anim.show_toast("Cleared conversation", ToastLevel::Info, Duration::from_secs(2));
            }
            "/compact" => {
                let (compacted, before, after) = compact_history(&self.history, DEFAULT_KEEP_TAIL);
                if after >= before {
                    self.log_slash_echo("/compact", "Nothing to compact yet.");
                } else {
                    self.history = compacted;
                    self.context_tokens = after;
                    self.log_slash_echo(
                        "/compact",
                        format!("Compacted context: {before} → {after} est. tokens"),
                    );
                }
            }
            "/copy" | "/cp" => {
                let lower_arg = arg.to_lowercase();
                if lower_arg == "code" || lower_arg.starts_with("code ") {
                    let idx_1based: usize = lower_arg
                        .split_whitespace()
                        .nth(1)
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(1);
                    self.copy_last_code_block(idx_1based);
                } else if let Ok(idx_1based) = lower_arg.parse::<usize>() {
                    self.copy_last_code_block(idx_1based);
                } else {
                    self.copy_last_assistant();
                }
            }
            "/edit" => {
                self.edit_last_prompt();
            }
            "/trust" => {
                self.config.trust_project(&self.cwd);
                let _ = self.config.save();
                self.project_settings = ProjectSettings::load(&self.cwd);
                self.log_slash_echo(
                    "/trust",
                    format!("Trusted workspace {} for .hydra/settings.toml hooks", self.cwd.display()),
                );
                self.anim.show_toast("Workspace trusted", ToastLevel::Success, Duration::from_secs(2));
            }
            "/cwd" | "/cd" => {
                if arg.is_empty() {
                    self.log_slash_echo("/cd", self.cwd.display().to_string());
                } else {
                    let target = crate::tui::file_index::expand_cd_path(&self.cwd, arg);
                    let canonical = std::fs::canonicalize(&target).unwrap_or(target);
                    if canonical.is_dir() {
                        // Strip Windows verbatim prefix `\\?\` for clean display
                        let clean_str = canonical.to_string_lossy();
                        let clean_path = if let Some(stripped) = clean_str.strip_prefix(r"\\?\") {
                            PathBuf::from(stripped)
                        } else {
                            canonical
                        };
                        self.cwd = clean_path;
                        self.file_index = crate::tui::file_index::scan_workspace_files(&self.cwd);
                        self.project_memory = load_project_memory(&self.cwd);
                        self.custom_commands = load_custom_commands(&self.cwd);
                        self.project_settings = ProjectSettings::load(&self.cwd);
                        let mem_note = self
                            .project_memory
                            .as_ref()
                            .map(|m| format!(" (loaded {})", m.file_name))
                            .unwrap_or_default();
                        self.log_slash_echo(raw, format!("Workspace → {}{mem_note}", self.cwd.display()));
                        self.anim.show_toast(
                            format!("cd → {}", self.cwd.display()),
                            ToastLevel::Success,
                            Duration::from_secs(2),
                        );
                    } else {
                        self.log_slash_echo(raw, format!("Not a directory: {}", canonical.display()));
                    }
                }
            }
            "/status" | "/stats" => {
                let p = self.active_provider_preset();
                let src = self.active_key_status().badge();
                let note = format!(
                    "{} · {} · key:{src} · mode:{} · verbosity:{} · config:{}",
                    p.display_name,
                    self.active_model(),
                    self.config.permission_mode.label(),
                    self.config.verbosity.label(),
                    config_path().display()
                );
                self.log_slash_echo("/status", note);
            }
            "/help" | "/?" => {
                self.modal = ActiveModal::Help;
                self.last_slash_opened = Some("/help".into());
                self.anim.trigger_modal_open();
            }
            "/exit" | "/quit" | "/q" => {
                self.cancel_turn();
                self.should_quit = true;
            }
            other => {
                // Check custom `.hydra/commands/*.md` prompt templates
                if let Some(custom) = self.custom_commands.iter().find(|c| c.name == other).cloned() {
                    let expanded = interpolate_template(&custom.template, arg, &self.cwd);
                    self.log_slash_echo(other, format!("Running {} template", custom.source_label));
                    self.send_programmatic_prompt(expanded);
                } else {
                    self.log_slash_echo(other, "Unknown command. Type /help for available commands.");
                }
            }
        }
    }

    pub fn open_providers_modal(&mut self, notice: Option<String>) {
        self.provider_modal.load_selected(&self.config);
        if let Some(msg) = notice {
            self.provider_modal.status_line = Some((msg, false));
        }
        self.modal = ActiveModal::Providers;
        self.last_slash_opened = Some("/providers".into());
        self.anim.trigger_modal_open();
    }

    pub fn open_model_modal(&mut self) {
        let preset = self.active_provider_preset();
        let pid = preset.id.to_string();
        let cached = self
            .provider_modal
            .fetched_models
            .get(&pid)
            .filter(|v| !v.is_empty())
            .cloned();

        let models: Vec<String> = if let Some(ref list) = cached {
            list.iter().map(|m| m.id.clone()).collect()
        } else {
            let mut list: Vec<String> = preset
                .fallback_models
                .iter()
                .map(|s| (*s).to_string())
                .collect();
            let active = self.active_model();
            if !list.iter().any(|m| m == &active) {
                list.insert(0, active);
            }
            list
        };

        self.model_modal.query.clear();
        self.model_modal.models = models;
        self.model_modal.selected_idx = self
            .model_modal
            .models
            .iter()
            .position(|m| *m == self.active_model())
            .unwrap_or(0);
        self.modal = ActiveModal::Models;
        self.last_slash_opened = Some("/model".into());
        self.anim.trigger_modal_open();

        // Automatically fetch live /models list if not cached yet for this provider
        if cached.is_none() && !self.model_modal.fetching {
            self.trigger_fetch_models(true);
        }
    }

    pub fn close_modal(&mut self) {
        self.modal = ActiveModal::None;
        if let Some(cmd) = self.last_slash_opened.take() {
            if self.view == ViewMode::Chat {
                self.log_slash_echo(&cmd, format!("Exited {cmd} command"));
            }
        }
    }

    pub fn save_provider_modal(&mut self) {
        let preset = self.provider_modal.current_preset();
        let pid = preset.id.to_string();

        if self.provider_modal.dirty_key && !self.provider_modal.api_key_input.trim().is_empty() {
            let src = store_key(&mut self.config, &pid, &self.provider_modal.api_key_input);
            self.provider_modal.key_source = src;
            self.provider_modal.api_key_input.clear();
            self.provider_modal.dirty_key = false;
        }

        self.config
            .set_provider_base_url(&pid, self.provider_modal.base_url_input.clone());
        self.config
            .set_provider_model(&pid, self.provider_modal.model_input.clone());
        self.config.active_provider = pid.clone();

        match self.config.save() {
            Ok(()) => {
                self.provider_modal.status_line = Some((
                    format!(
                        "Saved {} ({}) → active!",
                        preset.display_name,
                        self.provider_modal.key_source.badge()
                    ),
                    true,
                ));
                self.anim.show_toast(
                    format!("Active: {} · {}", preset.short_name, self.active_model()),
                    ToastLevel::Success,
                    Duration::from_secs(3),
                );
            }
            Err(e) => {
                self.provider_modal.status_line = Some((format!("Save failed: {e}"), false));
            }
        }
    }

    pub fn delete_provider_key(&mut self) {
        let preset = self.provider_modal.current_preset();
        delete_key(&mut self.config, preset.id);
        let _ = self.config.save();
        self.provider_modal.api_key_input.clear();
        self.provider_modal.dirty_key = false;
        self.provider_modal.key_source = resolve_key(&self.config, preset.id).1;
        self.provider_modal.status_line = Some(("Removed stored key.".into(), true));
    }

    pub fn trigger_provider_test(&mut self) {
        let preset = self.provider_modal.current_preset();
        let pid = preset.id.to_string();
        let api_style = preset.api_style;
        let base_url = self.provider_modal.base_url_input.trim().to_string();
        let model = self.provider_modal.model_input.trim().to_string();
        let api_key = if !self.provider_modal.api_key_input.trim().is_empty() {
            Some(self.provider_modal.api_key_input.trim().to_string())
        } else {
            resolve_key(&self.config, &pid).0
        };

        self.provider_modal.test_state = ProviderTestState::Testing;
        self.provider_modal.status_line = Some(("Testing connection…".into(), true));
        let client = self.http_client.clone();
        let tx = self.app_tx.clone();
        tokio::spawn(async move {
            let res = test_connection(&client, api_style, &base_url, api_key.as_deref(), &model).await;
            let _ = tx.send(AppEvent::Provider(ProviderEvent::TestFinished {
                provider_id: pid,
                result: res,
            }));
        });
    }

    pub fn trigger_fetch_models(&mut self, for_active_only: bool) {
        let preset = if for_active_only {
            self.active_provider_preset()
        } else {
            self.provider_modal.current_preset()
        };
        let pid = preset.id.to_string();
        let api_style = preset.api_style;
        let base_url = if for_active_only {
            self.config.effective_base_url(&pid)
        } else {
            self.provider_modal.base_url_input.trim().to_string()
        };
        let api_key = if !for_active_only && !self.provider_modal.api_key_input.trim().is_empty() {
            Some(self.provider_modal.api_key_input.trim().to_string())
        } else {
            resolve_key(&self.config, &pid).0
        };

        if for_active_only {
            self.model_modal.fetching = true;
        } else {
            self.provider_modal.fetching_models = true;
            self.provider_modal.status_line = Some(("Fetching /models…".into(), true));
        }

        let client = self.http_client.clone();
        let tx = self.app_tx.clone();
        tokio::spawn(async move {
            let res = fetch_models(&client, api_style, &base_url, api_key.as_deref()).await;
            let _ = tx.send(AppEvent::Provider(ProviderEvent::ModelsFetched {
                provider_id: pid,
                result: res,
            }));
        });
    }

    pub fn cancel_turn(&mut self) {
        if let Some(req) = self.pending_permission.take() {
            let _ = req.respond_to.send(PermissionDecision::Deny);
        }
        if let Some(token) = self.cancel_token.take() {
            token.cancel();
        }
        self.is_working = false;
    }

    pub fn toggle_expand_all_or_latest(&mut self) {
        if !self.pending_images.is_empty() {
            self.media_expanded = !self.media_expanded;
        }
        self.tools_expanded_default = !self.tools_expanded_default;
        let target = self.tools_expanded_default;
        for item in &mut self.transcript {
            match &mut item.kind {
                TranscriptKind::ToolGroup { expanded, .. } => {
                    *expanded = target;
                    item.touch();
                }
                TranscriptKind::Thinking { expanded, .. } => {
                    *expanded = target;
                    item.touch();
                }
                _ => {}
            }
        }
        self.anim.show_toast(
            if target { "Expanded tool outputs" } else { "Collapsed tool outputs" },
            ToastLevel::Info,
            Duration::from_millis(1400),
        );
    }

    pub fn toggle_verbosity(&mut self) {
        self.config.verbosity = self.config.verbosity.toggle();
        let _ = self.config.save();
        self.anim.show_toast(
            format!("Verbosity → {}", self.config.verbosity.label()),
            ToastLevel::Info,
            Duration::from_millis(1500),
        );
    }

    pub fn cycle_permission_mode(&mut self) {
        self.config.permission_mode = self.config.permission_mode.next();
        let _ = self.config.save();
        let level = if self.config.permission_mode == PermissionMode::Turbo {
            ToastLevel::Warn
        } else {
            ToastLevel::Info
        };
        self.anim.show_toast(
            format!("Mode → {}", self.config.permission_mode.label()),
            level,
            Duration::from_millis(1500),
        );
    }

    pub fn handle_agent_event(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::TurnStarted => {
                self.is_working = true;
            }
            AgentEvent::ThinkingDelta { text } => {
                if self.first_token_at.is_none() {
                    self.first_token_at = Some(Instant::now());
                }
                self.streamed_chars += text.len();
                if let Some(last) = self.transcript.last_mut() {
                    if let TranscriptKind::Thinking {
                        text: existing,
                        done: false,
                        ..
                    } = &mut last.kind
                    {
                        existing.push_str(&text);
                        last.touch();
                        return;
                    }
                }
                self.push_item(TranscriptKind::Thinking {
                    text,
                    started_at: Instant::now(),
                    elapsed: None,
                    tokens: 0,
                    expanded: true,
                    done: false,
                });
            }
            AgentEvent::ThinkingDone { elapsed, tokens } => {
                for item in self.transcript.iter_mut().rev() {
                    if let TranscriptKind::Thinking {
                        elapsed: el,
                        tokens: tok,
                        done,
                        ..
                    } = &mut item.kind
                    {
                        if !*done {
                            *el = Some(elapsed);
                            *tok = tokens;
                            *done = true;
                            item.touch();
                            break;
                        }
                    }
                }
            }
            AgentEvent::TextDelta { text } => {
                if self.first_token_at.is_none() {
                    self.first_token_at = Some(Instant::now());
                }
                self.streamed_chars += text.len();
                if let Some(last) = self.transcript.last_mut() {
                    if let TranscriptKind::AssistantText {
                        text: existing,
                        streaming: true,
                    } = &mut last.kind
                    {
                        existing.push_str(&text);
                        last.touch();
                        return;
                    }
                }
                self.push_item(TranscriptKind::AssistantText {
                    text,
                    streaming: true,
                });
            }
            AgentEvent::ToolStarted {
                call_id,
                tool_name,
                args_preview,
                args_raw,
            } => {
                // Close any currently streaming assistant text block
                if let Some(last) = self.transcript.last_mut() {
                    if let TranscriptKind::AssistantText { streaming, .. } = &mut last.kind {
                        if *streaming {
                            *streaming = false;
                            last.touch();
                        }
                    }
                }

                if tool_name == "Bash" {
                    self.shell_tasks.push(ShellTaskEntry {
                        call_id: call_id.clone(),
                        command: args_preview.clone(),
                        started_label: current_timestamp(),
                        started_at: Instant::now(),
                        elapsed: None,
                        running: true,
                        success: false,
                        lines: Vec::new(),
                    });
                }

                let entry = ToolCallEntry {
                    call_id,
                    tool_name,
                    args_preview,
                    args_raw,
                    status: ToolStatus::Running,
                    output: String::new(),
                    diff: None,
                    started_at: Instant::now(),
                    elapsed: None,
                };

                if let Some(last) = self.transcript.last_mut() {
                    if let TranscriptKind::ToolGroup { calls, .. } = &mut last.kind {
                        calls.push(entry);
                        last.touch();
                        return;
                    }
                }

                self.push_item(TranscriptKind::ToolGroup {
                    calls: vec![entry],
                    expanded: self.tools_expanded_default,
                });
            }
            AgentEvent::ToolOutputLine { call_id, line } => {
                if let Some(t) = self.shell_tasks.iter_mut().rev().find(|t| t.call_id == call_id) {
                    if t.lines.len() >= 500 {
                        t.lines.remove(0);
                    }
                    t.lines.push(line);
                }
            }
            AgentEvent::SnapshotCreated(snap) => {
                self.turn_edited_files = true;
                self.snapshots.push(snap);
            }
            AgentEvent::ToolFinished {
                call_id,
                status,
                output,
                diff,
                elapsed,
            } => {
                if let Some(t) = self.shell_tasks.iter_mut().rev().find(|t| t.call_id == call_id) {
                    t.running = false;
                    t.success = status == ToolStatus::Success;
                    t.elapsed = Some(elapsed);
                    if !t.success {
                        self.last_failed_bash_output = Some(output.clone());
                    }
                }
                for item in self.transcript.iter_mut().rev() {
                    if let TranscriptKind::ToolGroup { calls, .. } = &mut item.kind {
                        if let Some(c) = calls.iter_mut().find(|c| c.call_id == call_id) {
                            c.status = status;
                            c.output = output;
                            c.diff = diff;
                            c.elapsed = Some(elapsed);
                            item.touch();
                            break;
                        }
                    }
                }
            }
            AgentEvent::UsageUpdate { usage } => {
                self.total_usage.add_assign(usage);
                self.last_turn_usage.add_assign(usage);
                if usage.input_tokens > 0 {
                    self.context_tokens = usage.input_tokens + usage.output_tokens;
                }
            }
            AgentEvent::RateLimitWait { wait_ms } => {
                let msg = rate_limit_notice(wait_ms);
                self.transcript.retain(|item| !matches!(&item.kind, TranscriptKind::Notice { text, .. } if is_rate_limit_notice(text)));
                self.push_item(TranscriptKind::Notice {
                    level: NoticeLevel::Warn,
                    text: msg.clone(),
                });
                self.anim.show_toast(msg, ToastLevel::Warn, Duration::from_millis(wait_ms.min(5000)));
            }
            AgentEvent::RateLimitCleared => {
                self.transcript.retain(|item| !matches!(&item.kind, TranscriptKind::Notice { text, .. } if is_rate_limit_notice(text)));
            }
            AgentEvent::Compacted { before, after, auto } => {
                let label = if auto { "Auto-compacted" } else { "Compacted" };
                let msg = format!("{label} context: {before} → {after} est. tokens");
                self.push_item(TranscriptKind::Notice {
                    level: NoticeLevel::Info,
                    text: msg.clone(),
                });
                self.anim.show_toast(msg, ToastLevel::Info, Duration::from_secs(2));
            }
            AgentEvent::SecretsScrubbed { count } => {
                self.anim.show_toast(
                    format!("Redacted {count} secret(s) before sending to LLM"),
                    ToastLevel::Warn,
                    Duration::from_secs(2),
                );
            }
            AgentEvent::PermissionNeeded(req) => {
                self.pending_permission = Some(req);
            }
            AgentEvent::TurnFinished {
                cancelled,
                history,
                allowed_tools,
                ..
            } => {
                let total_elapsed = self.turn_started_at.take().map(|s| s.elapsed());
                let gen_elapsed = self.first_token_at.take().map(|s| s.elapsed());
                self.history = history;
                self.allowed_tools = allowed_tools;
                self.finish_streaming_blocks();
                self.is_working = false;
                self.cancel_token = None;
                self.pending_permission = None;
                if self.context_tokens == 0 {
                    self.context_tokens = estimate_context_tokens(&self.history);
                }
                if cancelled {
                    self.push_item(TranscriptKind::Notice {
                        level: NoticeLevel::Warn,
                        text: "Turn cancelled.".into(),
                    });
                } else {
                    if !self.last_turn_usage.is_zero() || total_elapsed.is_some() {
                        let out_tok = self.last_turn_usage.output_tokens + self.last_turn_usage.thinking_tokens;
                        let effective_out = if out_tok > 0 {
                            out_tok
                        } else {
                            estimate_tokens_from_chars(self.streamed_chars)
                        };
                        let tok_per_sec = gen_elapsed.or(total_elapsed).and_then(|d| {
                            let s = d.as_secs_f32();
                            if s >= 0.05 && effective_out > 0 {
                                Some(effective_out as f32 / s)
                            } else {
                                None
                            }
                        });
                        self.session_requests += 1;
                        self.usage_store.record(&self.active_model(), self.last_turn_usage);
                        self.push_item(TranscriptKind::UsageSummary {
                            usage: self.last_turn_usage,
                            elapsed: total_elapsed,
                            tok_per_sec,
                            timestamp: current_timestamp(),
                        });
                    }
                    if self.awaiting_plan_capture {
                        self.awaiting_plan_capture = false;
                        if let Some(last_text) = self.transcript.iter().rev().find_map(|i| match &i.kind {
                            TranscriptKind::AssistantText { text, .. } => Some(text.clone()),
                            _ => None,
                        }) {
                            let mut steps = Vec::new();
                            for line in last_text.lines() {
                                let t = line.trim();
                                if let Some((num, rest)) = t.split_once(". ") {
                                    if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                                        steps.push((rest.trim().to_string(), false));
                                    }
                                }
                            }
                            if !steps.is_empty() {
                                self.plan_steps = steps;
                                self.modal = ActiveModal::Plan;
                                self.anim.trigger_modal_open();
                            }
                        }
                    }
                    self.anim.flash_mood(MascotMood::Happy, Duration::from_millis(1200));
                    self.persist_current_session();
                    if self.config.verify_enabled && self.turn_edited_files && self.verify_retries < 3 {
                        if let Some(cmd) = self.detect_verify_command() {
                            self.verify_retries += 1;
                            self.turn_edited_files = false;
                            self.anim.show_toast(
                                format!("Auto-verify: {cmd}"),
                                ToastLevel::Info,
                                Duration::from_secs(2),
                            );
                            self.spawn_verify_check(cmd);
                        }
                    } else if !self.turn_edited_files {
                        self.verify_retries = 0;
                    }
                }
                self.streamed_chars = 0;
                if !cancelled && !self.is_working {
                    if let Some((q_text, q_imgs)) = self.queued_messages.pop_front() {
                        self.pending_images = q_imgs;
                        self.composer.text = q_text;
                        self.composer.cursor = self.composer.text.len();
                        self.submit_composer();
                    }
                }
            }
            AgentEvent::BtwDelta { text } => {
                if let Some(ref mut btw) = self.btw {
                    btw.answer.push_str(&text);
                }
            }
            AgentEvent::BtwDone => {
                if let Some(ref mut btw) = self.btw {
                    btw.loading = false;
                }
            }
            AgentEvent::BtwError { message } => {
                if let Some(ref mut btw) = self.btw {
                    btw.loading = false;
                    btw.error = true;
                    btw.answer = message;
                }
            }
            AgentEvent::TurnError {
                message,
                history,
                allowed_tools,
                ..
            } => {
                self.history = history;
                self.allowed_tools = allowed_tools;
                self.finish_streaming_blocks();
                self.is_working = false;
                self.cancel_token = None;
                self.pending_permission = None;
                self.push_item(TranscriptKind::Notice {
                    level: NoticeLevel::Error,
                    text: message,
                });
                self.anim.flash_mood(MascotMood::Error, Duration::from_millis(1800));
            }
        }
    }

    pub fn handle_provider_event(&mut self, event: ProviderEvent) {
        match event {
            ProviderEvent::ModelsFetched {
                provider_id,
                result,
            } => {
                self.provider_modal.fetching_models = false;
                self.model_modal.fetching = false;
                match result {
                    Ok(models) => {
                        let count = models.len();
                        let ids: Vec<String> = models.iter().map(|m| m.id.clone()).collect();
                        self.provider_modal
                            .fetched_models
                            .insert(provider_id.clone(), models);
                        if provider_id == self.provider_modal.current_preset().id {
                            self.provider_modal.model_picker_open = !ids.is_empty();
                            self.provider_modal.model_picker_idx = 0;
                            self.provider_modal.status_line =
                                Some((format!("Loaded {count} models. ↑/↓ Enter to pick."), true));
                        }
                        if provider_id == self.config.active_provider && !ids.is_empty() {
                            let active = self.active_model();
                            self.model_modal.models = ids;
                            self.model_modal.selected_idx = self
                                .model_modal
                                .models
                                .iter()
                                .position(|m| *m == active)
                                .unwrap_or(0);
                        }
                    }
                    Err(e) => {
                        self.provider_modal.status_line =
                            Some((format!("Model fetch failed: {e}"), false));
                        self.anim.show_toast(
                            format!("Fetch failed: {e}"),
                            ToastLevel::Error,
                            Duration::from_secs(3),
                        );
                    }
                }
            }
            ProviderEvent::TestFinished {
                provider_id,
                result,
            } => {
                if provider_id != self.provider_modal.current_preset().id {
                    return;
                }
                match result {
                    Ok(d) => {
                        let ms = d.as_millis();
                        self.provider_modal.test_state = ProviderTestState::Ok(d);
                        self.provider_modal.status_line =
                            Some((format!("Connection OK ({ms}ms). Press Enter to save."), true));
                    }
                    Err(e) => {
                        self.provider_modal.test_state = ProviderTestState::Failed;
                        self.provider_modal.status_line = Some((format!("Test failed: {e}"), false));
                    }
                }
            }
        }
    }

    fn finish_streaming_blocks(&mut self) {
        for item in &mut self.transcript {
            match &mut item.kind {
                TranscriptKind::AssistantText { streaming, .. } if *streaming => {
                    *streaming = false;
                    item.touch();
                }
                TranscriptKind::Thinking { done, started_at, elapsed, .. } if !*done => {
                    *elapsed = Some(started_at.elapsed());
                    *done = true;
                    item.touch();
                }
                TranscriptKind::ToolGroup { calls, .. } => {
                    let mut touched = false;
                    for c in calls {
                        if c.status == ToolStatus::Running {
                            c.status = ToolStatus::Error;
                            c.elapsed = Some(c.started_at.elapsed());
                            touched = true;
                        }
                    }
                    if touched {
                        item.touch();
                    }
                }
                _ => {}
            }
        }
    }

    pub fn respond_permission(&mut self, decision: PermissionDecision) {
        if let Some(req) = self.pending_permission.take() {
            if decision == PermissionDecision::AllowSession {
                self.allowed_tools.insert(req.tool_name.clone());
            }
            let _ = req.respond_to.send(decision);
        }
    }

    pub fn filtered_model_modal(&self) -> Vec<String> {
        let q = self.model_modal.query.trim().to_lowercase();
        if q.is_empty() {
            return self.model_modal.models.clone();
        }
        self.model_modal
            .models
            .iter()
            .filter(|m| m.to_lowercase().contains(&q))
            .cloned()
            .collect()
    }
}
