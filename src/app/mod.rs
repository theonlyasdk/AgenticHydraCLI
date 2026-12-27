mod events;
mod slash;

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
use crate::agent::skills::{load_skills, SkillMeta};
use crate::agent::rate_limits::{is_rate_limit_notice, rate_limit_notice, RateLimitPolicy};
use crate::agent::snapshots::FileSnapshot;
use crate::agent::{spawn_agent_turn, spawn_btw_query, spawn_compact_llm, spawn_enhance_prompt, AgentTurnParams};
use crate::commands::custom::{interpolate_template, load_custom_commands, CustomPromptCommand};
use crate::commands::{filter_commands, SlashCommand};
use crate::config::export::export_session;
use crate::config::project::ProjectSettings;
use crate::config::providers::{find_preset, PROVIDER_PRESETS};
use crate::config::secrets::{delete_key, resolve_key, store_key, KeySource};
use crate::config::sessions::{
    delete_session, derive_session_title, latest_session_for_cwd, list_sessions, load_session,
    new_session_id, save_session, SavedSession, SavedTranscriptKind, SavedTurn, SessionMeta,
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
    Find,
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
    pub testing: bool,
    pub probe_done: usize,
    pub probe_total: usize,
    pub probe_results: HashMap<String, crate::events::ModelProbeResult>,
    pub probing_models: HashSet<String>,
    pub show_hidden: bool,
    pub probe_cancel: Option<CancellationToken>,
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
    pub exit_requested: bool,
    pub exit_deadline: Option<Instant>,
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
    pub skills: Vec<SkillMeta>,
    pub palette_query: String,
    pub palette_selected: usize,
    pub btw: Option<BtwState>,
    pub click_rows: Vec<(u16, u64)>,
    pub item_line_offsets: Vec<(u64, usize)>,
    pub total_transcript_lines: usize,
    pub find_query: String,
    pub find_selected: usize,
    pub find_prompts_only: bool,
    pub enhancing_prompt: bool,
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
    pub live_mode_tx: Option<tokio::sync::watch::Sender<PermissionMode>>,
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
        let anim = AnimState::with_parts(config.animations_enabled, config.anim_parts);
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
        let skills = load_skills(&cwd, project_settings.as_ref());

        Self {
            should_quit: false,
            exit_requested: false,
            exit_deadline: None,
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
                testing: false,
                probe_done: 0,
                probe_total: 0,
                probe_results: HashMap::new(),
                probing_models: HashSet::new(),
                show_hidden: false,
                probe_cancel: None,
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
            skills,
            palette_query: String::new(),
            palette_selected: 0,
            btw: None,
            click_rows: Vec::new(),
            item_line_offsets: Vec::new(),
            total_transcript_lines: 0,
            find_query: String::new(),
            find_selected: 0,
            find_prompts_only: false,
            enhancing_prompt: false,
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
            live_mode_tx: None,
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
        let win = self.config.effective_context_window(&self.active_model());
        if win == 0 {
            return 0;
        }
        let pct = (self.context_tokens as f64 / win as f64) * 100.0;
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

        let transcript: Vec<SavedTranscriptKind> = self
            .transcript
            .iter()
            .map(|item| SavedTranscriptKind::from_kind(&item.kind))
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
            transcript,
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
        if !s.transcript.is_empty() {
            for item in s.transcript {
                self.push_item(item.into_kind());
            }
        } else {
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

    pub fn resume_latest_session_for_cwd(&mut self) -> bool {
        let Some(latest) = latest_session_for_cwd(&self.cwd, &self.sessions_cache).cloned() else {
            return false;
        };
        let title = latest.title.clone();
        self.resume_session_path(&latest.path);
        self.anim.show_toast(
            format!("Auto-resumed: {title} (/new for fresh)"),
            ToastLevel::Info,
            Duration::from_secs(3),
        );
        true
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
            prompt_cache_enabled: self.config.prompt_cache_enabled,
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
            &self.skills,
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
            prompt_cache_enabled: self.config.prompt_cache_enabled,
            rate_limit: RateLimitPolicy::for_provider(
                preset.id,
                self.config.prevent_rate_limits,
                self.config.resume_on_rate_limit,
                self.config.requests_per_minute,
            ),
        };

        let mut fallback_runtimes = Vec::new();
        for fb_id in &self.config.fallback_providers {
            if fb_id == preset.id {
                continue;
            }
            if let Some(fb_preset) = crate::config::providers::find_preset(fb_id) {
                let (fb_key, _) = resolve_key(&self.config, fb_preset.id);
                if fb_preset.requires_key && fb_key.is_none() {
                    continue;
                }
                fallback_runtimes.push(ProviderRuntime {
                    provider_id: fb_preset.id.to_string(),
                    api_style: fb_preset.api_style,
                    base_url: self.config.effective_base_url(fb_preset.id),
                    api_key: fb_key,
                    model: self.config.effective_model(fb_preset.id),
                    max_output_tokens: self.config.max_output_tokens,
                    thinking_enabled: self.config.thinking_enabled,
                    prompt_cache_enabled: self.config.prompt_cache_enabled,
                    rate_limit: RateLimitPolicy::for_provider(
                        fb_preset.id,
                        self.config.prevent_rate_limits,
                        self.config.resume_on_rate_limit,
                        self.config.requests_per_minute,
                    ),
                });
            }
        }

        let effective_mode = self
            .project_settings
            .as_ref()
            .and_then(|p| {
                let branch = crate::config::project::current_git_branch(&self.cwd);
                p.mode_for_branch(branch.as_deref()).map(|(m, _)| m)
            })
            .unwrap_or(self.config.permission_mode);

        let mcp_tools: Vec<McpToolInfo> = self
            .mcp_statuses
            .iter()
            .flat_map(|s| s.tools.iter().cloned())
            .collect();
        let project_trusted = self.config.is_project_trusted(&self.cwd);
        let effective_context = self.config.effective_context_window(&runtime.model);

        let (mode_tx, mode_rx) = tokio::sync::watch::channel(effective_mode);
        self.live_mode_tx = Some(mode_tx);

        spawn_agent_turn(
            AgentTurnParams {
                _turn_id: self.current_turn_id,
                runtime,
                fallback_runtimes,
                fast_model: self.config.fast_model.clone(),
                cwd: self.cwd.clone(),
                mode: effective_mode,
                live_mode: Some(mode_rx),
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
                context_window: effective_context,
                max_steps: crate::agent::MAX_AGENT_STEPS,
                session_token_budget: self.config.session_token_budget,
                session_tokens_used: self.total_usage.total_tokens(),
                delegate_token_budget: self.config.delegate_token_budget,
                allow_outside_cwd: self.config.allow_outside_cwd,
                skills: self.skills.clone(),
            },
            self.app_tx.clone(),
        );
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
            .filtered_model_modal()
            .iter()
            .position(|m| *m == self.active_model())
            .unwrap_or(0);
        self.modal = ActiveModal::Models;
        self.last_slash_opened = Some("/model".into());
        self.anim.trigger_modal_open();

        // Always refresh live /models in the background (stale-while-revalidate)
        // so newly released API models appear immediately on every open.
        if !self.model_modal.fetching {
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
        self.live_mode_tx = None;
        self.is_working = false;
    }

    /// Captures any in-progress streamed assistant text into `history` when the last
    /// message expects an assistant reply (keeping API message ordering valid on resume).
    pub fn sync_partial_assistant_to_history(&mut self) {
        let Some(partial) = self.transcript.iter().rev().find_map(|i| match &i.kind {
            TranscriptKind::AssistantText { text, streaming }
                if *streaming && !text.trim().is_empty() =>
            {
                Some(text.trim_end().to_string())
            }
            _ => None,
        }) else {
            return;
        };
        let expects_assistant = matches!(
            self.history.last().map(|m| &m.role),
            Some(crate::agent::message::Role::User | crate::agent::message::Role::Tool)
        );
        if expects_assistant {
            self.history
                .push(ChatMessage::assistant(partial, Vec::new()));
        }
    }

    /// Finalizes active streaming/tool blocks, preserves partial context, and persists.
    pub fn finish_interrupted_turn_and_persist(&mut self) {
        let was_working = self.is_working;
        if let Some(req) = self.pending_permission.take() {
            let _ = req.respond_to.send(PermissionDecision::Deny);
        }
        if let Some(token) = self.cancel_token.take() {
            token.cancel();
        }
        self.sync_partial_assistant_to_history();
        self.finish_streaming_blocks();
        self.is_working = false;
        self.exit_deadline = None;
        if was_working && !self.history.is_empty() {
            self.push_item(TranscriptKind::Notice {
                level: NoticeLevel::Warn,
                text: "Exited while running — saved progress up to this point.".into(),
            });
        }
        self.persist_current_session();
    }

    /// Requests a graceful exit: if a turn is running, cancels it and waits briefly
    /// for `TurnFinished` to flush the latest tool/assistant history before quitting.
    /// Calling it a second time while exiting forces immediate save-and-exit.
    pub fn request_exit(&mut self) {
        if self.exit_requested {
            self.finish_interrupted_turn_and_persist();
            self.should_quit = true;
            return;
        }
        if !self.is_working || self.cancel_token.is_none() {
            self.finish_interrupted_turn_and_persist();
            self.should_quit = true;
            return;
        }
        self.exit_requested = true;
        self.exit_deadline = Some(Instant::now() + Duration::from_secs(3));
        if let Some(req) = self.pending_permission.take() {
            let _ = req.respond_to.send(PermissionDecision::Deny);
        }
        if let Some(token) = self.cancel_token.take() {
            token.cancel();
        }
        self.anim.show_toast(
            "Cancelling active task and saving session before exit…",
            ToastLevel::Warn,
            Duration::from_secs(3),
        );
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

    /// Propagates the current permission mode to any running agent turn and immediately
    /// resolves an in-flight permission prompt when the new mode allows or forbids it.
    pub fn sync_live_permission_mode(&mut self) {
        let mode = self.config.permission_mode;
        if let Some(ref tx) = self.live_mode_tx {
            let _ = tx.send(mode);
        }
        if let Some(ref req) = self.pending_permission {
            let mutating = crate::agent::tools::is_mutating_tool(&req.tool_name);
            let decision = match mode {
                PermissionMode::Turbo => Some(PermissionDecision::AllowOnce),
                PermissionMode::Auto => {
                    if req.tool_name == "Bash" && crate::agent::tools::is_dangerous_command(&req.preview) {
                        None
                    } else {
                        Some(PermissionDecision::AllowOnce)
                    }
                }
                PermissionMode::Plan if mutating => Some(PermissionDecision::Deny),
                _ => None,
            };
            if let Some(d) = decision {
                if let Some(req) = self.pending_permission.take() {
                    let _ = req.respond_to.send(d);
                }
            }
        }
    }

    pub fn cycle_permission_mode(&mut self) {
        self.config.permission_mode = self.config.permission_mode.next();
        let _ = self.config.save();
        self.sync_live_permission_mode();
        let level = if self.config.permission_mode == PermissionMode::Turbo {
            ToastLevel::Warn
        } else {
            ToastLevel::Info
        };
        let suffix = if self.is_working { " (applied live)" } else { "" };
        self.anim.show_toast(
            format!("Mode → {}{suffix}", self.config.permission_mode.label()),
            level,
            Duration::from_millis(1500),
        );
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
        let pid = &self.config.active_provider;
        let mut models: Vec<String> = self
            .model_modal
            .models
            .iter()
            .filter(|m| {
                let keep_for_probe = self.model_modal.testing
                    && (self.model_modal.probing_models.contains(*m)
                        || self.model_modal.probe_results.contains_key(*m));
                if !self.model_modal.show_hidden
                    && !keep_for_probe
                    && self.config.is_model_hidden(pid, m)
                {
                    return false;
                }
                q.is_empty() || m.to_lowercase().contains(&q)
            })
            .cloned()
            .collect();
        let has_vendor_prefix = models.iter().any(|m| m.contains('/'));
        if has_vendor_prefix {
            models.sort_by(|a, b| {
                let (ga, ma) = split_model_vendor(a);
                let (gb, mb) = split_model_vendor(b);
                // Put unprefixed ("other") models last.
                (ga == "other", ga.to_lowercase(), ma.to_lowercase())
                    .cmp(&(gb == "other", gb.to_lowercase(), mb.to_lowercase()))
            });
        }
        models
    }

    pub fn cancel_model_probe(&mut self) {
        if let Some(tok) = self.model_modal.probe_cancel.take() {
            tok.cancel();
        }
        self.model_modal.testing = false;
        self.model_modal.probing_models.clear();
        let _ = self.config.save();
    }

    pub fn toggle_show_hidden_models(&mut self) {
        self.model_modal.show_hidden = !self.model_modal.show_hidden;
        self.model_modal.selected_idx = 0;
        let hidden_n = self.config.hidden_models_count(&self.config.active_provider);
        let msg = if self.model_modal.show_hidden {
            format!("Showing {hidden_n} hidden model(s)")
        } else {
            format!("Hiding {hidden_n} failing model(s)")
        };
        self.anim.show_toast(msg, ToastLevel::Info, Duration::from_secs(2));
    }

    pub fn unhide_all_models(&mut self) {
        let pid = self.config.active_provider.clone();
        let count = self.config.hidden_models_count(&pid);
        self.config.clear_hidden_models(&pid);
        let _ = self.config.save();
        self.model_modal.show_hidden = false;
        self.model_modal.selected_idx = 0;
        self.anim.show_toast(
            format!("Restored {count} hidden model(s)"),
            ToastLevel::Success,
            Duration::from_secs(2),
        );
    }

    /// Pings every model listed for the active provider in parallel (bounded concurrency),
    /// expecting a real reply. Broken models are automatically hidden (toggle with `Ctrl+H`).
    pub fn trigger_test_all_models(&mut self) {
        if self.model_modal.testing {
            self.cancel_model_probe();
            self.anim.show_toast("Model test cancelled", ToastLevel::Info, Duration::from_secs(2));
            return;
        }
        let preset = self.active_provider_preset();
        let (api_key, _) = resolve_key(&self.config, preset.id);
        if preset.requires_key && api_key.is_none() {
            self.anim.show_toast(
                "Configure an API key in /providers first",
                ToastLevel::Warn,
                Duration::from_secs(3),
            );
            return;
        }
        let models = self.filtered_model_modal();
        if models.is_empty() {
            self.anim.show_toast("No models to test", ToastLevel::Info, Duration::from_secs(2));
            return;
        }

        let pid = preset.id.to_string();
        let base_url = self.config.effective_base_url(preset.id);
        let api_style = preset.api_style;
        let cancel = CancellationToken::new();
        self.model_modal.testing = true;
        self.model_modal.probe_done = 0;
        self.model_modal.probe_total = models.len();
        self.model_modal.probe_results.clear();
        self.model_modal.probing_models.clear();
        self.model_modal.probe_cancel = Some(cancel.clone());

        self.anim.show_toast(
            format!("Testing {} model(s) (20s timeout)… (Ctrl+T to cancel)", models.len()),
            ToastLevel::Info,
            Duration::from_secs(3),
        );

        let tx = self.app_tx.clone();
        tokio::spawn(async move {
            use std::sync::Arc;
            use tokio::sync::Semaphore;

            let client = build_http_client();
            let sem = Arc::new(Semaphore::new(4));
            let mut handles = Vec::with_capacity(models.len());

            for model in models {
                if cancel.is_cancelled() {
                    break;
                }
                let sem_c = Arc::clone(&sem);
                let client_c = client.clone();
                let pid_c = pid.clone();
                let base_c = base_url.clone();
                let key_c = api_key.clone();
                let cancel_c = cancel.clone();
                let tx_c = tx.clone();

                handles.push(tokio::spawn(async move {
                    let Ok(_permit) = sem_c.acquire_owned().await else {
                        return (0usize, 0usize, 0usize);
                    };
                    if cancel_c.is_cancelled() {
                        return (0, 0, 0);
                    }
                    let _ = tx_c.send(AppEvent::Provider(ProviderEvent::ModelProbeStarted {
                        provider_id: pid_c.clone(),
                        model: model.clone(),
                    }));
                    let rt = ProviderRuntime {
                        provider_id: pid_c.clone(),
                        api_style,
                        base_url: base_c,
                        api_key: key_c,
                        model: model.clone(),
                        max_output_tokens: 128,
                        thinking_enabled: false,
                        prompt_cache_enabled: false,
                        rate_limit: RateLimitPolicy::for_provider(&pid_c, false, false, 0),
                    };
                    let res = crate::agent::llm::probe_model_reply(
                        &client_c,
                        &rt,
                        Duration::from_secs(20),
                        cancel_c.clone(),
                    )
                    .await;
                    if cancel_c.is_cancelled() {
                        return (0, 0, 0);
                    }
                    let counts = match &res {
                        crate::events::ModelProbeResult::Ok(_) => (1, 0, 0),
                        crate::events::ModelProbeResult::Failed(_) => (0, 1, 0),
                        crate::events::ModelProbeResult::RateLimited(_) => (0, 0, 1),
                    };
                    let _ = tx_c.send(AppEvent::Provider(ProviderEvent::ModelProbeResult {
                        provider_id: pid_c,
                        model,
                        result: res,
                    }));
                    counts
                }));
            }

            let mut ok_count = 0usize;
            let mut failed_count = 0usize;
            let mut rate_limited_count = 0usize;
            for h in handles {
                if let Ok((o, f, r)) = h.await {
                    ok_count += o;
                    failed_count += f;
                    rate_limited_count += r;
                }
            }
            if !cancel.is_cancelled() {
                let _ = tx.send(AppEvent::Provider(ProviderEvent::ModelProbeFinished {
                    provider_id: pid,
                    ok_count,
                    failed_count,
                    rate_limited_count,
                }));
            }
        });
    }

    pub fn open_find_modal(&mut self) {
        self.find_query.clear();
        self.find_selected = 0;
        self.modal = ActiveModal::Find;
        self.last_slash_opened = Some("/find".into());
        self.anim.trigger_modal_open();
    }

    pub fn find_matches(&self) -> Vec<(u64, &'static str, String)> {
        let q = self.find_query.trim().to_lowercase();
        let mut out = Vec::new();
        for item in &self.transcript {
            let (badge, text, is_prompt) = match &item.kind {
                TranscriptKind::UserPrompt { text, .. } => ("USER", text.as_str(), true),
                TranscriptKind::AssistantText { text, .. } => ("ASST", text.as_str(), false),
                TranscriptKind::ToolGroup { calls, .. } => {
                    if self.find_prompts_only {
                        continue;
                    }
                    let summary = calls
                        .iter()
                        .map(|c| format!("{}({})", c.tool_name, c.args_preview))
                        .collect::<Vec<_>>()
                        .join(", ");
                    if q.is_empty() || summary.to_lowercase().contains(&q) {
                        let snippet: String = summary.replace('\n', " ").chars().take(72).collect();
                        out.push((item.id, "TOOL", snippet));
                    }
                    continue;
                }
                TranscriptKind::Notice { text, .. } => ("NOTE", text.as_str(), false),
                _ => continue,
            };
            if self.find_prompts_only && !is_prompt {
                continue;
            }
            if q.is_empty() || text.to_lowercase().contains(&q) {
                let first_hit = if q.is_empty() {
                    text.lines().find(|l| !l.trim().is_empty()).unwrap_or(text)
                } else {
                    text.lines()
                        .find(|l| l.to_lowercase().contains(&q))
                        .unwrap_or(text)
                };
                let snippet: String = first_hit.trim().chars().take(72).collect();
                out.push((item.id, badge, snippet));
            }
        }
        out.reverse(); // most recent matches first
        out
    }

    pub fn jump_to_transcript_item(&mut self, item_id: u64) {
        if let Some((_, line_idx)) = self.item_line_offsets.iter().find(|(id, _)| *id == item_id) {
            let target_from_bottom = self.total_transcript_lines.saturating_sub(*line_idx + 4);
            self.scroll_from_bottom = target_from_bottom.min(self.max_scroll);
        }
        self.close_modal();
    }

    pub fn trigger_enhance_prompt(&mut self) {
        if self.enhancing_prompt {
            return;
        }
        let draft = self.composer.text.trim().to_string();
        if draft.is_empty() || draft.starts_with('/') {
            self.anim.show_toast(
                "Type a draft prompt first, then press Alt+E",
                ToastLevel::Info,
                Duration::from_secs(2),
            );
            return;
        }
        let preset = self.active_provider_preset();
        let (api_key, _) = resolve_key(&self.config, preset.id);
        if preset.requires_key && api_key.is_none() {
            self.open_providers_modal(Some("Add an API key first.".into()));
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
            max_output_tokens: 1024,
            thinking_enabled: false,
            prompt_cache_enabled: self.config.prompt_cache_enabled,
            rate_limit: RateLimitPolicy::for_provider(
                preset.id,
                self.config.prevent_rate_limits,
                self.config.resume_on_rate_limit,
                self.config.requests_per_minute,
            ),
        };
        self.enhancing_prompt = true;
        self.anim.show_toast("Enhancing prompt…", ToastLevel::Info, Duration::from_secs(2));
        spawn_enhance_prompt(runtime, draft, self.cwd.clone(), self.app_tx.clone());
    }

    pub fn trigger_llm_compact(&mut self) {
        if self.history.len() <= DEFAULT_KEEP_TAIL + 2 {
            self.log_slash_echo("/compact", "Nothing to compact yet.");
            return;
        }
        let preset = self.active_provider_preset();
        let (api_key, _) = resolve_key(&self.config, preset.id);
        if preset.requires_key && api_key.is_none() {
            let (compacted, before, after) = compact_history(&self.history, DEFAULT_KEEP_TAIL);
            if after < before {
                self.history = compacted;
                self.context_tokens = after;
                self.log_slash_echo(
                    "/compact",
                    format!("Compacted context (fast): {before} → {after} est. tokens"),
                );
            } else {
                self.log_slash_echo("/compact", "Nothing to compact yet.");
            }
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
            model: model.clone(),
            max_output_tokens: 1024,
            thinking_enabled: false,
            prompt_cache_enabled: self.config.prompt_cache_enabled,
            rate_limit: RateLimitPolicy::for_provider(
                preset.id,
                self.config.prevent_rate_limits,
                self.config.resume_on_rate_limit,
                self.config.requests_per_minute,
            ),
        };
        self.anim.show_toast(
            format!("Compacting context via {model}…"),
            ToastLevel::Info,
            Duration::from_secs(3),
        );
        spawn_compact_llm(runtime, self.history.clone(), self.app_tx.clone());
    }
}

/// Splits a model ID like `google/gemma-3-12b-it` into `("google", "gemma-3-12b-it")`.
/// Models without a `/` prefix are placed under the `"other"` group.
pub fn split_model_vendor(model_id: &str) -> (&str, &str) {
    match model_id.split_once('/') {
        Some((vendor, name)) if !vendor.is_empty() && !name.is_empty() => (vendor, name),
        _ => ("other", model_id),
    }
}
