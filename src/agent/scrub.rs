use std::sync::OnceLock;

use regex::Regex;

struct ScrubRule {
    re: Regex,
    replacement: &'static str,
}

fn rules() -> &'static [ScrubRule] {
    static RULES: OnceLock<Vec<ScrubRule>> = OnceLock::new();
    RULES.get_or_init(|| {
        vec![
            ScrubRule {
                re: Regex::new(r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----").unwrap(),
                replacement: "[REDACTED PRIVATE KEY]",
            },
            ScrubRule {
                re: Regex::new(r"\bnvapi-[A-Za-z0-9_-]{20,}\b").unwrap(),
                replacement: "nvapi-[REDACTED]",
            },
            ScrubRule {
                re: Regex::new(r"\bsk-(?:proj-|ant-)?[A-Za-z0-9_-]{20,}\b").unwrap(),
                replacement: "sk-[REDACTED]",
            },
            ScrubRule {
                re: Regex::new(r"\bAIza[0-9A-Za-z_-]{25,}\b").unwrap(),
                replacement: "AIza[REDACTED]",
            },
            ScrubRule {
                re: Regex::new(r"\bgsk_[A-Za-z0-9_-]{20,}\b").unwrap(),
                replacement: "gsk_[REDACTED]",
            },
            ScrubRule {
                re: Regex::new(r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b").unwrap(),
                replacement: "gh_[REDACTED]",
            },
            ScrubRule {
                re: Regex::new(r"\bgithub_pat_[A-Za-z0-9_]{20,}\b").unwrap(),
                replacement: "github_pat_[REDACTED]",
            },
            ScrubRule {
                re: Regex::new(r"\bxox[baprs]-[A-Za-z0-9-]{20,}\b").unwrap(),
                replacement: "xox-[REDACTED]",
            },
            ScrubRule {
                re: Regex::new(r"\bAKIA[0-9A-Z]{16}\b").unwrap(),
                replacement: "AKIA[REDACTED]",
            },
            ScrubRule {
                re: Regex::new(r"(?i)\b(bearer\s+)[A-Za-z0-9._-]{24,}").unwrap(),
                replacement: "${1}[REDACTED]",
            },
        ]
    })
}

/// Redacts common API keys, tokens, and private keys from text before sending to an LLM.
/// Returns `(scrubbed_text, redaction_count)`.
pub fn scrub_secrets(input: &str) -> (String, usize) {
    let mut out = input.to_string();
    let mut count = 0usize;

    for rule in rules() {
        let mut hit = 0usize;
        let replaced = rule.re.replace_all(&out, |caps: &regex::Captures<'_>| {
            hit += 1;
            let mut dst = String::new();
            caps.expand(rule.replacement, &mut dst);
            dst
        });
        if hit > 0 {
            count += hit;
            out = replaced.into_owned();
        }
    }

    (out, count)
}

fn streamer_rules() -> &'static [ScrubRule] {
    static RULES: OnceLock<Vec<ScrubRule>> = OnceLock::new();
    RULES.get_or_init(|| {
        vec![
            // Upstream cloud account / org / tenant / project IDs in HTTP error responses
            // e.g. NVIDIA NVCF: "Not found for account 'Si8XKGx...'"
            ScrubRule {
                re: Regex::new(
                    r"(?i)\b(account|account_id|org|organization|org_id|tenant|tenant_id|project|project_id|workspace|workspace_id|user|user_id)(['\x22]?\s*[:=]?\s*)(['\x22])[A-Za-z0-9._-]{8,}(['\x22])",
                )
                .unwrap(),
                replacement: "${1}${2}${3}[REDACTED]${4}",
            },
            // Windows user profile path: C:\Users\<name>\...
            ScrubRule {
                re: Regex::new(r"(?i)([A-Z]:\\Users\\)[^\\/\s]+").unwrap(),
                replacement: "${1}***",
            },
            // Windows forward-slash user path: C:/Users/<name>/...
            ScrubRule {
                re: Regex::new(r"(?i)([A-Z]:/Users/)[^\\/\s]+").unwrap(),
                replacement: "${1}***",
            },
            // macOS / Linux home directory paths
            ScrubRule {
                re: Regex::new(r"(/Users/)[^/\s]+").unwrap(),
                replacement: "${1}***",
            },
            ScrubRule {
                re: Regex::new(r"(/home/)[^/\s]+").unwrap(),
                replacement: "${1}***",
            },
        ]
    })
}

