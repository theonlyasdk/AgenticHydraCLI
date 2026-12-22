use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::agent::message::Usage;
use crate::config::app_data_dir;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DailyUsageBucket {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub thinking_tokens: u64,
    pub requests: u64,
    #[serde(default)]
    pub by_model: BTreeMap<String, u64>,
}

impl DailyUsageBucket {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens + self.output_tokens + self.thinking_tokens
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageStore {
    #[serde(default)]
    pub days: BTreeMap<String, DailyUsageBucket>,
}

pub fn usage_path() -> PathBuf {
    app_data_dir().join("usage.json")
}

pub fn today_key() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

impl UsageStore {
    pub fn load() -> Self {
        let p = usage_path();
        std::fs::read_to_string(p)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let dir = app_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(raw) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(usage_path(), raw);
        }
    }

    pub fn record(&mut self, model: &str, usage: Usage) {
        let day = self.days.entry(today_key()).or_default();
        day.input_tokens = day.input_tokens.saturating_add(usage.input_tokens);
        day.output_tokens = day.output_tokens.saturating_add(usage.output_tokens);
        day.thinking_tokens = day.thinking_tokens.saturating_add(usage.thinking_tokens);
        day.requests = day.requests.saturating_add(1);
        let add = usage.input_tokens + usage.output_tokens + usage.thinking_tokens;
        *day.by_model.entry(model.to_string()).or_insert(0) += add;
        self.save();
    }

    pub fn today(&self) -> DailyUsageBucket {
        self.days.get(&today_key()).cloned().unwrap_or_default()
    }

    /// Returns last 7 days as `(YYYY-MM-DD, total_tokens)` ordered oldest → newest.
    pub fn last_7_days(&self) -> Vec<(String, u64)> {
        let today = chrono::Local::now().date_naive();
        let mut out = Vec::with_capacity(7);
        for offset in (0..7).rev() {
            if let Some(d) = today.checked_sub_days(chrono::Days::new(offset)) {
                let key = d.format("%Y-%m-%d").to_string();
                let tok = self.days.get(&key).map(|b| b.total_tokens()).unwrap_or(0);
                out.push((key, tok));
            }
        }
        out
    }

    pub fn sparkline(values: &[u64]) -> String {
        const BLOCKS: &[char] = &['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
        let max = values.iter().copied().max().unwrap_or(0);
        if max == 0 {
            return "▁".repeat(values.len());
        }
        values
            .iter()
            .map(|&v| {
                if v == 0 {
                    '▁'
                } else {
                    let idx = ((v as f64 / max as f64) * 7.0).round() as usize;
                    BLOCKS[idx.min(7)]
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparkline_scales_relative_to_peak() {
        let s = UsageStore::sparkline(&[0, 50, 100]);
        assert_eq!(s.chars().count(), 3);
        assert!(s.ends_with('█'));
    }
}
