use crate::config::{providers, AppConfig};

const SERVICE_NAME: &str = "ASDK.AgenticHydraCLI";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    Keyring,
    ConfigFile,
    EnvVar(&'static str),
    None,
}

impl KeySource {
    pub fn badge(&self) -> String {
        match self {
            Self::Keyring => "keyring".to_string(),
            Self::ConfigFile => "config".to_string(),
            Self::EnvVar(v) => format!("env:{v}"),
            Self::None => "unset".to_string(),
        }
    }

    pub fn is_set(&self) -> bool {
        !matches!(self, Self::None)
    }
}

fn entry_for(provider_id: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE_NAME, provider_id).ok()
}

pub fn get_keyring_key(provider_id: &str) -> Option<String> {
    entry_for(provider_id)
        .and_then(|e| e.get_password().ok())
        .filter(|s| !s.trim().is_empty())
}

/// Attempts to store the API key in the OS keyring.
/// Returns `Ok(true)` if stored in keyring, `Ok(false)` if keyring is unavailable (caller should fall back to config file).
pub fn store_key(cfg: &mut AppConfig, provider_id: &str, raw_key: &str) -> KeySource {
    let trimmed = raw_key.trim();
    if trimmed.is_empty() {
        return KeySource::None;
    }

    if let Some(entry) = entry_for(provider_id) {
        if entry.set_password(trimmed).is_ok() {
            // Avoid keeping duplicate plaintext copy in config.toml
            cfg.set_provider_config_key(provider_id, None);
            return KeySource::Keyring;
        }
    }

    cfg.set_provider_config_key(provider_id, Some(trimmed.to_string()));
    KeySource::ConfigFile
}

pub fn delete_key(cfg: &mut AppConfig, provider_id: &str) {
    if let Some(entry) = entry_for(provider_id) {
        let _ = entry.delete_credential();
    }
    cfg.set_provider_config_key(provider_id, None);
}

pub fn resolve_key(cfg: &AppConfig, provider_id: &str) -> (Option<String>, KeySource) {
    if let Some(key) = get_keyring_key(provider_id) {
        return (Some(key), KeySource::Keyring);
    }

    if let Some(key) = cfg.config_key(provider_id) {
        return (Some(key.to_string()), KeySource::ConfigFile);
    }

    if let Some(preset) = providers::find_preset(provider_id) {
        if let Ok(val) = std::env::var(preset.env_var) {
            if !val.trim().is_empty() {
                return (Some(val.trim().to_string()), KeySource::EnvVar(preset.env_var));
            }
        }
    }

    (None, KeySource::None)
}

pub fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        return "•".repeat(chars.len().max(4));
    }
    let prefix_len = key.find('-').map(|i| (i + 1).min(6)).unwrap_or(4);
    let prefix: String = chars.iter().take(prefix_len).collect();
    let suffix: String = chars.iter().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{prefix}••••••••{suffix}")
}

pub fn redact_secret(text: &str, secret: Option<&str>) -> String {
    let Some(s) = secret.filter(|v| v.len() >= 6) else {
        return text.to_string();
    };
    text.replace(s, "[REDACTED]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_nvidia_key_without_leaking_middle() {
        let key = "nvapi-abcdefghijklmnopqrstuvwxyz1234";
        let masked = mask_key(key);
        assert!(masked.starts_with("nvapi-"));
        assert!(masked.ends_with("1234"));
        assert!(masked.contains("••••"));
        assert!(!masked.contains("ghijklmn"));
    }

    #[test]
    fn redacts_secret_in_error_text() {
        let secret = "sk-test-secret-999999";
        let out = redact_secret("auth failed for sk-test-secret-999999", Some(secret));
        assert!(!out.contains(secret));
        assert!(out.contains("[REDACTED]"));
    }
}
