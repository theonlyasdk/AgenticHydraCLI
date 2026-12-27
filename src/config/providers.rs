#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiStyle {
    OpenAiCompat,
    Anthropic,
}

#[derive(Debug, Clone, Copy)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub display_name: &'static str,
    pub short_name: &'static str,
    pub default_base_url: &'static str,
    pub env_var: &'static str,
    pub api_style: ApiStyle,
    pub key_hint: &'static str,
    #[allow(dead_code)]
    pub docs_url: &'static str,
    pub requires_key: bool,
    pub fallback_models: &'static [&'static str],
}

pub const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "nvidia_nim",
        display_name: "NVIDIA NIM",
        short_name: "NIM",
        default_base_url: "https://integrate.api.nvidia.com/v1",
        env_var: "NVIDIA_API_KEY",
        api_style: ApiStyle::OpenAiCompat,
        key_hint: "nvapi-...",
        docs_url: "https://build.nvidia.com",
        requires_key: true,
        fallback_models: &[
            "meta/llama-3.3-70b-instruct",
            "nvidia/llama-3.1-nemotron-70b-instruct",
            "deepseek-ai/deepseek-r1",
            "qwen/qwen2.5-coder-32b-instruct",
            "mistralai/mistral-large-2-instruct",
        ],
    },
    ProviderPreset {
        id: "openrouter",
        display_name: "OpenRouter",
        short_name: "OpenRouter",
        default_base_url: "https://openrouter.ai/api/v1",
        env_var: "OPENROUTER_API_KEY",
        api_style: ApiStyle::OpenAiCompat,
        key_hint: "sk-or-v1-...",
        docs_url: "https://openrouter.ai/keys",
        requires_key: true,
        fallback_models: &[
            "anthropic/claude-sonnet-4",
            "openai/gpt-4.1",
            "google/gemini-2.5-pro",
            "deepseek/deepseek-r1",
        ],
    },
    ProviderPreset {
        id: "openai",
        display_name: "OpenAI",
        short_name: "OpenAI",
        default_base_url: "https://api.openai.com/v1",
        env_var: "OPENAI_API_KEY",
        api_style: ApiStyle::OpenAiCompat,
        key_hint: "sk-...",
        docs_url: "https://platform.openai.com/api-keys",
        requires_key: true,
        fallback_models: &["gpt-4.1", "gpt-4.1-mini", "o3-mini", "gpt-4o"],
    },
    ProviderPreset {
        id: "gemini",
        display_name: "Google Gemini",
        short_name: "Gemini",
        default_base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        env_var: "GEMINI_API_KEY",
        api_style: ApiStyle::OpenAiCompat,
        key_hint: "AIza...",
        docs_url: "https://aistudio.google.com/apikey",
        requires_key: true,
        fallback_models: &[
            "gemini-helium",
            "gemini-4-carbon",
            "gemini-4-neon",
            "gemini-4-hydrogen",
            "gemini-4-argon",
            "gemini-3.8-flash",
            "gemini-3.6-flash",
            "gemini-3.5-flash-lite",
        ],
    },
    ProviderPreset {
        id: "groq",
        display_name: "Groq",
        short_name: "Groq",
        default_base_url: "https://api.groq.com/openai/v1",
        env_var: "GROQ_API_KEY",
        api_style: ApiStyle::OpenAiCompat,
        key_hint: "gsk_...",
        docs_url: "https://console.groq.com/keys",
        requires_key: true,
        fallback_models: &[
            "llama-3.3-70b-versatile",
            "meta-llama/llama-4-scout-17b-16e-instruct",
            "qwen-qwq-32b",
        ],
    },
    ProviderPreset {
        id: "anthropic",
        display_name: "Anthropic Claude",
        short_name: "Anthropic",
        default_base_url: "https://api.anthropic.com/v1",
        env_var: "ANTHROPIC_API_KEY",
        api_style: ApiStyle::Anthropic,
        key_hint: "sk-ant-...",
        docs_url: "https://console.anthropic.com",
        requires_key: true,
        fallback_models: &[
            "claude-sonnet-4-20250514",
            "claude-3-7-sonnet-latest",
            "claude-3-5-haiku-latest",
        ],
    },
    ProviderPreset {
        id: "custom",
        display_name: "Custom / Local",
        short_name: "Local",
        default_base_url: "http://localhost:11434/v1",
        env_var: "HYDRA_CUSTOM_API_KEY",
        api_style: ApiStyle::OpenAiCompat,
        key_hint: "optional for Ollama / LM Studio",
        docs_url: "Ollama, LM Studio, vLLM, llama.cpp",
        requires_key: false,
        fallback_models: &["qwen2.5-coder:32b", "llama3.3:70b", "deepseek-r1:14b"],
    },
];

