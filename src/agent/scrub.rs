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
}
