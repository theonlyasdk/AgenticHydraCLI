pub mod export;
pub mod import;
pub mod project;
pub mod providers;
pub mod secrets;
pub mod sessions;
pub mod usage_store;

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::providers::default_provider_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Verbosity {
    #[default]
    High,
    Medium,
    Low,
}

impl Verbosity {
    pub fn toggle(self) -> Self {
        match self {
            Self::High => Self::Medium,
            Self::Medium => Self::Low,
            Self::Low => Self::High,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Ask,
    Auto,
    Turbo,
    Plan,
}

impl PermissionMode {
    pub fn next(self) -> Self {
        match self {
            Self::Ask => Self::Auto,
            Self::Auto => Self::Turbo,
            Self::Turbo => Self::Plan,
            Self::Plan => Self::Ask,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Auto => "auto",
            Self::Turbo => "turbo",
            Self::Plan => "plan",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Ask => "Prompt before file writes and shell commands",
            Self::Auto => "Run safe workspace edits & commands automatically",
            Self::Turbo => "Unrestricted execution with zero permission prompts",
            Self::Plan => "Read-only exploration; blocks all mutations",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelAlias {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Fallback API key stored in config.toml only when OS keyring is unavailable
    /// or user prefers file storage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Models marked failing by `/model` probe and hidden from the picker until toggled/reset.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_models: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnimationSettings {
    #[serde(default = "default_true")]
    pub mascot_blink: bool,
    #[serde(default = "default_true")]
    pub composer_shimmer: bool,
    #[serde(default = "default_true")]
    pub spinners: bool,
    #[serde(default = "default_true")]
    pub pulse: bool,
    #[serde(default = "default_true")]
    pub working_words: bool,
    #[serde(default = "default_true")]
    pub transitions: bool,
}

impl Default for AnimationSettings {
    fn default() -> Self {
        Self {
            mascot_blink: true,
            composer_shimmer: true,
            spinners: true,
            pulse: true,
            working_words: true,
            transitions: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDisplaySettings {
    #[serde(default = "default_true")]
    pub show_args: bool,
    #[serde(default = "default_true")]
    pub show_elapsed: bool,
    #[serde(default = "default_true")]
    pub show_expand_hint: bool,
    #[serde(default = "default_true")]
    pub show_output_args: bool,
    /// 0 = auto (fill terminal width), otherwise max columns for collapsed argument preview.
    #[serde(default)]
    pub arg_preview_cols: u16,
    #[serde(default = "default_max_output_lines")]
    pub max_output_lines: u16,
    #[serde(default = "default_max_diff_lines")]
    pub max_diff_lines: u16,
}

fn default_max_output_lines() -> u16 {
    24
}

fn default_max_diff_lines() -> u16 {
    40
}

impl Default for ToolDisplaySettings {
    fn default() -> Self {
        Self {
            show_args: true,
            show_elapsed: true,
            show_expand_hint: true,
            show_output_args: true,
            arg_preview_cols: 0,
            max_output_lines: default_max_output_lines(),
            max_diff_lines: default_max_diff_lines(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_provider_id")]
    pub active_provider: String,
    #[serde(default)]
    pub verbosity: Verbosity,
    #[serde(default)]
    pub tool_display: ToolDisplaySettings,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    #[serde(default = "default_true")]
    pub thinking_enabled: bool,
    #[serde(default = "default_true")]
    pub animations_enabled: bool,
    #[serde(default)]
    pub anim_parts: AnimationSettings,
    #[serde(default = "default_true")]
    pub show_timestamps: bool,
    #[serde(default = "default_true")]
    pub show_perf_metrics: bool,
    #[serde(default)]
    pub auto_expand_tools: bool,
    #[serde(default = "default_true")]
    pub relative_time: bool,
    #[serde(default = "default_max_tokens")]
    pub max_output_tokens: u32,
    #[serde(default = "default_context_window")]
    pub context_window: u64,
    /// Optional model override used automatically when prompt attaches [Image N] media.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_model: Option<String>,
    /// Optional lightweight model used for side tasks (e.g. /compact, /btw).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_model: Option<String>,
    /// Optional auto-verification command run after file edits (e.g. `cargo check --tests`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_command: Option<String>,
    #[serde(default)]
    pub verify_enabled: bool,
    /// Shared sliding-window request pacing per provider (matches Android AgenticHydra).
    #[serde(default = "default_true")]
    pub prevent_rate_limits: bool,
    /// Automatically wait and resume after HTTP 429 rate limits.
    #[serde(default = "default_true")]
    pub resume_on_rate_limit: bool,
    /// 0 follows provider default (NIM: 40, Gemini/Groq: 30, others: 60, local: unlimited).
    #[serde(default)]
    pub requests_per_minute: u32,
    /// Optional MCP stdio servers (`[[mcp_servers]]` in config.toml).
    #[serde(default)]
    pub mcp_servers: Vec<crate::agent::mcp::McpServerConfig>,
    /// Automatically compact older conversation turns when nearing context_window.
    #[serde(default = "default_true")]
    pub auto_compact: bool,
    /// Context usage percentage threshold for auto-compaction (default: 80).
    #[serde(default = "default_compact_threshold")]
    pub auto_compact_threshold: u8,
    /// Redact detected API keys, tokens, and private keys from tool outputs before sending to LLMs.
    #[serde(default = "default_true")]
    pub scrub_secrets: bool,
    /// Mask OS usernames in paths, API key previews, custom provider URLs, and cloud account IDs in errors.
    #[serde(default)]
    pub streamer_mode: bool,
    /// Global PreToolUse / PostToolUse / on_turn_complete hooks.
    #[serde(default)]
    pub hooks: crate::agent::hooks::HooksConfig,
    /// Workspace directories explicitly trusted to execute repo-local `.hydra/settings.toml` hooks.
    #[serde(default)]
    pub trusted_projects: Vec<String>,
    /// Ordered backup provider IDs used automatically when the active provider fails or exhausts 429 retries.
    #[serde(default)]
    pub fallback_providers: Vec<String>,
    /// Optional per-session token budget cap (0 = unlimited).
    #[serde(default)]
    pub session_token_budget: u64,
    /// Optional shared token budget cap per `Delegate` subagent run (0 = unlimited).
    #[serde(default)]
    pub delegate_token_budget: u64,
    /// Enable provider prompt-caching markers (e.g., Anthropic ephemeral cache_control).
    #[serde(default = "default_true")]
    pub prompt_cache_enabled: bool,
    /// Automatically resume the most recent saved session for the current folder on startup.
    #[serde(default = "default_true")]
    pub auto_resume: bool,
    /// Allow file mutating tools (`Create`, `Edit`, `MultiEdit`) outside the active workspace directory.
    #[serde(default)]
    pub allow_outside_cwd: bool,
    /// Optional model metadata aliases for custom gateways/proxies (`[model_aliases."my-id"]`).
    #[serde(default)]
    pub model_aliases: BTreeMap<String, ModelAlias>,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderOverride>,
}

fn default_true() -> bool {
    true
}

fn default_compact_threshold() -> u8 {
    80
}

fn default_max_tokens() -> u32 {
    8192
}

fn default_context_window() -> u64 {
    0
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            active_provider: default_provider_id(),
            verbosity: Verbosity::High,
            tool_display: ToolDisplaySettings::default(),
            permission_mode: PermissionMode::Ask,
            thinking_enabled: true,
            animations_enabled: true,
            anim_parts: AnimationSettings::default(),
            show_timestamps: true,
            show_perf_metrics: true,
            auto_expand_tools: false,
            relative_time: true,
            max_output_tokens: default_max_tokens(),
            context_window: default_context_window(),
            vision_model: None,
            fast_model: None,
            verify_command: None,
            verify_enabled: false,
            prevent_rate_limits: true,
            resume_on_rate_limit: true,
            requests_per_minute: 0,
            mcp_servers: Vec::new(),
            auto_compact: true,
            auto_compact_threshold: default_compact_threshold(),
            scrub_secrets: true,
            streamer_mode: false,
            hooks: crate::agent::hooks::HooksConfig::default(),
            trusted_projects: Vec::new(),
            fallback_providers: Vec::new(),
            session_token_budget: 0,
            delegate_token_budget: 0,
            prompt_cache_enabled: true,
            auto_resume: true,
            allow_outside_cwd: false,
            model_aliases: BTreeMap::new(),
            providers: BTreeMap::new(),
        }
    }
}

/// Returns `%LOCALAPPDATA%\ASDK\AgenticHydraCLI` on Windows, or XDG equivalent elsewhere.
pub fn app_data_dir() -> PathBuf {
    #[cfg(test)]
    {
        return std::env::temp_dir()
            .join(format!("hydra_test_{}", std::process::id()))
            .join("ASDK")
            .join("AgenticHydraCLI");
    }

    #[cfg(all(not(test), windows))]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            if !local_app_data.trim().is_empty() {
                return PathBuf::from(local_app_data)
                    .join("ASDK")
                    .join("AgenticHydraCLI");
            }
        }
    }

    #[cfg(not(test))]
    {
        if let Some(dirs) = directories::ProjectDirs::from("com", "ASDK", "AgenticHydraCLI") {
            return dirs.data_local_dir().to_path_buf();
        }
        PathBuf::from(".agentic-hydra-cli")
    }
}

pub fn config_path() -> PathBuf {
    app_data_dir().join("config.toml")
}

pub fn log_dir() -> PathBuf {
    app_data_dir().join("logs")
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_path();
        match std::fs::read_to_string(&path) {
            Ok(raw) => toml::from_str(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> Result<()> {
        let dir = app_data_dir();
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("failed to create config dir {}", dir.display()))?;
        let path = config_path();
        let tmp = path.with_extension("toml.tmp");
        let rendered = toml::to_string_pretty(self).context("failed to serialize config")?;
        std::fs::write(&tmp, rendered)
            .with_context(|| format!("failed to write temp config {}", tmp.display()))?;
        std::fs::rename(&tmp, &path)
            .with_context(|| format!("failed to commit config {}", path.display()))?;
        Ok(())
    }

    pub fn effective_context_window(&self, model_id: &str) -> u64 {
        if let Some(alias_win) = self
            .model_aliases
            .get(model_id)
            .and_then(|a| a.context_window)
            .filter(|&w| w > 0)
        {
            return alias_win;
        }
        if self.context_window == 0 {
            crate::config::providers::inferred_context_window(model_id)
        } else {
            self.context_window
        }
    }

    pub fn effective_base_url(&self, provider_id: &str) -> String {
        if let Some(url) = self
            .providers
            .get(provider_id)
            .and_then(|p| p.base_url.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            return url.trim_end_matches('/').to_string();
        }
        providers::find_preset(provider_id)
            .map(|p| p.default_base_url.trim_end_matches('/').to_string())
            .unwrap_or_default()
    }

    pub fn effective_model(&self, provider_id: &str) -> String {
        if let Some(model) = self
            .providers
            .get(provider_id)
            .and_then(|p| p.default_model.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            return model.to_string();
        }
        providers::find_preset(provider_id)
            .and_then(|p| p.fallback_models.first().copied())
            .unwrap_or("meta/llama-3.3-70b-instruct")
            .to_string()
    }

    pub fn set_provider_base_url(&mut self, provider_id: &str, url: String) {
        let entry = self.providers.entry(provider_id.to_string()).or_default();
        let trimmed = url.trim().trim_end_matches('/').to_string();
        let preset_default = providers::find_preset(provider_id).map(|p| p.default_base_url);
        if trimmed.is_empty() || Some(trimmed.as_str()) == preset_default {
            entry.base_url = None;
        } else {
            entry.base_url = Some(trimmed);
        }
    }

    pub fn set_provider_model(&mut self, provider_id: &str, model: String) {
        let entry = self.providers.entry(provider_id.to_string()).or_default();
        let trimmed = model.trim().to_string();
        if trimmed.is_empty() {
            entry.default_model = None;
        } else {
            entry.default_model = Some(trimmed);
        }
    }

    pub fn set_provider_config_key(&mut self, provider_id: &str, key: Option<String>) {
        let entry = self.providers.entry(provider_id.to_string()).or_default();
        entry.api_key = key.filter(|s| !s.trim().is_empty());
    }

    pub fn config_key(&self, provider_id: &str) -> Option<&str> {
        self.providers
            .get(provider_id)
            .and_then(|p| p.api_key.as_deref())
            .filter(|s| !s.trim().is_empty())
    }

    pub fn is_model_hidden(&self, provider_id: &str, model_id: &str) -> bool {
        self.providers
            .get(provider_id)
            .map(|p| p.hidden_models.iter().any(|m| m == model_id))
            .unwrap_or(false)
    }

    pub fn set_model_hidden(&mut self, provider_id: &str, model_id: &str, hidden: bool) {
        let entry = self.providers.entry(provider_id.to_string()).or_default();
        if hidden {
            if !entry.hidden_models.iter().any(|m| m == model_id) {
                entry.hidden_models.push(model_id.to_string());
            }
        } else {
            entry.hidden_models.retain(|m| m != model_id);
        }
    }

    pub fn clear_hidden_models(&mut self, provider_id: &str) {
        if let Some(entry) = self.providers.get_mut(provider_id) {
            entry.hidden_models.clear();
        }
    }

    pub fn hidden_models_count(&self, provider_id: &str) -> usize {
        self.providers
            .get(provider_id)
            .map(|p| p.hidden_models.len())
            .unwrap_or(0)
    }

    pub fn is_project_trusted(&self, cwd: &std::path::Path) -> bool {
        let needle = cwd.to_string_lossy().trim_end_matches(['\\', '/']).to_string();
        self.trusted_projects.iter().any(|p| {
            let clean = p.trim_end_matches(['\\', '/']);
            #[cfg(windows)]
            {
                clean.eq_ignore_ascii_case(&needle)
            }
            #[cfg(not(windows))]
            {
                clean == needle
            }
        })
    }

    pub fn trust_project(&mut self, cwd: &std::path::Path) {
        if !self.is_project_trusted(cwd) {
            self.trusted_projects.push(cwd.to_string_lossy().to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_toml() {
        let mut cfg = AppConfig {
            active_provider: "nvidia_nim".into(),
            permission_mode: PermissionMode::Turbo,
            verbosity: Verbosity::Low,
            ..Default::default()
        };
        cfg.set_provider_model("nvidia_nim", "deepseek-ai/deepseek-r1".into());
        let raw = toml::to_string_pretty(&cfg).unwrap();
        let parsed: AppConfig = toml::from_str(&raw).unwrap();
        assert_eq!(parsed.permission_mode, PermissionMode::Turbo);
        assert_eq!(parsed.verbosity, Verbosity::Low);
        assert_eq!(
            parsed.effective_model("nvidia_nim"),
            "deepseek-ai/deepseek-r1"
        );
    }

    #[test]
    fn permission_mode_cycles_all_four() {
        let m = PermissionMode::Ask;
        assert_eq!(m.next(), PermissionMode::Auto);
        assert_eq!(m.next().next(), PermissionMode::Turbo);
        assert_eq!(m.next().next().next(), PermissionMode::Plan);
        assert_eq!(m.next().next().next().next(), PermissionMode::Ask);
    }

    #[test]
    fn app_data_dir_contains_asdk_hydra() {
        let path = app_data_dir().to_string_lossy().to_string();
        assert!(path.contains("AgenticHydraCLI"));
        #[cfg(windows)]
        assert!(path.contains("ASDK"));
    }

    #[test]
    fn hidden_models_persist_and_reset_per_provider() {
        let mut cfg = AppConfig::default();
        cfg.set_model_hidden("nvidia_nim", "broken/model-a", true);
        cfg.set_model_hidden("nvidia_nim", "broken/model-a", true); // deduped
        cfg.set_model_hidden("nvidia_nim", "broken/model-b", true);
        assert_eq!(cfg.hidden_models_count("nvidia_nim"), 2);
        assert!(cfg.is_model_hidden("nvidia_nim", "broken/model-a"));
        assert!(!cfg.is_model_hidden("openrouter", "broken/model-a"));

        let raw = toml::to_string_pretty(&cfg).unwrap();
        let reloaded: AppConfig = toml::from_str(&raw).unwrap();
        assert!(reloaded.is_model_hidden("nvidia_nim", "broken/model-b"));

        cfg.set_model_hidden("nvidia_nim", "broken/model-a", false);
        assert_eq!(cfg.hidden_models_count("nvidia_nim"), 1);
        cfg.clear_hidden_models("nvidia_nim");
        assert_eq!(cfg.hidden_models_count("nvidia_nim"), 0);
    }
}
