use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub const DEFAULT_STATE_PATH: &str = "/mnt/us/easydu/state.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LayoutSettings {
    pub font_size: f32,
    pub line_height: f32,
    pub side_margin: i32,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            font_size: 38.0,
            line_height: 1.55,
            side_margin: 84,
        }
    }
}

impl LayoutSettings {
    pub const MIN_FONT_SIZE: f32 = 28.0;
    pub const MAX_FONT_SIZE: f32 = 56.0;
    pub const FONT_SIZE_STEP: f32 = 4.0;

    pub const MIN_LINE_HEIGHT: f32 = 1.25;
    pub const MAX_LINE_HEIGHT: f32 = 2.05;
    pub const LINE_HEIGHT_STEP: f32 = 0.10;

    pub const MIN_MARGIN: i32 = 40;
    pub const MAX_MARGIN: i32 = 140;
    pub const MARGIN_STEP: i32 = 16;

    pub fn clamped(&self) -> Self {
        Self {
            font_size: self
                .font_size
                .clamp(Self::MIN_FONT_SIZE, Self::MAX_FONT_SIZE),
            line_height: ((self
                .line_height
                .clamp(Self::MIN_LINE_HEIGHT, Self::MAX_LINE_HEIGHT)
                * 100.0)
                .round())
                / 100.0,
            side_margin: self.side_margin.clamp(Self::MIN_MARGIN, Self::MAX_MARGIN),
        }
    }

    pub fn adjust_font_size(&mut self, delta: f32) -> bool {
        let next = (self.font_size + delta).clamp(Self::MIN_FONT_SIZE, Self::MAX_FONT_SIZE);
        if (next - self.font_size).abs() > 0.01 {
            self.font_size = next;
            true
        } else {
            false
        }
    }

    pub fn adjust_line_height(&mut self, delta: f32) -> bool {
        let next = (((self.line_height + delta)
            .clamp(Self::MIN_LINE_HEIGHT, Self::MAX_LINE_HEIGHT))
            * 100.0)
            .round()
            / 100.0;
        if (next - self.line_height).abs() > 0.005 {
            self.line_height = next;
            true
        } else {
            false
        }
    }

