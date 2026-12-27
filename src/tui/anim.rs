use std::time::{Duration, Instant};

use crate::config::AnimationSettings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MascotMood {
    Idle,
    Blink,
    Working,
    Happy,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Warn,
    Error,
}

#[derive(Debug)]
pub struct AnimState {
    pub enabled: bool,
    pub parts: AnimationSettings,
    pub last_tick: Instant,
    pub shimmer_phase: f32,
    pub pulse_phase: f32,
    pub startup_reveal: f32,
    pub modal_progress: f32,
    pub spinner_tick: usize,
    pub working_word_idx: usize,
    pub next_word_at: Instant,
    pub mascot_mood: MascotMood,
    pub mood_until: Option<Instant>,
    pub next_blink_at: Instant,
    pub blink_until: Option<Instant>,
    pub toast: Option<(String, ToastLevel, Instant)>,
    blink_counter: u64,
}

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const DOT_PULSE_FRAMES: &[&str] = &["●", "◉", "○", "◉"];

pub const WORKING_WORDS: &[&str] = &[
    "Discombobulating",
    "Percolating",
    "Reticulating",
    "Combobulating",
    "Pontificating",
    "Befuddling",
    "Ruminating",
    "Galvanizing",
    "Marinating",
    "Simmering",
    "Conjuring",
    "Tinkering",
    "Untangling",
    "Harmonizing",
    "Calibrating",
    "Cogitating",
    "Daydreaming",
    "Improvising",
    "Fabricating",
    "Crystallizing",
    "Whirring",
    "Fermenting",
    "Distilling",
    "Orchestrating",
    "Speculating",
    "Synthesizing",
    "Brewing",
    "Deciphering",
    "Spelunking",
    "Excavating",
    "Brainstorming",
    "Polishing",
    "Scheming",
    "Plotting",
    "Musing",
    "Puzzling",
    "Unraveling",
    "Rewiring",
    "Scrutinizing",
    "Noodling",
    "Waffling",
    "Doodling",
    "Juggling",
    "Crunching",
    "Mulling",
    "Shuffling",
    "Hatching",
    "Sculpting",
    "Composing",
    "Vibing",
];

impl AnimState {
    pub fn with_parts(enabled: bool, parts: AnimationSettings) -> Self {
        let now = Instant::now();
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(0);
        let reveal = if enabled && parts.transitions { 0.0 } else { 1.0 };
        Self {
            enabled,
            parts,
            last_tick: now,
            shimmer_phase: 0.0,
            pulse_phase: 0.0,
            startup_reveal: reveal,
            modal_progress: 1.0,
            spinner_tick: 0,
            working_word_idx: seed % WORKING_WORDS.len(),
            next_word_at: now + Duration::from_millis(3200),
            mascot_mood: MascotMood::Idle,
            mood_until: None,
            next_blink_at: now + Duration::from_millis(2600),
            blink_until: None,
            toast: None,
            blink_counter: 0,
        }
    }

    pub fn sync_settings(&mut self, enabled: bool, parts: AnimationSettings) {
        self.enabled = enabled;
        self.parts = parts;
        if !self.transitions_enabled() {
            self.startup_reveal = 1.0;
            self.modal_progress = 1.0;
        }
        if !self.mascot_blink_enabled() {
            self.blink_until = None;
            self.mood_until = None;
            self.mascot_mood = MascotMood::Idle;
        }
    }

    pub fn mascot_blink_enabled(&self) -> bool {
        self.enabled && self.parts.mascot_blink
    }

    pub fn shimmer_enabled(&self) -> bool {
        self.enabled && self.parts.composer_shimmer
    }

    pub fn spinners_enabled(&self) -> bool {
        self.enabled && self.parts.spinners
    }

    pub fn pulse_enabled(&self) -> bool {
        self.enabled && self.parts.pulse
    }

    pub fn working_words_enabled(&self) -> bool {
        self.enabled && self.parts.working_words
    }

    pub fn transitions_enabled(&self) -> bool {
        self.enabled && self.parts.transitions
    }

    pub fn effective_pulse_phase(&self) -> f32 {
        if self.pulse_enabled() {
            self.pulse_phase
        } else {
            0.25 // steady bright cyan
        }
    }

    pub fn trigger_modal_open(&mut self) {
        self.modal_progress = if self.transitions_enabled() { 0.0 } else { 1.0 };
    }

    pub fn flash_mood(&mut self, mood: MascotMood, duration: Duration) {
        if !self.mascot_blink_enabled() {
            return;
        }
        self.mascot_mood = mood;
        self.mood_until = Some(Instant::now() + duration);
    }

