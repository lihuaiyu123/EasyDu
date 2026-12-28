use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const DEFAULT_STATE_PATH: &str = "/mnt/us/easydu/state.json";

/// fsync the parent directory after an atomic rename so the new
/// directory entry itself survives power loss (file fsync alone
/// does not guarantee the rename is durable). Best-effort.
pub(crate) fn sync_parent_dir(path: &Path) {
    if let Some(parent) = path.parent() {
        let dir_path = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        if let Ok(dir) = fs::File::open(dir_path) {
            let _ = dir.sync_all();
        }
    }
}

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
        let def = Self::default();
        Self {
            font_size: if self.font_size.is_finite() {
                self.font_size
                    .clamp(Self::MIN_FONT_SIZE, Self::MAX_FONT_SIZE)
            } else {
                def.font_size
            },
            line_height: if self.line_height.is_finite() {
                ((self
                    .line_height
                    .clamp(Self::MIN_LINE_HEIGHT, Self::MAX_LINE_HEIGHT)
                    * 100.0)
                    .round())
                    / 100.0
            } else {
                def.line_height
            },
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
    #[serde(default)]
    pub para_byte_offset: usize,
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
    pub swap_page_keys: bool,
    #[serde(default)]
    pub show_footer_status: bool,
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
            swap_page_keys: false,
            show_footer_status: false,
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
    /// Clamp every numeric field to its sane range, whatever the
    /// state file contained.
    pub fn clamped(mut self) -> Self {
        self.settings = self.settings.clamped();
        self.utc_offset_minutes = self.utc_offset_minutes.clamp(-720, 840);
        if !SLEEP_TIMEOUT_OPTIONS.contains(&self.sleep_timeout_mins) {
            self.sleep_timeout_mins = default_sleep_timeout();
        }
        self.day_brightness = self.day_brightness.min(24);
        self.night_brightness = self.night_brightness.min(24);
        for progress in self.books.values_mut() {
            progress.chapter_idx = progress.chapter_idx.min(1_000_000);
            progress.para_idx = progress.para_idx.min(10_000_000);
            progress.percent = progress.percent.min(100);
        }
        self
    }

    pub fn load(path: &Path) -> Self {
        // Refuse absurdly large state files instead of reading
        // them whole into memory.
        if fs::metadata(path).map(|m| m.len() > 8 * 1024 * 1024).unwrap_or(false) {
            eprintln!("[easydu] warning: state {} too large, using defaults", path.display());
            return Self::default();
        }
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Self::default();
            }
            Err(err) => {
                let bak = PathBuf::from(format!("{}.bak", path.display()));
                let _ = fs::copy(path, &bak);
                eprintln!(
                    "[easydu] warning: failed to read state {}: {err}; backed up to {}",
                    path.display(),
                    bak.display()
                );
                return Self::default();
            }
        };
        match serde_json::from_slice::<AppState>(&bytes) {
            Ok(state) => state.clamped(),
            Err(err) => {
                // Preserve the corrupt file for inspection/recovery before
                // falling back to defaults (a later save would overwrite it).
                let bak = PathBuf::from(format!("{}.bak", path.display()));
                match fs::copy(path, &bak) {
                    Ok(_) => eprintln!(
                        "[easydu] warning: failed to parse state {}: {err}; backed up to {}",
                        path.display(),
                        bak.display()
                    ),
                    Err(copy_err) => eprintln!(
                        "[easydu] warning: failed to parse state {}: {err}; backup to {} failed: {copy_err}",
                        path.display(),
                        bak.display()
                    ),
                }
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
        {
            let mut file =
                fs::File::create(&tmp).map_err(|e| format!("create temp state failed: {e}"))?;
            file.write_all(json.as_bytes())
                .map_err(|e| format!("write temp state failed: {e}"))?;
            // Flush to storage before rename so a power loss cannot leave
            // an empty/truncated state file behind.
            file.sync_all()
                .map_err(|e| format!("sync temp state failed: {e}"))?;
        }
        fs::rename(&tmp, path).map_err(|e| format!("rename state failed: {e}"))?;
        sync_parent_dir(path);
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
                para_byte_offset: 128,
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
                para_byte_offset: 128,
                percent: 42,
                last_read_ts: 1_700_000_000,
            })
        );
        let legacy: BookProgress =
            serde_json::from_str(r#"{"chapter_idx":1,"para_idx":5,"percent":20}"#)
                .expect("legacy BookProgress JSON should deserialize");
        assert_eq!(legacy.para_byte_offset, 0);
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

    #[test]
    fn state_fields_clamped_on_load() {
        let path = std::env::temp_dir().join(format!(
            "easydu_state_clamp_test_{}.json",
            std::process::id()
        ));
        fs::write(
            &path,
            r#"{"settings":{"font_size":999.0,"line_height":0.1,"side_margin":-5},
                "utc_offset_minutes":99999,"sleep_timeout_mins":777,
                "day_brightness":250,"night_brightness":99,
                "books":{"b":{"chapter_idx":99999999,"para_idx":999999999,"percent":250}}}"#,
        )
        .unwrap();
        let loaded = AppState::load(&path);
        assert_eq!(loaded.settings.font_size, LayoutSettings::MAX_FONT_SIZE);
        assert_eq!(loaded.settings.line_height, LayoutSettings::MIN_LINE_HEIGHT);
        assert_eq!(loaded.settings.side_margin, LayoutSettings::MIN_MARGIN);
        assert_eq!(loaded.utc_offset_minutes, 840);
        assert_eq!(loaded.sleep_timeout_mins, 5);
        assert_eq!(loaded.day_brightness, 24);
        assert_eq!(loaded.night_brightness, 24);
        let prog = loaded.get_progress("b").unwrap();
        assert_eq!(prog.percent, 100);
        assert!(prog.chapter_idx <= 1_000_000);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn corrupt_state_is_backed_up_before_defaults() {
        let path = std::env::temp_dir().join(format!(
            "easydu_state_corrupt_test_{}.json",
            std::process::id()
        ));
        let bak = PathBuf::from(format!("{}.bak", path.display()));
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&bak);
        fs::write(&path, "{not json").unwrap();

        let loaded = AppState::load(&path);
        assert_eq!(loaded.settings, LayoutSettings::default());
        assert_eq!(fs::read_to_string(&bak).unwrap(), "{not json");
        // Original is untouched until an explicit save.
        assert_eq!(fs::read_to_string(&path).unwrap(), "{not json");

        loaded.save(&path).unwrap();
        assert_eq!(AppState::load(&path).settings, LayoutSettings::default());
        // Backup of the corrupt original survives the save.
        assert_eq!(fs::read_to_string(&bak).unwrap(), "{not json");
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&bak);
    }
}
