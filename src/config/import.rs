use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::Value;

use crate::config::secrets::store_key;
use crate::config::{AppConfig, PermissionMode};

#[derive(Debug, Deserialize)]
struct HydraMobileConfig {
    kind: String,
    #[serde(default)]
    version: u32,
    #[serde(default)]
    app: Option<String>,
    #[serde(default)]
    keys: BTreeMap<String, String>,
    #[serde(default)]
    settings: HydraSettings,
}

#[derive(Debug, Default, Deserialize)]
struct HydraSettings {
    #[serde(default)]
    hydra: BTreeMap<String, Value>,
    #[serde(default)]
    context: HydraContext,
    #[serde(default)]
    work: HydraWork,
}

#[derive(Debug, Default, Deserialize)]
struct HydraContext {
    #[serde(default)]
    tokens: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct HydraWork {
    #[serde(default, rename = "approvalMode")]
    approval_mode: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ImportSummary {
    pub app_version: Option<String>,
    pub active_provider: String,
    pub active_model: String,
    pub imported_keys: Vec<String>,
    pub imported_providers: Vec<String>,
    pub context_window: Option<u64>,
    pub permission_mode: Option<PermissionMode>,
}

impl ImportSummary {
    pub fn format_short(&self) -> String {
        let mut parts = Vec::new();
        if let Some(ref v) = self.app_version {
            parts.push(format!("mobile v{v}"));
        }
        parts.push(format!("{} keys", self.imported_keys.len()));
        if !self.imported_providers.is_empty() {
            parts.push(format!("providers: {}", self.imported_providers.join(", ")));
        }
        parts.push(format!("active: {} · {}", self.active_provider, self.active_model));
        if let Some(ctx) = self.context_window {
            parts.push(format!("ctx:{ctx}"));
        }
        if let Some(m) = self.permission_mode {
            parts.push(format!("mode:{}", m.label()));
        }
        parts.join(" · ")
    }
}

pub fn map_mobile_provider(raw: &str) -> Option<&'static str> {
    match raw.trim().to_uppercase().as_str() {
        "NIM" | "NVIDIA" | "NVIDIA_NIM" => Some("nvidia_nim"),
        "GEMINI" | "GOOGLE" => Some("gemini"),
        "GROQ" => Some("groq"),
        "OPENROUTER" => Some("openrouter"),
        "OPENAI" => Some("openai"),
        "ANTHROPIC" | "CLAUDE" => Some("anthropic"),
        "LLAMACPP" | "LLAMA_CPP" | "OLLAMA" | "LOCAL" | "CUSTOM" => Some("custom"),
        _ => None,
    }
}

pub fn strip_quotes(raw: &str) -> &str {
    raw.trim()
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| raw.trim().strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or_else(|| raw.trim())
}

pub fn find_latest_downloads_config() -> Option<PathBuf> {
    let profile = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()?;
    let downloads = PathBuf::from(profile).join("Downloads");
    let rd = std::fs::read_dir(downloads).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in rd.flatten() {
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();
        if name.starts_with("hydra-config") && name.ends_with(".json") {
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            if best.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true) {
                best = Some((mtime, path));
            }
        }
    }
    best.map(|(_, p)| p)
}

pub fn import_hydra_mobile_config(cfg: &mut AppConfig, path: &Path) -> Result<ImportSummary> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("Could not read config file: {}", path.display()))?;
    let parsed: HydraMobileConfig =
        serde_json::from_str(&raw).context("Invalid Hydra mobile config JSON")?;

    if parsed.kind != "hydra.config" {
        bail!(
            "Unsupported config kind '{}' (expected 'hydra.config')",
            parsed.kind
        );
    }
    if parsed.version > 1 {
        bail!("Unsupported Hydra config version {} (max supported: 1)", parsed.version);
    }

    let mut summary = apply_mobile_config(cfg, parsed, true);
    summary.active_provider = cfg.active_provider.clone();
    summary.active_model = cfg.effective_model(&cfg.active_provider);
    Ok(summary)
}