    pub fn spinner_char(&self) -> &'static str {
        if !self.spinners_enabled() {
            return "●";
        }
        SPINNER_FRAMES[self.spinner_tick % SPINNER_FRAMES.len()]
    }

    pub fn pulse_dot_char(&self) -> &'static str {
        if !self.spinners_enabled() {
            return "●";
        }
        DOT_PULSE_FRAMES[(self.spinner_tick / 2) % DOT_PULSE_FRAMES.len()]
    }

    /// Blinking filled/outline round dot (`●` / `○`) for actively running tool calls.
    pub fn running_tool_dot_char(&self) -> &'static str {
        if !self.spinners_enabled() {
            return "●";
        }
        if (self.spinner_tick / 8) % 2 == 0 {
            "●"
        } else {
            "○"
        }
    }

    pub fn working_word(&self) -> &'static str {
        if !self.working_words_enabled() {
            return "Working";
        }
        WORKING_WORDS[self.working_word_idx % WORKING_WORDS.len()]
    }

    pub fn show_toast(&mut self, message: impl Into<String>, level: ToastLevel, duration: Duration) {
        self.toast = Some((message.into(), level, Instant::now() + duration));
    }

    pub fn rotate_working_word(&mut self) {
        // Pseudo-random step coprime-ish with 50 so turns feel varied without repeating immediately.
        self.working_word_idx = (self.working_word_idx + 7 + (self.spinner_tick % 11)) % WORKING_WORDS.len();
        self.next_word_at = Instant::now() + Duration::from_millis(3200);
    }

    pub fn effective_mood(&self, is_working: bool) -> MascotMood {
        if self.mascot_blink_enabled() {
            if let Some(until) = self.mood_until {
                if Instant::now() < until {
                    return self.mascot_mood;
                }
            }
        }
        if is_working {
            return MascotMood::Working;
        }
        if self.mascot_blink_enabled() && self.blink_until.is_some() {
            return MascotMood::Blink;
        }
        MascotMood::Idle
    }

    pub fn is_high_fps(&self, is_working: bool, has_modal: bool) -> bool {
        if !self.enabled {
            return false;
        }
        let working_anim = is_working
            && (self.parts.composer_shimmer
                || self.parts.pulse
                || self.parts.spinners
                || self.parts.working_words);
        let trans_anim =
            self.parts.transitions && (self.startup_reveal < 1.0 || (has_modal && self.modal_progress < 1.0));
        let blink_anim =
            self.parts.mascot_blink && (self.mood_until.is_some() || self.blink_until.is_some());
        working_anim || trans_anim || blink_anim
    }

    pub fn next_wake_delay(&self, is_working: bool, has_modal: bool) -> Duration {
        let now = Instant::now();
        if !self.enabled {
            let mut wake = if is_working {
                Duration::from_secs(1)
            } else {
                Duration::from_secs(60)
            };
            if let Some((_, _, exp)) = &self.toast {
                wake = wake.min(exp.saturating_duration_since(now));
            }
            return wake.max(Duration::from_millis(50));
        }

        if self.is_high_fps(is_working, has_modal) {
            return Duration::from_millis(33); // ~30 fps smooth, light on CPU
        }

        let mut wake = if self.parts.mascot_blink {
            self.next_blink_at.saturating_duration_since(now)
        } else {
            Duration::from_secs(60)
        };
        if is_working {
            wake = wake.min(Duration::from_secs(1));
        }
        if let Some((_, _, exp)) = &self.toast {
            wake = wake.min(exp.saturating_duration_since(now));
        }
        wake.max(Duration::from_millis(50))
    }

    pub fn advance(&mut self, now: Instant, is_working: bool) -> bool {
        let dt = now.saturating_duration_since(self.last_tick).as_secs_f32().min(0.2);
        self.last_tick = now;

        let mut changed = false;

        if let Some((_, _, exp)) = &self.toast {
            if now >= *exp {
                self.toast = None;
                changed = true;
            }
        }

        if let Some(until) = self.mood_until {
            if now >= until {
                self.mood_until = None;
                self.mascot_mood = MascotMood::Idle;
                changed = true;
            }
        }

        if !self.enabled {
            self.startup_reveal = 1.0;
            self.modal_progress = 1.0;
            return changed;
        }

        if self.parts.transitions {
            if self.startup_reveal < 1.0 {
                self.startup_reveal = (self.startup_reveal + dt * 3.0).min(1.0);
                changed = true;
            }

            if self.modal_progress < 1.0 {
                self.modal_progress = (self.modal_progress + dt * 6.5).min(1.0);
                changed = true;
            }
        } else {
            self.startup_reveal = 1.0;
            self.modal_progress = 1.0;
        }

        if is_working {
            if self.parts.composer_shimmer {
                self.shimmer_phase = (self.shimmer_phase + dt * 0.65).rem_euclid(1.0);
                changed = true;
            }
            if self.parts.pulse {
                self.pulse_phase = (self.pulse_phase + dt * 1.4).rem_euclid(1.0);
                changed = true;
            }
            if self.parts.spinners {
                self.spinner_tick = self.spinner_tick.wrapping_add(1);
                changed = true;
            }
            if self.parts.working_words && now >= self.next_word_at {
                self.rotate_working_word();
                changed = true;
            }
        }

        // Natural eye blink timer when idle
        if !is_working && self.parts.mascot_blink {
            if let Some(until) = self.blink_until {
                if now >= until {
                    self.blink_until = None;
                    self.blink_counter = self.blink_counter.wrapping_add(1);
                    // Pseudo-random natural cadence (2.6s .. 5.2s)
                    let jitter_ms = 2600 + ((self.blink_counter * 1103) % 2600);
                    self.next_blink_at = now + Duration::from_millis(jitter_ms);
                    changed = true;
                }
            } else if now >= self.next_blink_at {
                self.blink_until = Some(now + Duration::from_millis(145));
                changed = true;
            }
        }

        changed
    }
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wakes_every_second_while_working_even_with_animations_off() {
        let anim = AnimState::with_parts(false, AnimationSettings::default());
        assert_eq!(anim.next_wake_delay(true, false), Duration::from_secs(1));
        assert_eq!(anim.next_wake_delay(false, false), Duration::from_secs(60));

        let all_off = AnimationSettings {
            mascot_blink: false,
            composer_shimmer: false,
            spinners: false,
            pulse: false,
            working_words: false,
            transitions: false,
        };
        let anim_parts_off = AnimState::with_parts(true, all_off);
        assert_eq!(anim_parts_off.next_wake_delay(true, false), Duration::from_secs(1));
        assert_eq!(anim_parts_off.next_wake_delay(false, false), Duration::from_secs(60));
    }
}
