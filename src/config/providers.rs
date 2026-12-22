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
        fallback_models: &["gemini-2.5-pro", "gemini-2.5-flash", "gemini-2.0-flash"],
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
