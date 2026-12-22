use std::time::{Duration, Instant};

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
    pub last_tick: Instant,
    pub shimmer_phase: f32,
    pub pulse_phase: f32,
    pub startup_reveal: f32,
    pub modal_progress: f32,
    pub spinner_tick: usize,
    pub mascot_mood: MascotMood,
    pub mood_until: Option<Instant>,
    pub next_blink_at: Instant,
    pub blink_until: Option<Instant>,
    pub toast: Option<(String, ToastLevel, Instant)>,
    blink_counter: u64,
}

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const DOT_PULSE_FRAMES: &[&str] = &["●", "◉", "○", "◉"];

impl AnimState {
    pub fn new(enabled: bool) -> Self {
        let now = Instant::now();
        Self {
            enabled,
            last_tick: now,
            shimmer_phase: 0.0,
            pulse_phase: 0.0,
            startup_reveal: if enabled { 0.0 } else { 1.0 },
            modal_progress: 1.0,
            spinner_tick: 0,
            mascot_mood: MascotMood::Idle,
            mood_until: None,
            next_blink_at: now + Duration::from_millis(2600),
            blink_until: None,
            toast: None,
            blink_counter: 0,
        }
    }

    pub fn trigger_modal_open(&mut self) {
        self.modal_progress = if self.enabled { 0.0 } else { 1.0 };
    }

    pub fn flash_mood(&mut self, mood: MascotMood, duration: Duration) {
        self.mascot_mood = mood;
        self.mood_until = Some(Instant::now() + duration);
    }

    pub fn show_toast(&mut self, message: impl Into<String>, level: ToastLevel, duration: Duration) {
        self.toast = Some((message.into(), level, Instant::now() + duration));
    }

    pub fn spinner_char(&self) -> &'static str {
        if !self.enabled {
            return "●";
        }
        SPINNER_FRAMES[self.spinner_tick % SPINNER_FRAMES.len()]
    }

    pub fn pulse_dot_char(&self) -> &'static str {
        if !self.enabled {
            return "●";
        }
        DOT_PULSE_FRAMES[(self.spinner_tick / 2) % DOT_PULSE_FRAMES.len()]
    }

    pub fn effective_mood(&self, is_working: bool) -> MascotMood {
        if let Some(until) = self.mood_until {
            if Instant::now() < until {
                return self.mascot_mood;
            }
        }
        if is_working {
            return MascotMood::Working;
        }
        if self.blink_until.is_some() {
            return MascotMood::Blink;
        }
        MascotMood::Idle
    }

    pub fn is_high_fps(&self, is_working: bool, has_modal: bool) -> bool {
        if !self.enabled {
            return false;
        }
        is_working
            || self.startup_reveal < 1.0
            || (has_modal && self.modal_progress < 1.0)
            || self.mood_until.is_some()
            || self.blink_until.is_some()
    }

    pub fn next_wake_delay(&self, is_working: bool, has_modal: bool) -> Duration {
        if !self.enabled {
            if let Some((_, _, exp)) = &self.toast {
                return exp.saturating_duration_since(Instant::now()).max(Duration::from_millis(50));
            }
            return Duration::from_secs(60);
        }

        if self.is_high_fps(is_working, has_modal) {
            return Duration::from_millis(33); // ~30 fps smooth, light on CPU
        }

        let now = Instant::now();
        let mut wake = self.next_blink_at.saturating_duration_since(now);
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

        if self.startup_reveal < 1.0 {
            self.startup_reveal = (self.startup_reveal + dt * 3.0).min(1.0);
            changed = true;
        }

        if self.modal_progress < 1.0 {
            self.modal_progress = (self.modal_progress + dt * 6.5).min(1.0);
            changed = true;
        }

        if is_working {
            self.shimmer_phase = (self.shimmer_phase + dt * 0.65).rem_euclid(1.0);
            self.pulse_phase = (self.pulse_phase + dt * 1.4).rem_euclid(1.0);
            self.spinner_tick = self.spinner_tick.wrapping_add(1);
            changed = true;
        }

        // Natural eye blink timer when idle
        if !is_working {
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
