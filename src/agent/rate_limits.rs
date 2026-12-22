use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use regex::Regex;
use tokio_util::sync::CancellationToken;

const WINDOW_MILLIS: u64 = 60_000;
const MAX_BLOCK_MILLIS: u64 = 300_000;
const MIN_WAIT_MILLIS: u64 = 2_000;

/// Conservative request budgets per minute per hosted provider (ported 1:1 from Android AgenticHydra).
pub fn documented_rpm(provider_id: &str) -> Option<u32> {
    match provider_id {
        // Hosted NIM allows 40 requests per minute per API key.
        "nvidia_nim" => Some(40),
        // Free tiers of these hosted services sit around 30 requests per minute.
        "gemini" | "groq" | "cerebras" => Some(30),
        // Paid plans vary by tier; 60 leaves comfortable headroom at one request per second.
        "openrouter" | "openai" | "anthropic" | "mistral" | "together" | "fireworks" | "deepseek" => {
            Some(60)
        }
        // Local servers and user-run endpoints never rate limit us.
        _ => None,
    }
}

pub fn default_rate_limit_wait_ms(provider_id: &str) -> u64 {
    match provider_id {
        "nvidia_nim" => 20_000,
        _ => 30_000,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RateLimitPolicy {
    pub prevent: bool,
    pub resume: bool,
    pub rpm: Option<u32>,
    pub max_retries: u32,
}

impl RateLimitPolicy {
    pub fn for_provider(
        provider_id: &str,
        prevent: bool,
        resume: bool,
        rpm_override: u32,
    ) -> Self {
        let rpm = if rpm_override > 0 {
            Some(rpm_override)
        } else {
            documented_rpm(provider_id)
        };
        Self {
            prevent,
            resume,
            rpm,
            max_retries: 3,
        }
    }
}

pub fn rate_limit_notice(wait_ms: u64) -> String {
    let secs = wait_ms.div_ceil(1000);
    format!("Rate limit reached. Resuming automatically in {secs}s…")
}

pub fn is_rate_limit_notice(text: &str) -> bool {
    text.starts_with("Rate limit reached.")
}

#[derive(Default)]
struct PacerState {
    sent: HashMap<String, VecDeque<Instant>>,
    blocked_until: HashMap<String, Instant>,
}

fn global_pacer() -> &'static Mutex<PacerState> {
    static PACER: OnceLock<Mutex<PacerState>> = OnceLock::new();
    PACER.get_or_init(|| Mutex::new(PacerState::default()))
}

/// Shared sliding-window pacer across every model request: main turns, /btw, and /commit.
pub async fn acquire(provider_id: &str, requests_per_minute: Option<u32>, cancel: &CancellationToken) -> bool {
    let Some(rpm) = requests_per_minute.filter(|&r| r > 0) else {
        return true;
    };
    // Leave 5% headroom: provider counters include requests from other devices on the same key.
    let headroom = (rpm / 20).max(1);
    let usable = rpm.saturating_sub(headroom).max(1) as usize;
    let gap = Duration::from_millis(WINDOW_MILLIS / rpm as u64);
    let window = Duration::from_millis(WINDOW_MILLIS);

    loop {
        if cancel.is_cancelled() {
            return false;
        }

        let wait_ms = {
            let mut state = global_pacer().lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let blocked_wait = state
                .blocked_until
                .get(provider_id)
                .map(|&until| until.saturating_duration_since(now))
                .unwrap_or(Duration::ZERO);
            let history = state.sent.entry(provider_id.to_string()).or_default();
            while let Some(&front) = history.front() {
                if now.saturating_duration_since(front) >= window {
                    history.pop_front();
                } else {
                    break;
                }
            }
            let gap_wait = history
                .back()
                .map(|&last| (last + gap).saturating_duration_since(now))
                .unwrap_or(Duration::ZERO);
            let window_wait = if history.len() >= usable {
                history
                    .front()
                    .map(|&first| (first + window).saturating_duration_since(now))
                    .unwrap_or(Duration::ZERO)
            } else {
                Duration::ZERO
            };

            let ready = blocked_wait.max(gap_wait).max(window_wait);
            if ready.is_zero() {
                history.push_back(now);
            }
            ready.as_millis() as u64
        };

        if wait_ms == 0 {
            return true;
        }

        tokio::select! {
            _ = cancel.cancelled() => return false,
            _ = tokio::time::sleep(Duration::from_millis(wait_ms + 20)) => {}
        }
    }
}

/// Remembers a 429 cooldown so every subsequent request to this provider waits too.
pub fn note_rate_limited(provider_id: &str, retry_after_ms: u64) {
    let clamped = retry_after_ms.clamp(1_000, MAX_BLOCK_MILLIS);
    let until = Instant::now() + Duration::from_millis(clamped);
    let mut state = global_pacer().lock().unwrap_or_else(|e| e.into_inner());
    let entry = state
        .blocked_until
        .entry(provider_id.to_string())
        .or_insert(until);
    if until > *entry {
        *entry = until;
    }
}

/// Uses remaining-request headers to pause proactively before the provider responds with 429.
pub fn note_response_headers(
    provider_id: &str,
    remaining: Option<&str>,
    reset_after: Option<&str>,
) {
    let Some(rem) = remaining.and_then(|s| s.trim().parse::<i64>().ok()) else {
        return;
    };
    if rem != 0 {
        return;
    }
    let wait = reset_after
        .and_then(parse_rate_limit_duration_ms)
        .unwrap_or(15_000)
        .clamp(1_000, MAX_BLOCK_MILLIS);
    note_rate_limited(provider_id, wait);
}

/// Extracts wait duration in milliseconds from response headers and/or error body text.
pub fn rate_limit_wait_ms(
    provider_id: &str,
    retry_after_header: Option<&str>,
    reset_header: Option<&str>,
    body: &str,
) -> u64 {
    let hinted = retry_after_header
        .and_then(parse_retry_after_ms)
        .or_else(|| reset_header.and_then(parse_rate_limit_duration_ms))
        .or_else(|| retry_hint_from_body_ms(body));
    hinted
        .unwrap_or_else(|| default_rate_limit_wait_ms(provider_id))
        .clamp(MIN_WAIT_MILLIS, MAX_BLOCK_MILLIS)
}

fn parse_retry_after_ms(value: &str) -> Option<u64> {
    let secs = value.trim().parse::<f64>().ok()?;
    if secs.is_finite() && secs >= 0.0 {
        Some((secs * 1000.0).round() as u64)
    } else {
        None
    }
}

/// Parses `"24s"`, `"1m12s"`, `"500ms"`, or a bare number of seconds.
pub fn parse_rate_limit_duration_ms(value: &str) -> Option<u64> {
    let text = value.trim().to_lowercase();
    if text.is_empty() {
        return None;
    }
    if let Ok(secs) = text.parse::<f64>() {
        if secs.is_finite() && secs >= 0.0 {
            return Some((secs * 1000.0).round() as u64);
        }
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(\d+(?:\.\d+)?)(ms|s|m|h)").unwrap());
    let mut total = 0.0;
    let mut matched = false;
    for caps in re.captures_iter(&text) {
        let Some(amt) = caps.get(1).and_then(|m| m.as_str().parse::<f64>().ok()) else {
            continue;
        };
        let unit = caps.get(2).map(|m| m.as_str()).unwrap_or("s");
        matched = true;
        total += amt
            * match unit {
                "ms" => 1.0,
                "m" => 60_000.0,
                "h" => 3_600_000.0,
                _ => 1_000.0,
            };
    }
    if matched {
        Some(total.round() as u64)
    } else {
        None
    }
}

/// Google and OpenAI-compatible error bodies state retry hints in text/JSON form.
pub fn retry_hint_from_body_ms(body: &str) -> Option<u64> {
    if body.trim().is_empty() {
        return None;
    }
    static RE_DELAY: OnceLock<Regex> = OnceLock::new();
    static RE_IN: OnceLock<Regex> = OnceLock::new();
    static RE_WAIT: OnceLock<Regex> = OnceLock::new();
    let r1 = RE_DELAY.get_or_init(|| Regex::new(r#""retryDelay"\s*:\s*"([\d.]+)s""#).unwrap());
    let r2 = RE_IN.get_or_init(|| Regex::new(r"(?i)retry in ([\d.]+)\s*s").unwrap());
    let r3 = RE_WAIT.get_or_init(|| Regex::new(r"(?i)(?:wait|after) ([\d.]+) seconds?").unwrap());

    let sec_str = r1
        .captures(body)
        .or_else(|| r2.captures(body))
        .or_else(|| r3.captures(body))
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())?;
    let secs = sec_str.parse::<f64>().ok()?;
    Some((secs * 1000.0).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_limits_match_android_hydra() {
        assert_eq!(documented_rpm("nvidia_nim"), Some(40));
        assert_eq!(documented_rpm("gemini"), Some(30));
        assert_eq!(documented_rpm("groq"), Some(30));
        assert_eq!(documented_rpm("openrouter"), Some(60));
        assert_eq!(documented_rpm("custom"), None);
    }

    #[test]
    fn parses_rate_limit_durations() {
        assert_eq!(parse_rate_limit_duration_ms("24s"), Some(24_000));
        assert_eq!(parse_rate_limit_duration_ms("1m12s"), Some(72_000));
        assert_eq!(parse_rate_limit_duration_ms("500ms"), Some(500));
        assert_eq!(parse_rate_limit_duration_ms("12.5"), Some(12_500));
    }

    #[test]
    fn extracts_retry_hints_from_body() {
        assert_eq!(
            retry_hint_from_body_ms(r#"{"retryDelay": "18.5s"}"#),
            Some(18_500)
        );
        assert_eq!(
            retry_hint_from_body_ms("Rate limit exceeded, retry in 12s"),
            Some(12_000)
        );
        assert_eq!(
            retry_hint_from_body_ms("Please wait 7 seconds before retrying"),
            Some(7_000)
        );
    }

    #[test]
    fn notice_prefix_detected_cleanly() {
        let msg = rate_limit_notice(23_100);
        assert_eq!(msg, "Rate limit reached. Resuming automatically in 24s…");
        assert!(is_rate_limit_notice(&msg));
    }
}