/// Redacts secrets, cloud account/org IDs, and OS usernames in paths for safe screen sharing / streaming.
pub fn redact_for_streamer(input: &str) -> String {
    let (mut out, _) = scrub_secrets(input);
    for rule in streamer_rules() {
        let replaced = rule.re.replace_all(&out, rule.replacement);
        out = replaced.into_owned();
    }
    out
}

/// Masks OS usernames in a filesystem path when `streamer_mode` is enabled.
pub fn redact_path_for_display(path: &str, streamer_mode: bool) -> String {
    if !streamer_mode {
        return path.to_string();
    }
    let mut out = path.to_string();
    // Skip rule 0 (cloud account IDs); apply path rules only.
    for rule in &streamer_rules()[1..] {
        let replaced = rule.re.replace_all(&out, rule.replacement);
        out = replaced.into_owned();
    }
    out
}

/// Redacts custom/private provider URLs when `streamer_mode` is enabled,
/// keeping well-known public preset hosts and localhost readable.
pub fn redact_url_for_display(url: &str, is_default_preset_url: bool, streamer_mode: bool) -> String {
    if !streamer_mode || is_default_preset_url {
        return url.to_string();
    }
    let lower = url.to_lowercase();
    if lower.starts_with("http://localhost")
        || lower.starts_with("http://127.0.0.1")
        || lower.starts_with("https://localhost")
        || lower.starts_with("https://127.0.0.1")
    {
        return url.to_string();
    }
    if let Some((scheme, _)) = url.split_once("://") {
        format!("{scheme}://[REDACTED]")
    } else {
        "[REDACTED]".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_common_api_keys() {
        let sample = "NIM=nvapi-1234567890abcdef1234567890 OPENAI=sk-proj-abcdefghijklmnopqrstuvwxyz123456 GH=ghp_12345678901234567890123456";
        let (clean, count) = scrub_secrets(sample);
        assert_eq!(count, 3);
        assert!(clean.contains("nvapi-[REDACTED]"));
        assert!(clean.contains("sk-[REDACTED]"));
        assert!(clean.contains("gh_[REDACTED]"));
        assert!(!clean.contains("1234567890abcdef"));
    }

    #[test]
    fn leaves_normal_text_untouched() {
        let sample = "fn main() { println!(\"hello world\"); }";
        let (clean, count) = scrub_secrets(sample);
        assert_eq!(count, 0);
        assert_eq!(clean, sample);
    }

    #[test]
    fn redacts_bearer_token_and_private_key() {
        let sample = "Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.payload\n-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----";
        let (clean, count) = scrub_secrets(sample);
        assert_eq!(count, 2);
        assert!(clean.contains("Bearer [REDACTED]"));
        assert!(clean.contains("[REDACTED PRIVATE KEY]"));
    }

    #[test]
    fn streamer_mode_redacts_account_ids_and_user_paths() {
        let err = "Function 'ee47df99-c92b-4dc9-b3a7-f3fb0f087b73': Not found for account 'Si8XKGxDop4JA7ADo7wxVBsmZsOWe0evO-XrUYznaJA' in C:\\Users\\Alice\\repo and /home/bob/app";
        let clean = redact_for_streamer(err);
        assert!(clean.contains("account '[REDACTED]'"));
        assert!(!clean.contains("Si8XKGxDop4JA7ADo7wxVBsmZsOWe0evO-XrUYznaJA"));
        assert!(clean.contains(r"C:\Users\***\repo"));
        assert!(clean.contains("/home/***/app"));
        assert!(!clean.contains("Alice"));
        assert!(!clean.contains("bob"));
    }

    #[test]
    fn streamer_url_keeps_default_and_local_but_masks_custom() {
        assert_eq!(
            redact_url_for_display("https://integrate.api.nvidia.com/v1", true, true),
            "https://integrate.api.nvidia.com/v1"
        );
        assert_eq!(
            redact_url_for_display("http://localhost:11434/v1", false, true),
            "http://localhost:11434/v1"
        );
        assert_eq!(
            redact_url_for_display("https://my-private-proxy.corp.example/v1", false, true),
            "https://[REDACTED]"
        );
    }
}