pub fn default_provider_id() -> String {
    "nvidia_nim".to_string()
}

pub fn find_preset(id: &str) -> Option<&'static ProviderPreset> {
    PROVIDER_PRESETS.iter().find(|p| p.id == id)
}

pub fn short_model_label(model_id: &str) -> String {
    let base = model_id.rsplit('/').next().unwrap_or(model_id);
    if base.len() > 28 {
        format!("{}…", &base[..27])
    } else {
        base.to_string()
    }
}

/// Infer a model's context window (in tokens) from its ID, falling back to 128k.
pub fn inferred_context_window(model_id: &str) -> u64 {
    let lower = model_id.to_lowercase();

    // Google Gemini family (1M context)
    if lower.contains("gemini-helium")
        || lower.contains("gemini-4")
        || lower.contains("gemini-3")
        || lower.contains("gemini-2.5")
        || lower.contains("gemini-2.0")
        || lower.contains("gemini-1.5")
    {
        return 1_000_000;
    }

    // Anthropic Claude family (200k context)
    if lower.contains("claude") {
        return 200_000;
    }

    // OpenAI GPT / o-series
    if lower.contains("gpt-4.1") {
        return 1_000_000;
    }
    if lower.contains("gpt-5") || lower.contains("o3") || lower.contains("o4-mini") {
        return 200_000;
    }
    if lower.contains("gpt-4o") {
        return 128_000;
    }

    // Meta Llama 4 vs 3.x
    if lower.contains("llama-4-scout") || lower.contains("llama-4-maverick") {
        return 1_000_000;
    }
    if lower.contains("llama-3.3") || lower.contains("llama-3.1") || lower.contains("llama3.3") {
        return 128_000;
    }

    // Qwen family
    if lower.contains("qwen3-coder") {
        return 256_000;
    }
    if lower.contains("qwen") {
        return 128_000;
    }

    // NVIDIA Nemotron family
    if lower.contains("nemotron") {
        return 128_000;
    }

    // DeepSeek / Mistral
    if lower.contains("deepseek") || lower.contains("mistral") || lower.contains("codestral") {
        return 128_000;
    }

    // Explicit size tags in model names (e.g. -1m, -200k, -128k, -64k, -32k, -16k)
    if lower.contains("-1m") || lower.contains("1000k") {
        return 1_000_000;
    }
    if lower.contains("-256k") || lower.contains("262k") {
        return 256_000;
    }
    if lower.contains("-200k") {
        return 200_000;
    }
    if lower.contains("-64k") {
        return 64_000;
    }
    if lower.contains("-32k") {
        return 32_000;
    }
    if lower.contains("-16k") {
        return 16_000;
    }

    128_000
}

pub fn format_context_window(tokens: u64) -> String {
    if tokens >= 1_000_000 && tokens % 1_000_000 == 0 {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else {
        format!("{}k", tokens / 1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infers_context_windows_for_known_models() {
        assert_eq!(inferred_context_window("google/gemini-2.5-pro"), 1_000_000);
        assert_eq!(inferred_context_window("gemini-helium"), 1_000_000);
        assert_eq!(inferred_context_window("google/gemini-helium"), 1_000_000);
        assert_eq!(inferred_context_window("gemini-4-carbon"), 1_000_000);
        assert_eq!(inferred_context_window("gemini-3.8-flash"), 1_000_000);
        assert_eq!(inferred_context_window("claude-sonnet-4-20250514"), 200_000);
        assert_eq!(inferred_context_window("gpt-4.1-mini"), 1_000_000);
        assert_eq!(inferred_context_window("nvidia/nemotron-3.5-super-vl-120b"), 128_000);
        assert_eq!(inferred_context_window("my-local-model-64k"), 64_000);
        assert_eq!(inferred_context_window("unknown-model"), 128_000);
    }

    #[test]
    fn formats_context_window_labels() {
        assert_eq!(format_context_window(128_000), "128k");
        assert_eq!(format_context_window(200_000), "200k");
        assert_eq!(format_context_window(1_000_000), "1M");
    }
}