    pub fn adjust_margin(&mut self, delta: i32) -> bool {
        let next = (self.side_margin + delta).clamp(Self::MIN_MARGIN, Self::MAX_MARGIN);
        if next != self.side_margin {
            self.side_margin = next;
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BookProgress {
    pub chapter_idx: usize,
    pub para_idx: usize,
    pub percent: u8,
    #[serde(default)]
    pub last_read_ts: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ProgressMode {
    #[default]
    ChapterPage,
    BookPage,
    BookPercent,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum LibrarySortMode {
    #[default]
    Recent,
    Title,
}

impl ProgressMode {
    pub fn next(self) -> Self {
        match self {
            Self::ChapterPage => Self::BookPage,
            Self::BookPage => Self::BookPercent,
            Self::BookPercent => Self::ChapterPage,
        }
    }
}

fn default_utc_offset() -> i32 {
    480
}

fn default_sleep_timeout() -> u32 {
    5
}

fn default_day_brightness() -> u8 {
    10
}
fn default_night_brightness() -> u8 {
    5
}

pub const SLEEP_TIMEOUT_OPTIONS: [u32; 4] = [3, 5, 10, 0];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppState {
    #[serde(default)]
    pub settings: LayoutSettings,
    #[serde(default = "default_utc_offset")]
    pub utc_offset_minutes: i32,
    #[serde(default)]
    pub progress_mode: ProgressMode,
    #[serde(default)]
    pub library_sort: LibrarySortMode,
    #[serde(default = "default_sleep_timeout")]
    pub sleep_timeout_mins: u32,
    #[serde(default = "default_day_brightness")]
    pub day_brightness: u8,
    #[serde(default = "default_night_brightness")]
    pub night_brightness: u8,
    #[serde(default)]
    pub night_mode: bool,
    #[serde(default)]
    pub books: HashMap<String, BookProgress>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            settings: LayoutSettings::default(),
            utc_offset_minutes: default_utc_offset(),
            progress_mode: ProgressMode::default(),
            library_sort: LibrarySortMode::default(),
            sleep_timeout_mins: default_sleep_timeout(),
            day_brightness: default_day_brightness(),
            night_brightness: default_night_brightness(),
            night_mode: false,
            books: HashMap::new(),
        }
    }
}

impl AppState {
    pub fn adjust_sleep_timeout(&mut self, dir: i32) -> bool {
        let cur_idx = SLEEP_TIMEOUT_OPTIONS
            .iter()
            .position(|&v| v == self.sleep_timeout_mins)
            .unwrap_or(1);
        let len = SLEEP_TIMEOUT_OPTIONS.len() as i32;
        let next_idx = ((cur_idx as i32 + dir).rem_euclid(len)) as usize;
        let next_val = SLEEP_TIMEOUT_OPTIONS[next_idx];
        if next_val != self.sleep_timeout_mins {
            self.sleep_timeout_mins = next_val;
            true
        } else {
            false
        }
    }
}

impl AppState {
    pub fn load(path: &Path) -> Self {
        let Ok(content) = fs::read_to_string(path) else {
            return Self::default();
        };
        match serde_json::from_str::<AppState>(&content) {
            Ok(mut state) => {
                state.settings = state.settings.clamped();
                state
            }
            Err(err) => {
                eprintln!(
                    "[easydu] warning: failed to parse state {}: {err}",
                    path.display()
                );
                Self::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create state dir failed: {e}"))?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("serialize state failed: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| format!("write temp state failed: {e}"))?;
        fs::rename(&tmp, path).map_err(|e| format!("rename state failed: {e}"))?;
        Ok(())
    }

    pub fn get_progress(&self, key: &str) -> Option<&BookProgress> {
        self.books.get(key)
    }

    pub fn set_progress(&mut self, key: String, progress: BookProgress) {
        self.books.insert(key, progress);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_save_load_roundtrip() {
        let path = std::env::temp_dir().join("easydu_state_test.json");
        let _ = fs::remove_file(&path);

        let mut state = AppState::default();
        assert!(state.settings.adjust_font_size(4.0));
        assert!(state.settings.adjust_line_height(0.10));
        assert!(state.settings.adjust_margin(-16));
        state.set_progress(
            "/mnt/us/documents/books/demo.epub".to_string(),
            BookProgress {
                chapter_idx: 3,
                para_idx: 12,
                percent: 42,
                last_read_ts: 1_700_000_000,
            },
        );
        state.save(&path).expect("save should succeed");

        let loaded = AppState::load(&path);
        assert_eq!(loaded.settings, state.settings);
        assert_eq!(
            loaded.get_progress("/mnt/us/documents/books/demo.epub"),
            Some(&BookProgress {
                chapter_idx: 3,
                para_idx: 12,
                percent: 42,
                last_read_ts: 1_700_000_000,
            })
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn settings_clamp_properly() {
        let mut s = LayoutSettings::default();
        assert!(!s.adjust_font_size(-100.0) || s.font_size == LayoutSettings::MIN_FONT_SIZE);
        assert_eq!(s.font_size, LayoutSettings::MIN_FONT_SIZE);
        assert!(!s.adjust_font_size(-4.0));
        s.adjust_margin(500);
        assert_eq!(s.side_margin, LayoutSettings::MAX_MARGIN);
    }

    #[test]
    fn sleep_timeout_cycles_properly() {
        let mut state = AppState::default();
        assert_eq!(state.sleep_timeout_mins, 5);
        assert!(state.adjust_sleep_timeout(1));
        assert_eq!(state.sleep_timeout_mins, 10);
        assert!(state.adjust_sleep_timeout(1));
        assert_eq!(state.sleep_timeout_mins, 0);
        assert!(state.adjust_sleep_timeout(1));
        assert_eq!(state.sleep_timeout_mins, 3);
        assert!(state.adjust_sleep_timeout(-1));
        assert_eq!(state.sleep_timeout_mins, 0);
    }
}