fn apply_mobile_config(
    cfg: &mut AppConfig,
    parsed: HydraMobileConfig,
    persist_keys: bool,
) -> ImportSummary {
    let mut imported_keys = Vec::new();
    let mut imported_providers = Vec::new();

    let mut record_provider = |id: &str| {
        if !imported_providers.iter().any(|p| p == id) {
            imported_providers.push(id.to_string());
        }
    };

    // 1. Import API keys safely (OS keyring with config fallback)
    for (mobile_name, raw_key) in &parsed.keys {
        if raw_key.trim().is_empty() {
            continue;
        }
        if let Some(pid) = map_mobile_provider(mobile_name) {
            if persist_keys {
                let _ = store_key(cfg, pid, raw_key);
            }
            imported_keys.push(pid.to_string());
            record_provider(pid);
        }
    }

    // 2. Import per-provider endpoints & models
    for (k, v) in &parsed.settings.hydra {
        let Some(val) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if let Some(suffix) = k.strip_prefix("endpoint_") {
            if let Some(pid) = map_mobile_provider(suffix) {
                cfg.set_provider_base_url(pid, val.to_string());
                record_provider(pid);
            }
        } else if let Some(suffix) = k.strip_prefix("model_") {
            if let Some(pid) = map_mobile_provider(suffix) {
                cfg.set_provider_model(pid, val.to_string());
                record_provider(pid);
            }
        }
    }

    // 3. Import active provider / fallback endpoint & model
    if let Some(prov_raw) = parsed.settings.hydra.get("provider").and_then(|v| v.as_str()) {
        if let Some(pid) = map_mobile_provider(prov_raw) {
            cfg.active_provider = pid.to_string();
            record_provider(pid);
        }
    }

    let active_pid = cfg.active_provider.clone();
    if let Some(ep) = parsed
        .settings
        .hydra
        .get("endpoint")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        if cfg
            .providers
            .get(&active_pid)
            .and_then(|p| p.base_url.as_ref())
            .is_none()
        {
            cfg.set_provider_base_url(&active_pid, ep.to_string());
        }
    }
    if let Some(model) = parsed
        .settings
        .hydra
        .get("model")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        cfg.set_provider_model(&active_pid, model.to_string());
    }

    // 4. Context window
    let context_window = parsed.settings.context.tokens.filter(|&t| t >= 1024);
    if let Some(ctx) = context_window {
        cfg.context_window = ctx;
    }

    // 5. Approval / permission mode
    let permission_mode = parsed
        .settings
        .work
        .approval_mode
        .as_deref()
        .map(|raw| match raw.trim().to_uppercase().as_str() {
            "FULL" | "TURBO" | "YOLO" => PermissionMode::Turbo,
            "AUTO" => PermissionMode::Auto,
            "PLAN" | "READONLY" => PermissionMode::Plan,
            _ => PermissionMode::Ask,
        });
    if let Some(mode) = permission_mode {
        cfg.permission_mode = mode;
    }

    imported_keys.sort();
    imported_providers.sort();

    ImportSummary {
        app_version: parsed.app,
        active_provider: cfg.active_provider.clone(),
        active_model: cfg.effective_model(&cfg.active_provider),
        imported_keys,
        imported_providers,
        context_window,
        permission_mode,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hydra_mobile_config_and_maps_fields() {
        let json = r#"{
            "kind": "hydra.config",
            "version": 1,
            "app": "1.3.0",
            "keys": {
                "NIM": "nvapi-fake-test-key",
                "GEMINI": "AIza-fake-test",
                "GROQ": "gsk_fake_test"
            },
            "settings": {
                "hydra": {
                    "provider": "NIM",
                    "endpoint": "https://integrate.api.nvidia.com/v1",
                    "model": "nvidia/nemotron-3-ultra-550b-a55b",
                    "endpoint_GROQ": "https://api.groq.com/openai/v1",
                    "model_GROQ": "llama-3.3-70b-versatile",
                    "endpoint_LLAMACPP": "http://10.0.0.5:1337/v1",
                    "model_LLAMACPP": "AtomicChat/qwen35-9b-Q4_K_M"
                },
                "context": { "tokens": 128000 },
                "work": { "approvalMode": "FULL" }
            }
        }"#;

        let parsed: HydraMobileConfig = serde_json::from_str(json).unwrap();
        let mut cfg = AppConfig::default();
        let summary = apply_mobile_config(&mut cfg, parsed, false);

        assert_eq!(cfg.active_provider, "nvidia_nim");
        assert_eq!(
            cfg.effective_model("nvidia_nim"),
            "nvidia/nemotron-3-ultra-550b-a55b"
        );
        assert_eq!(cfg.effective_model("groq"), "llama-3.3-70b-versatile");
        assert_eq!(
            cfg.effective_base_url("custom"),
            "http://10.0.0.5:1337/v1"
        );
        assert_eq!(cfg.effective_model("custom"), "AtomicChat/qwen35-9b-Q4_K_M");
        assert_eq!(cfg.context_window, 128_000);
        assert_eq!(cfg.permission_mode, PermissionMode::Turbo);
        assert_eq!(summary.imported_keys, vec!["gemini", "groq", "nvidia_nim"]);
    }

    #[test]
    fn strip_quotes_handles_windows_paths() {
        assert_eq!(
            strip_quotes(r#""C:\Users\User\Downloads\hydra-config (1).json""#),
            r"C:\Users\User\Downloads\hydra-config (1).json"
        );
    }
}
