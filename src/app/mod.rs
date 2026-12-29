use crate::ai::cache::AiCache;
use crate::ai::client::{parse_ai_markdown, AiBlock};
use crate::ai::config::AiConfig;
use crate::ai::term_cache::{parse_and_strip_mem_lines, TermCache, TermEntry};
use crate::covers::{CoverCache, COVER_H, COVER_W};
use crate::device;
use crate::dict::cleaner::is_pos_header;
use crate::dict::{DictEngine, LookupResult};
use crate::display::canvas::{wrap_paragraph_lines, wrap_rich_spans, Canvas, FontSet, TextSpan};
use crate::display::fbink::RefreshMode;
use crate::epub::{BookEntry, EpubBook, Paragraph, TocItem};
use crate::input::evdev::InputEvent;
#[cfg(test)]
use crate::reader::paginate_chapter_with_measure;
use crate::reader::{
    build_scrolled_lines, extract_before_after_context, extract_passage_context, extract_text_range,
    hit_test_visible_pos,
    hit_test_visible_pos_with_measure, hit_test_word, line_word_boxes, page_for_para,
    page_for_para_offset, page_visible_lines, paginate_chapter_with_images,
    paginate_chapter_with_measure_and_images, Page, TextPos,
    VisibleLine, WordHit,
};
use crate::ssh::SshSettings;
use crate::state::{AppState, BookProgress, LayoutSettings, LibrarySortMode, ProgressMode};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

const COLOR_WHITE: u8 = 255;
const COLOR_BLACK: u8 = 0;
const COLOR_DARK: u8 = 44;
const COLOR_GRAY: u8 = 115;
const COLOR_LIGHT_GRAY: u8 = 205;
const COLOR_SOFT_BG: u8 = 238;
const COLOR_WORD_HL: u8 = 228;

const TOP_BAR_H: i32 = 128;
const LIB_FOOTER_H: i32 = 96;
const READER_FOOTER_H: i32 = 96;
const READER_TOP_PAD: i32 = 56;
const READER_BOTTOM_PAD: i32 = 24;

const GRID_COLS: usize = 3;
const GRID_ROWS: usize = 2;
const BOOKS_PER_PAGE: usize = GRID_COLS * GRID_ROWS;
const GRID_MARGIN_X: i32 = 64;
const GRID_COL_GAP: i32 = 52;
const GRID_ROW_START_Y: i32 = 160;
const GRID_ROW_STEP_Y: i32 = 700;
const GRID_CELL_W: i32 = COVER_W as i32;
const GRID_CELL_H: i32 = 650;
const GRID_COVER_H: i32 = COVER_H as i32;

const BACK_BTN_W: i32 = 210;
const BRIGHTNESS_STEPS: u8 = 20;

/// Device frontlight is 0..=24; the UI exposes 1..=20 steps （格）.
/// Step 1 is the dimmest lit level, step 20 is full brightness.
fn brightness_step(level: u8) -> u8 {
    let level = level.clamp(1, device::FRONTLIGHT_MAX);
    ((level as f32 / device::FRONTLIGHT_MAX as f32) * BRIGHTNESS_STEPS as f32)
        .round()
        .clamp(1.0, BRIGHTNESS_STEPS as f32) as u8
}

fn brightness_level_for_step(step: u8) -> u8 {
    let step = step.clamp(1, BRIGHTNESS_STEPS);
    ((step as f32 / BRIGHTNESS_STEPS as f32) * device::FRONTLIGHT_MAX as f32)
        .round()
        .clamp(1.0, device::FRONTLIGHT_MAX as f32) as u8
}

/// Snap any stored/device level onto the 1..=20 step grid.
fn snap_brightness(level: u8) -> u8 {
    brightness_level_for_step(brightness_step(level))
}

/// Top y of the "x/20 格" label in display settings: above the +/−
/// buttons (32px text ends 10px before the button top) so the +
/// button, drawn after the label, never covers it.
fn brightness_step_label_y(btn_y: i32) -> i32 {
    btn_y - 42
}

/// X coordinate of the boundary before cell `i` (0..=20) of a
/// brightness bar. Fill and tick marks share this one function so
/// they can never disagree by a cell (the old round-fill /
/// truncating-tick mix showed one extra lit cell at steps
/// 3, 4, 8, 9, 13, 14, 18, 19).
fn brightness_cell_boundary(bar_x0: i32, bar_w: i32, i: i32) -> i32 {
    bar_x0 + bar_w * i.clamp(0, BRIGHTNESS_STEPS as i32) / BRIGHTNESS_STEPS as i32
}

/// Map a tap fraction along the bar to a step: the cell tapped is
/// the step shown (floor + 1), matching the per-cell rendering.
fn brightness_step_from_frac(frac: f32) -> u8 {
    ((frac.clamp(0.0, 1.0) * BRIGHTNESS_STEPS as f32).floor() as i32 + 1)
        .clamp(1, BRIGHTNESS_STEPS as i32) as u8
}

/// Shared 20-cell brightness bar (dropdown row and display
/// settings main/night bars). Lit cells are black, unlit cells
/// keep a visible track with mid-gray ticks, and the border is
/// drawn last so it stays complete over the fill.
fn render_brightness_bar(
    canvas: &mut Canvas,
    bar_x0: i32,
    bar_y: i32,
    bar_w: i32,
    bar_h: i32,
    step: u8,
    border_t: i32,
) {
    let step = step.clamp(1, BRIGHTNESS_STEPS) as i32;
    for i in 0..BRIGHTNESS_STEPS as i32 {
        let cx0 = brightness_cell_boundary(bar_x0, bar_w, i);
        let cx1 = brightness_cell_boundary(bar_x0, bar_w, i + 1);
        let color = if i < step { COLOR_BLACK } else { COLOR_WHITE };
        canvas.fill_rect(cx0, bar_y, (cx1 - cx0).max(0), bar_h, color);
    }
    for i in 1..BRIGHTNESS_STEPS as i32 {
        let tx = brightness_cell_boundary(bar_x0, bar_w, i);
        let color = if i < step { COLOR_WHITE } else { COLOR_GRAY };
        canvas.fill_rect(tx, bar_y, 1, bar_h, color);
    }
    canvas.draw_rect_border(bar_x0, bar_y, bar_w, bar_h, border_t, COLOR_BLACK);
}

/// Clamp a saved chapter index into range; None for a 0-chapter book
/// (chapter_count() - 1 would underflow).
fn clamp_chapter_idx(saved: usize, chapter_count: usize) -> Option<usize> {
    if chapter_count == 0 {
        None
    } else {
        Some(saved.min(chapter_count - 1))
    }
}

/// Back-button width follows the label so long names （‹ 设备设置）
/// never squeeze or overlap the title/time next to it.
fn back_button_width(label: &str) -> i32 {
    (72 + label.chars().count() as i32 * 32).clamp(BACK_BTN_W, 380)
}
const MENU_SIDE_MARGIN: i32 = 52;
const MENU_TAB_W: i32 = 156;
const MENU_BTN_H: i32 = 72;

const CITY_PICKER_H: i32 = 840;
const DISPLAY_NIGHT_TOGGLE_W: i32 = 230;
const CITY_PICKER_HEADER_H: i32 = 88;
const CITY_PICKER_FOOTER_H: i32 = 92;
const CITY_PICKER_COLS: usize = 3;
const CITY_PICKER_ROWS: usize = 6;
const CITY_PICKER_PER_PAGE: usize = CITY_PICKER_COLS * CITY_PICKER_ROWS;
const CITY_PICKER_GAP: i32 = 20;
const CITY_PICKER_BTN_H: i32 = 88;
const OVERLAY_ROW_H: i32 = 108;
const BRIGHTNESS_MINUS_X: i32 = 280;
/// Quick-menu row order (library and reader dropdowns share it):
/// night mode first, brightness second, so the brightness row
/// sits a full row (108px) below the title bar and the touch
/// that opens the menu at the top can never land on it.
/// Rendering, tap handling and the refresh band all derive the
/// brightness row's y from these constants.
const QUICK_MENU_WIFI_ROW: i32 = 0;
const QUICK_MENU_NIGHT_ROW: i32 = 1;
const QUICK_MENU_BRIGHTNESS_ROW: i32 = 2;

fn quick_menu_row_y(row: i32) -> i32 {
    TOP_BAR_H + row * OVERLAY_ROW_H
}

fn quick_menu_brightness_row_y() -> i32 {
    quick_menu_row_y(QUICK_MENU_BRIGHTNESS_ROW)
}
const OVERLAY_BTN_W: i32 = 104;
const OVERLAY_BTN_H: i32 = 72;
const OVERLAY_VAL_W: i32 = 180;
const BRIGHTNESS_BAR_H: i32 = 34;
const SSH_KEY_ROWS: [&str; 4] = ["qwertyuiop", "asdfghjkl", "zxcvbnm", "1234567890"];

const TOC_BOTTOM_RESERVE: i32 = 120;
const TOC_ROW_H: i32 = 128;
const TOC_TRIANGLE_COL_W: i32 = 88;
const TOC_INDENT_STEP: i32 = 52;
const TOC_TRIANGLE_SIZE: i32 = 28;
const TOC_SCROLLBAR_W: i32 = 34;
const TOC_SCROLLBAR_HIT_W: i32 = 72;

const CARD_MARGIN_X: i32 = 52;
const CARD_PAD_X: i32 = 42;
const CARD_SCROLLBAR_RESERVE: i32 = 30;
const CARD_LOCAL_H: i32 = 820;
const CARD_FOOTER_H: i32 = 132;
const CARD_BTN_H: i32 = 88;
const CARD_AI_BTN_W: i32 = 340;
const CARD_CLOSE_BTN_W: i32 = 300;
const CARD_BTN_GAP: i32 = 60;

const ACTION_BAR_W: i32 = 590;
const ACTION_BAR_H: i32 = 104;
const ACTION_BAR_BTN_H: i32 = 76;
const ACTION_BAR_PAD: i32 = 24;
const ACTION_BAR_GAP: i32 = 22;
const ACTION_BAR_TRANS_W: i32 = 260;
const ACTION_BAR_EXPLAIN_W: i32 = 260;

const PASSAGE_TRANSLATE_CACHE_TAG: &str = "__passage_translate__";
const PASSAGE_EXPLAIN_CACHE_TAG: &str = "__passage_explain_v4__";
const WORD_EXPLAIN_CACHE_TAG_PREFIX: &str = "__word_v2__:";
const PASSAGE_EXPLAIN_CONTEXT_CHARS: usize = 700;

fn word_ai_cache_key(book_key: &str, word: &str, sentence: &str) -> String {
    AiCache::make_key(
        book_key,
        &format!("{WORD_EXPLAIN_CACHE_TAG_PREFIX}{word}"),
        sentence,
    )
}

fn action_bar_buttons(bar: &CardRect) -> [(i32, i32); 2] {
    let b0_x0 = bar.x + ACTION_BAR_PAD;
    let b0_x1 = b0_x0 + ACTION_BAR_TRANS_W;
    let b1_x0 = b0_x1 + ACTION_BAR_GAP;
    let b1_x1 = b1_x0 + ACTION_BAR_EXPLAIN_W;
    [(b0_x0, b0_x1), (b1_x0, b1_x1)]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassageAiKind {
    Translate,
    Explain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionPhase {
    Dragging,
    ActionBar,
    Loading(PassageAiKind),
    ResultCard(PassageAiKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardDragState {
    Swipe { total_dy: i32 },
    Scrollbar { target_scroll: i32 },
}

#[derive(Debug, Clone)]
pub struct TextSelection {
    pub anchor: TextPos,
    pub end: TextPos,
    pub anchor_xy: (i32, i32),
    pub scroll_y_px: i32,
    pub allow_corner_scroll: bool,
    pub was_in_corner: bool,
    pub phase: SelectionPhase,
    pub selected_text: String,
    pub context: String,
    pub before_context: String,
    pub after_context: String,
    pub translate_text: Option<String>,
    pub translate_error: Option<String>,
    pub translate_cached: bool,
    pub explain_text: Option<String>,
    pub explain_error: Option<String>,
    pub explain_cached: bool,
    pub scroll: i32,
    pub max_scroll: i32,
    pub body_top: i32,
    pub body_h: i32,
    pub drag_state: Option<CardDragState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiRequestKind {
    WordExplain,
    PassageTranslate,
    PassageExplain,
}

fn card_footer_button_bounds(rect: &CardRect) -> (i32, i32, i32, i32) {
    let total_w = CARD_AI_BTN_W + CARD_BTN_GAP + CARD_CLOSE_BTN_W;
    let left_x0 = rect.x + (rect.w - total_w) / 2;
    let left_x1 = left_x0 + CARD_AI_BTN_W;
    let close_x0 = left_x1 + CARD_BTN_GAP;
    let close_x1 = close_x0 + CARD_CLOSE_BTN_W;
    (left_x0, left_x1, close_x0, close_x1)
}

const FULL_REFRESH_EVERY_TURNS: u32 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardMode {
    LocalDict,
    AiLoading,
    AiExplain,
}

#[derive(Debug, Clone)]
pub struct CardRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl CardRect {
    fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Debug, Clone)]
pub struct WordCard {
    pub hit: WordHit,
    pub dict: LookupResult,
    pub mode: CardMode,
    pub local_scroll: i32,
    pub local_max_scroll: i32,
    pub ai_text: Option<String>,
    pub ai_error: Option<String>,
    pub ai_cached: bool,
    pub ai_scroll: i32,
    pub ai_max_scroll: i32,
    pub ai_body_top: i32,
    pub ai_body_h: i32,
    pub drag_state: Option<CardDragState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderMenuState {
    Closed,
    TopBar,
    Settings,
    #[allow(dead_code)]
    DisplaySettings,
    Toc {
        scroll_px: i32,
    },
    CityPicker {
        province_idx: Option<usize>,
        city_idx: Option<usize>,
        page: usize,
    },
}

pub struct ReaderSession {
    pub book: EpubBook,
    pub chapter_idx: usize,
    pub paragraphs: Vec<Paragraph>,
    pub pages: Vec<Page>,
    pub page_idx: usize,
    pub menu_state: ReaderMenuState,
    pub toc_expanded: HashSet<usize>,
    pub toc_pending_scroll_px: Option<i32>,
    pub book_page_counts: Option<Vec<usize>>,
    pub book_toc_offsets: Option<Vec<usize>>,
    pub jump_back: Option<(usize, usize)>,
    pub word_card: Option<WordCard>,
    pub selection: Option<TextSelection>,
    pub chapter_images: HashMap<String, crate::epub::DecodedImage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PageCacheEntry {
    counts: Vec<usize>,
    #[serde(default)]
    toc_offsets: Vec<usize>,
}

pub enum Screen {
    Library { page_idx: usize },
    Reader(ReaderSession),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateResult {
    None,
    Redraw { flashing: bool },
    /// Full-screen redraw with an explicit waveform (e.g. night-mode
    /// toggle: GC16 partial instead of a black flash).
    RedrawMode { mode: RefreshMode },
    /// Horizontal band redraw with an explicit waveform (the
    /// user-local RedrawRegionMode, folded in); `main` renders the
    /// full frame first for non-AUTO bands, reader bands for AUTO.
    RedrawRegion {
        top_y: i32,
        height: i32,
        mode: RefreshMode,
    },
    FetchAi,
    SetScreensaverCity,
    SshChanged,
    Exit,
}

struct SshPasswordEntry {
    first: String,
    current: String,
    confirming: bool,
    uppercase: bool,
    error: Option<String>,
}

pub struct AiRequest {
    pub request_id: u64,
    pub kind: AiRequestKind,
    pub cache_key: String,
    pub word: String,
    pub title: String,
    pub author: String,
    pub context: String,
    pub chapter_title: String,
    pub before_context: String,
    pub after_context: String,
    pub cached_terms: Vec<String>,
    pub cached_term_meaning: Option<String>,
}

pub struct App {
    pub screen: Screen,
    pub width: i32,
    pub height: i32,
    pub books: Vec<BookEntry>,
    pub state: AppState,
    state_path: Option<PathBuf>,
    pub dict: DictEngine,
    pub ai_config: AiConfig,
    pub ai_cache: AiCache,
    ai_cache_path: Option<PathBuf>,
    pub term_cache: TermCache,
    term_cache_path: Option<PathBuf>,
    pending_explain_meta: Option<(u64, String, Vec<(String, TermEntry)>)>,
    pub error_banner: Option<String>,
    pub frontlight: u8,
    pub library_menu: LibraryMenuState,
    cover_cache: CoverCache,
    /// Set when whole-book page counts need computing (cache
    /// miss); main draws a notice first, then calls
    /// `compute_pending_page_counts`, so the UI never freezes
    /// silently on a big book.
    pending_page_counts: bool,
    /// First frame only: render covers from cache without decoding
    /// EPUBs; main clears this after the first draw and idle-time
    /// warming fills covers in (user-local startup optimization).
    pub defer_cover_decode: bool,
    page_cache: HashMap<String, PageCacheEntry>,
    page_cache_path: Option<PathBuf>,
    turns_since_full_refresh: u32,
    pub screensaver_city: String,
    pub screensaver_lat: f64,
    pub screensaver_lon: f64,
    pending_screensaver_city: Option<(String, f64, f64)>,
    next_ai_request_id: u64,
    active_ai_request_id: Option<u64>,
    cached_battery: Option<(Option<u8>, std::time::Instant)>,
    pub wifi_enabled: Option<bool>,
    pub ssh_settings: SshSettings,
    pub ssh_enabled_requested: bool,
    pub ssh_running: bool,
    pub ssh_message: String,
    ssh_password_entry: Option<SshPasswordEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryMenuState {
    Closed,
    Quick,
    Settings,
    #[allow(dead_code)]
    DisplaySettings,
    CityPicker {
        province_idx: Option<usize>,
        city_idx: Option<usize>,
        page: usize,
        /// True when entered from 设备设置， false from the quick menu;
        /// decides where the back button returns to.
        return_to_settings: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuKey {
    Library(LibraryMenuState),
    Reader(ReaderMenuState),
}

struct MenuSnapshot {
    panel_h: i32,
    menu: MenuKey,
    screen_key: (usize, usize, usize),
    night_mode: bool,
    brightness_step: u8,
    /// Footer progress label flips 本章->全书 when counts arrive;
    /// that change is below the menu band, so it must not be
    /// squeezed into a band refresh.
    page_counts_ready: bool,
}

impl App {
    pub fn new(
        width: i32,
        height: i32,
        books: Vec<BookEntry>,
        mut state: AppState,
        state_path: Option<PathBuf>,
        dict: DictEngine,
        ai_config: AiConfig,
        ai_cache: AiCache,
        ai_cache_path: Option<PathBuf>,
    ) -> Self {
        // Write snapped values back so stored day/night levels are
        // always on the 1..=20 step grid, whichever mode is active.
        state.day_brightness = snap_brightness(state.day_brightness);
        state.night_brightness = snap_brightness(state.night_brightness);
        let fallback_fl = if state.night_mode {
            state.night_brightness
        } else {
            state.day_brightness
        };
        // Show the device's actual level (snapped to the step grid)
        // instead of forcing the stored level at startup; the stored
        // day/night level applies on the next toggle/adjustment.
        let frontlight = snap_brightness(
            device::get_frontlight()
                .unwrap_or(fallback_fl)
                .clamp(device::FRONTLIGHT_MIN, device::FRONTLIGHT_MAX),
        );
        let cover_dir = state_path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.join("covers")));
        let page_cache_path = state_path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.join("pagecache.json")));
        let term_cache_path = ai_cache_path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.join("term_cache.json")));
        let term_cache = term_cache_path
            .as_deref()
            .map(TermCache::load)
            .unwrap_or_default();
        let page_cache = page_cache_path
            .as_deref()
            .map(Self::load_page_cache)
            .unwrap_or_default();
        let mut app = Self {
            screen: Screen::Library { page_idx: 0 },
            width,
            height,
            books,
            state,
            state_path,
            dict,
            ai_config,
            ai_cache,
            ai_cache_path,
            term_cache,
            term_cache_path,
            pending_explain_meta: None,
            error_banner: None,
            frontlight,
            library_menu: LibraryMenuState::Closed,
            cover_cache: CoverCache::new(cover_dir),
            pending_page_counts: false,
            defer_cover_decode: true,
            page_cache,
            page_cache_path,
            turns_since_full_refresh: 0,
            screensaver_city: "蔚县".to_string(),
            screensaver_lat: 39.84,
            screensaver_lon: 114.57,
            pending_screensaver_city: None,
            next_ai_request_id: 1,
            active_ai_request_id: None,
            cached_battery: None,
            wifi_enabled: device::get_wifi_enabled(),
            ssh_settings: SshSettings::load(),
            ssh_enabled_requested: false,
            ssh_running: false,
            ssh_message: "已关闭".to_string(),
            ssh_password_entry: None,
        };
        app.sort_books();
        app
    }

    pub fn sort_books(&mut self) {
        let books_progress = &self.state.books;
        match self.state.library_sort {
            LibrarySortMode::Recent => {
                self.books.sort_by_cached_key(|b| {
                    let ts = books_progress
                        .get(&b.key)
                        .map(|p| p.last_read_ts)
                        .unwrap_or(0);
                    (std::cmp::Reverse(ts), b.title.to_lowercase())
                });
            }
            LibrarySortMode::Title => {
                self.books.sort_by_cached_key(|b| b.title.to_lowercase());
            }
        }
    }

    fn grid_cell_rect(slot: usize) -> (i32, i32) {
        let col = (slot % GRID_COLS) as i32;
        let row = (slot / GRID_COLS) as i32;
        let x = GRID_MARGIN_X + col * (GRID_CELL_W + GRID_COL_GAP);
        let y = GRID_ROW_START_Y + row * GRID_ROW_STEP_Y;
        (x, y)
    }

    /// Reader menu call-up zone: full top strip (y < TOP_BAR_H),
    /// matching Kindle's top-edge dropdown trigger.
    fn is_reader_menu_tap(&self, _x: i32, y: i32) -> bool {
        y >= 0 && y < TOP_BAR_H
    }

    fn load_page_cache(path: &std::path::Path) -> HashMap<String, PageCacheEntry> {
        if fs::metadata(path).map(|m| m.len() > 4 * 1024 * 1024).unwrap_or(false) {
            return HashMap::new();
        }
        let Ok(raw) = fs::read_to_string(path) else {
            return HashMap::new();
        };
        let mut cache: HashMap<String, PageCacheEntry> =
            serde_json::from_str(&raw).unwrap_or_default();
        // Bound growth from orphaned keys (replaced books, layout
        // changes): keep an arbitrary subset, counts recompute.
        while cache.len() > 256 {
            let Some(k) = cache.keys().next().cloned() else { break };
            cache.remove(&k);
        }
        cache
    }

    fn save_page_cache(&self) {
        let Some(ref path) = self.page_cache_path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string(&self.page_cache) {
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, json).is_ok() && fs::rename(&tmp, path).is_ok() {
                crate::state::sync_parent_dir(path);
            }
        }
    }

    fn page_cache_key(&self, book_key: &str, book_path: &std::path::Path) -> String {
        let body_height = self.height - READER_TOP_PAD - READER_FOOTER_H - READER_BOTTOM_PAD;
        let body_width = self.width - self.state.settings.side_margin * 2;
        // File fingerprint: replacing the EPUB at the same path
        // must not reuse the old book's page counts.
        let fingerprint = match fs::metadata(book_path) {
            Ok(meta) => {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| format!("{}.{:09}", d.as_secs(), d.subsec_nanos()))
                    .unwrap_or_default();
                format!("{}|{}", meta.len(), mtime)
            }
            Err(_) => String::new(),
        };
        format!(
            "{book_key}|{fingerprint}|{:.1}|{:.2}|{}|{body_width}x{body_height}|v4",
            self.state.settings.font_size,
            self.state.settings.line_height,
            self.state.settings.side_margin
        )
    }

    /// Cache-hit path only: on a miss, flag `pending_page_counts`
    /// instead of freezing the UI laying out every chapter.
    /// Main draws a notice, then calls `compute_pending_page_counts`.
    fn ensure_book_page_counts(&mut self, _fonts: Option<&FontSet>) {
        let (book_key, book_path, ch_count, toc_len, needs_compute) = match self.screen {
            Screen::Reader(ref s) => (
                s.book.key.clone(),
                s.book.path.clone(),
                s.book.chapter_count(),
                s.book.toc.len(),
                s.book_page_counts.is_none() || s.book_toc_offsets.is_none(),
            ),
            _ => return,
        };
        if !needs_compute {
            return;
        }
        let cache_key = self.page_cache_key(&book_key, &book_path);
        if let Some(cached) = self.page_cache.get(&cache_key).cloned() {
            if cached.counts.len() == ch_count && cached.toc_offsets.len() == toc_len {
                if let Screen::Reader(ref mut s) = self.screen {
                    s.book_page_counts = Some(cached.counts);
                    s.book_toc_offsets = Some(cached.toc_offsets);
                }
                return;
            }
        }
        self.pending_page_counts = true;
    }

    pub fn page_counts_pending(&self) -> bool {
        self.pending_page_counts
    }

    /// The expensive whole-book layout, run by main after the
    /// notice frame is on screen.
    pub fn compute_pending_page_counts(&mut self, fonts: Option<&FontSet>) {
        if !self.pending_page_counts {
            return;
        }
        self.pending_page_counts = false;
        let (book_key, book_path, ch_count, toc_by_chapter, toc_len) = match self.screen {
            Screen::Reader(ref s)
                if s.book_page_counts.is_none() || s.book_toc_offsets.is_none() =>
            {
                let mut grouped: HashMap<usize, Vec<(usize, Option<String>)>> = HashMap::new();
                for (toc_idx, item) in s.book.toc.iter().enumerate() {
                    grouped
                        .entry(item.chapter_idx)
                        .or_default()
                        .push((toc_idx, item.anchor.clone()));
                }
                (
                    s.book.key.clone(),
                    s.book.path.clone(),
                    s.book.chapter_count(),
                    grouped,
                    s.book.toc.len(),
                )
            }
            _ => return,
        };
        let cache_key = self.page_cache_key(&book_key, &book_path);

        let mut counts = Vec::with_capacity(ch_count);
        let mut toc_offsets = vec![0usize; toc_len];
        let mut load_failed = false;
        for ch_idx in 0..ch_count {
            let page_cnt = match self.screen {
                Screen::Reader(ref s) if ch_idx == s.chapter_idx => {
                    if let Some(entries) = toc_by_chapter.get(&ch_idx) {
                        for (toc_idx, anchor) in entries {
                            toc_offsets[*toc_idx] = anchor
                                .as_deref()
                                .and_then(|a| Self::find_anchor_page(&s.paragraphs, &s.pages, a))
                                .unwrap_or(0);
                        }
                    }
                    s.pages.len().max(1)
                }
                Screen::Reader(ref s) => match s.book.load_chapter(ch_idx) {
                    Ok(paras) => {
                        let pages = self.layout_paragraphs(&paras, fonts);
                        if let Some(entries) = toc_by_chapter.get(&ch_idx) {
                            for (toc_idx, anchor) in entries {
                                toc_offsets[*toc_idx] = anchor
                                    .as_deref()
                                    .and_then(|a| Self::find_anchor_page(&paras, &pages, a))
                                    .unwrap_or(0);
                            }
                        }
                        pages.len().max(1)
                    }
                    Err(_) => {
                        load_failed = true;
                        1
                    }
                },
                _ => 1,
            };
            counts.push(page_cnt);
        }

        // A failed chapter load yields placeholder counts; keep them
        // in memory for this session but never persist them, or the
        // wrong total would stick in pagecache.json forever.
        if !load_failed {
            self.page_cache.insert(
                cache_key,
                PageCacheEntry {
                    counts: counts.clone(),
                    toc_offsets: toc_offsets.clone(),
                },
            );
            self.save_page_cache();
        }
        if let Screen::Reader(ref mut s) = self.screen {
            s.book_page_counts = Some(counts);
            s.book_toc_offsets = Some(toc_offsets);
        }
        self.record_current_progress();
    }

    /// Notice frame shown before the page-count layout runs.
    pub fn render_page_count_notice(&mut self, canvas: &mut Canvas, fonts: &FontSet) {
        self.render(canvas, fonts);
        let (bg, fg) = if self.state.night_mode {
            (COLOR_BLACK, COLOR_WHITE)
        } else {
            (COLOR_WHITE, COLOR_BLACK)
        };
        let box_w = 640.min(self.width - 80).max(200);
        let box_h = 160;
        let box_x = (self.width - box_w) / 2;
        let box_y = (self.height - box_h) / 2;
        canvas.fill_rect(box_x, box_y, box_w, box_h, bg);
        canvas.draw_rect_border(box_x, box_y, box_w, box_h, 3, fg);
        canvas.draw_text_centered(
            fonts,
            box_x,
            box_y,
            box_w,
            box_h,
            "正在计算全书页数…",
            36.0,
            fg,
        );
    }

    fn book_page_position(s: &ReaderSession) -> Option<(usize, usize)> {
        let counts = s.book_page_counts.as_ref()?;
        if counts.is_empty() {
            return None;
        }
        let before: usize = counts.iter().take(s.chapter_idx).sum();
        let cur = before + s.page_idx + 1;
        let total: usize = counts.iter().sum::<usize>().max(1);
        Some((cur.min(total), total))
    }

    fn current_chapter_title(s: &ReaderSession) -> String {
        if !s.book.toc.is_empty() {
            let idx = Self::active_toc_index(s);
            if let Some(item) = s.book.toc.get(idx) {
                let t = item.title.trim();
                if !t.is_empty() {
                    return t.to_string();
                }
            }
        }
        s.paragraphs
            .iter()
            .find(|p| p.is_heading && !p.text.trim().is_empty())
            .map(|p| p.text.trim().to_string())
            .unwrap_or_default()
    }

    pub fn cancel_active_ai_request(&mut self) {
        self.active_ai_request_id = None;
        self.pending_explain_meta = None;
    }

    pub fn pending_ai_request(&mut self) -> Option<AiRequest> {
        let Screen::Reader(ref s) = self.screen else {
            return None;
        };
        let mut build = |kind: AiRequestKind,
                         cache_key: String,
                         word: String,
                         title: String,
                         author: String,
                         context: String,
                         chapter_title: String,
                         before_context: String,
                         after_context: String,
                         cached_terms: Vec<String>,
                         cached_term_meaning: Option<String>| {
            let request_id = self.next_ai_request_id;
            self.next_ai_request_id = self.next_ai_request_id.wrapping_add(1).max(1);
            self.active_ai_request_id = Some(request_id);
            AiRequest {
                request_id,
                kind,
                cache_key,
                word,
                title,
                author,
                context,
                chapter_title,
                before_context,
                after_context,
                cached_terms,
                cached_term_meaning,
            }
        };
        if let Some(ref card) = s.word_card {
            if card.mode == CardMode::AiLoading {
                let cache_key = word_ai_cache_key(&s.book.key, &card.hit.word, &card.hit.sentence);
                let word = card.hit.word.clone();
                let title = s.book.title.clone();
                let author = s.book.author.clone();
                let context = card.hit.sentence.clone();
                let chapter_title = Self::current_chapter_title(s);
                let before_context = card.hit.context_before.clone();
                let after_context = card.hit.context_after.clone();
                let cached_term_meaning = self
                    .term_cache
                    .get_exact_term(&s.book.key, &card.hit.word)
                    .map(|(_, e)| e.meaning);
                return Some(build(
                    AiRequestKind::WordExplain,
                    cache_key,
                    word,
                    title,
                    author,
                    context,
                    chapter_title,
                    before_context,
                    after_context,
                    Vec::new(),
                    cached_term_meaning,
                ));
            }
        }
        if let Some(ref sel) = s.selection {
            if let SelectionPhase::Loading(kind) = sel.phase {
                let (req_kind, tag) = match kind {
                    PassageAiKind::Translate => {
                        (AiRequestKind::PassageTranslate, PASSAGE_TRANSLATE_CACHE_TAG)
                    }
                    PassageAiKind::Explain => {
                        (AiRequestKind::PassageExplain, PASSAGE_EXPLAIN_CACHE_TAG)
                    }
                };
                let cache_key = AiCache::make_key(&s.book.key, tag, &sel.selected_text);
                let word = sel.selected_text.clone();
                let title = s.book.title.clone();
                let author = s.book.author.clone();
                let context = sel.context.clone();
                let (chapter_title, before_context, after_context, matched_terms) =
                    if kind == PassageAiKind::Explain {
                        let matched = self
                            .term_cache
                            .find_cached_terms(&s.book.key, &sel.selected_text);
                        (
                            Self::current_chapter_title(s),
                            sel.before_context.clone(),
                            sel.after_context.clone(),
                            matched,
                        )
                    } else {
                        (String::new(), String::new(), String::new(), Vec::new())
                    };
                let cached_terms = matched_terms.iter().map(|(_, e)| e.term.clone()).collect();
                let req = build(
                    req_kind,
                    cache_key,
                    word,
                    title,
                    author,
                    context,
                    chapter_title,
                    before_context,
                    after_context,
                    cached_terms,
                    None,
                );
                if kind == PassageAiKind::Explain {
                    self.pending_explain_meta =
                        Some((req.request_id, s.book.key.clone(), matched_terms));
                } else {
                    self.pending_explain_meta = None;
                }
                return Some(req);
            }
        }
        None
    }

    pub fn finish_ai_request(
        &mut self,
        request_id: u64,
        cache_key: String,
        result: Result<String, String>,
    ) -> bool {
        let explain_meta = if self
            .pending_explain_meta
            .as_ref()
            .is_some_and(|(id, _, _)| *id == request_id)
        {
            self.pending_explain_meta.take()
        } else {
            None
        };
        let is_explain = explain_meta.is_some()
            || cache_key.contains(&format!("|{PASSAGE_EXPLAIN_CACHE_TAG}|"));

        let final_result = match result {
            Ok(raw) if is_explain => {
                let (book_key, matched_terms) = match explain_meta {
                    Some((_, bk, mt)) => (bk, mt),
                    None => {
                        let bk = cache_key.split('|').next().unwrap_or("").to_string();
                        (bk, Vec::new())
                    }
                };
                let (mut cleaned, new_terms) = parse_and_strip_mem_lines(&raw, &book_key);
                let mut term_dirty = false;
                for entry in new_terms {
                    if self.term_cache.upsert(entry) {
                        term_dirty = true;
                    }
                }
                for (key, _) in &matched_terms {
                    if self.term_cache.increment_hit(key) {
                        term_dirty = true;
                    }
                }
                if term_dirty {
                    if let Some(ref path) = self.term_cache_path {
                        if let Err(err) = self.term_cache.save(path) {
                            eprintln!("[easydu-ai] warning: term cache save failed: {err}");
                        }
                    }
                }
                // Only append pre-matched cached terms; newly extracted terms
                // are already rendered under "# 解读" -> "- **特殊词与用语**".
                if !matched_terms.is_empty() {
                    cleaned.push_str("\n\n# 已记词条");
                    for (_, entry) in &matched_terms {
                        cleaned.push_str(&format!("\n- **{}**：{}", entry.term, entry.meaning));
                    }
                }
                Ok(cleaned)
            }
            other => other,
        };

        if let Ok(ref text) = final_result {
            self.ai_cache.insert(cache_key, text.clone());
            if let Some(ref path) = self.ai_cache_path {
                if let Err(err) = self.ai_cache.save(path) {
                    eprintln!("[easydu-ai] warning: cache save failed: {err}");
                }
            }
        }
        if self.active_ai_request_id != Some(request_id) {
            return false;
        }
        self.active_ai_request_id = None;
        if let Screen::Reader(ref mut s) = self.screen {
            if let Some(ref mut card) = s.word_card {
                if card.mode == CardMode::AiLoading {
                    card.mode = CardMode::AiExplain;
                    card.ai_scroll = 0;
                    card.ai_max_scroll = 0;
                    card.drag_state = None;
                    card.ai_cached = false;
                    match final_result {
                        Ok(text) => {
                            card.ai_text = Some(text);
                            card.ai_error = None;
                        }
                        Err(err) => {
                            card.ai_text = None;
                            card.ai_error = Some(err);
                        }
                    }
                    return true;
                }
            }
            if let Some(ref mut sel) = s.selection {
                if let SelectionPhase::Loading(kind) = sel.phase {
                    sel.phase = SelectionPhase::ResultCard(kind);
                    sel.scroll = 0;
                    sel.max_scroll = 0;
                    sel.drag_state = None;
                    match kind {
                        PassageAiKind::Translate => {
                            sel.translate_cached = false;
                            match final_result {
                                Ok(text) => {
                                    sel.translate_text = Some(text);
                                    sel.translate_error = None;
                                }
                                Err(err) => {
                                    sel.translate_text = None;
                                    sel.translate_error = Some(err);
                                }
                            }
                        }
                        PassageAiKind::Explain => {
                            sel.explain_cached = false;
                            match final_result {
                                Ok(text) => {
                                    sel.explain_text = Some(text);
                                    sel.explain_error = None;
                                }
                                Err(err) => {
                                    sel.explain_text = None;
                                    sel.explain_error = Some(err);
                                }
                            }
                        }
                    }
                    return true;
                }
            }
        }
        false
    }

    pub fn handle_event(&mut self, event: InputEvent, fonts: Option<&FontSet>) -> UpdateResult {
        if self.ssh_password_entry.is_some() {
            return self.handle_ssh_password_entry(event);
        }
        let before = self.menu_snapshot();
        let tap_y = match event {
            InputEvent::Tap { y, .. } | InputEvent::LongPress { y, .. } => Some(y),
            _ => None,
        };
        let result = match self.screen {
            Screen::Library { .. } => self.handle_library(event, fonts),
            Screen::Reader(_) => self.handle_reader(event, fonts),
        };
        self.menu_transition_result(before, tap_y, result)
    }

    /// Height from screen top covered by the open menu panel
    /// (top bar included), 0 when no menu is open.
    fn menu_panel_height(&self) -> i32 {
        match self.screen {
            Screen::Library { .. } => match self.library_menu {
                LibraryMenuState::Closed => 0,
                LibraryMenuState::Quick => TOP_BAR_H + 7 * OVERLAY_ROW_H,
                LibraryMenuState::Settings => TOP_BAR_H + 660,
                LibraryMenuState::DisplaySettings => TOP_BAR_H + 640,
                LibraryMenuState::CityPicker { .. } => TOP_BAR_H + CITY_PICKER_H,
            },
            Screen::Reader(ref sess) => match sess.menu_state {
                ReaderMenuState::Closed => 0,
                ReaderMenuState::TopBar => TOP_BAR_H + 7 * OVERLAY_ROW_H,
                ReaderMenuState::Settings => TOP_BAR_H + 560 + 2 * OVERLAY_ROW_H,
                ReaderMenuState::DisplaySettings => TOP_BAR_H + 640,
                ReaderMenuState::Toc { .. } => TOP_BAR_H + self.toc_panel_height(),
                ReaderMenuState::CityPicker { .. } => TOP_BAR_H + CITY_PICKER_H,
            },
        }
    }

    fn menu_snapshot(&self) -> MenuSnapshot {
        let (menu, screen_key) = match self.screen {
            Screen::Library { page_idx } => (
                MenuKey::Library(self.library_menu),
                (0usize, page_idx, 0usize),
            ),
            Screen::Reader(ref sess) => (
                MenuKey::Reader(sess.menu_state),
                (1usize, sess.chapter_idx, sess.page_idx),
            ),
        };
        MenuSnapshot {
            panel_h: self.menu_panel_height(),
            menu,
            screen_key,
            night_mode: self.state.night_mode,
            brightness_step: self.active_brightness_step(),
            page_counts_ready: matches!(
                self.screen,
                Screen::Reader(ref s) if s.book_page_counts.is_some()
            ),
        }
    }

    /// Menu open/close/switch: full-screen GC16 partial.
    /// GL16 (band or full-screen, with or without a
    /// wait-for-complete fence) left severe overlapping ghosting
    /// of menu vs covers on device: per FBInk's fbink.h, GL16 is
    /// a "from white to any" waveform, so over dark covers (or
    /// dark menu text when closing) it under-drives pixels and
    /// the previous frame shows through. GC16 is "from any to
    /// any" with the lowest ghosting; with is_flashing=false it
    /// updates only changed pixels, no black flash. The shim
    /// fences it with wait-for-complete and logs each refresh.
    /// Brightness-row adjustments still refresh just their band.
    /// Night-mode toggles keep a full redraw but without the flash.
    /// Anything that changed the underlying page/screen, or carries
    /// a side effect (Exit/SSH/AI/city), passes through untouched.
    fn menu_transition_result(
        &self,
        before: MenuSnapshot,
        tap_y: Option<i32>,
        result: UpdateResult,
    ) -> UpdateResult {
        let UpdateResult::Redraw { .. } = result else {
            return result;
        };
        let after = self.menu_snapshot();
        if after.screen_key != before.screen_key
            || after.page_counts_ready != before.page_counts_ready
        {
            return result;
        }
        if after.night_mode != before.night_mode {
            return UpdateResult::RedrawMode {
                mode: RefreshMode::Gc16Partial,
            };
        }
        if after.menu != before.menu {
            if matches!(after.menu, MenuKey::Library(_)) {
                return UpdateResult::Redraw { flashing: false };
            }
            return UpdateResult::RedrawMode {
                mode: RefreshMode::Gc16Partial,
            };
        }
        if after.brightness_step != before.brightness_step && after.panel_h > 0 {
            let (top_y, height) = match after.menu {
                MenuKey::Library(LibraryMenuState::DisplaySettings)
                | MenuKey::Reader(ReaderMenuState::DisplaySettings) => {
                    if self.state.night_mode {
                        // Night mode displays two synced brightness bars; refresh both together.
                        (TOP_BAR_H + 64, 440)
                    } else if tap_y.is_some_and(|y| y >= TOP_BAR_H + 350) {
                        (TOP_BAR_H + 364, 140)
                    } else {
                        (TOP_BAR_H + 64, 140)
                    }
                }
                _ => (quick_menu_brightness_row_y(), OVERLAY_ROW_H),
            };
            return UpdateResult::RedrawRegion {
                top_y,
                height,
                mode: RefreshMode::Gc16Partial,
            };
        }
        result
    }

    fn save_state(&self) {
        if let Some(ref path) = self.state_path {
            if let Err(err) = self.state.save(path) {
                eprintln!("[easydu] warning: failed saving state: {err}");
            }
        }
    }

    /// Wake-from-sleep frontlight restore: snap onto the step
    /// grid (the device may report 0 / an unsnapped level, which
    /// would make the first − tap turn the light ON).
    pub fn restore_frontlight(&mut self, level: u8) {
        let prev = self.frontlight;
        let level = snap_brightness(level);
        self.frontlight = level;
        device::set_frontlight_logged(level, Some(prev), "restore-frontlight");
    }

    pub fn set_ssh_runtime(&mut self, running: bool, message: String) {
        self.ssh_running = running;
        self.ssh_message = message;
    }

    fn save_ssh_settings(&mut self) -> UpdateResult {
        match self.ssh_settings.save() {
            Ok(()) => UpdateResult::SshChanged,
            Err(error) => {
                self.ssh_message = error;
                UpdateResult::Redraw { flashing: false }
            }
        }
    }

    pub fn warm_next_visible_cover(&mut self) -> bool {
        let cur_page = match self.screen {
            Screen::Library { page_idx } => page_idx,
            _ => return false,
        };
        let start = cur_page * BOOKS_PER_PAGE;
        let end = (start + BOOKS_PER_PAGE).min(self.books.len());
        for idx in start..end {
            let book = self.books[idx].clone();
            if !self.cover_cache.is_cached(&book) {
                return self.cover_cache.warm_one(&book);
            }
        }
        false
    }

    fn ssh_key_width(&self, count: i32) -> i32 {
        let w = self.width - MENU_SIDE_MARGIN * 2;
        (w - 16 - 8 * (count - 1)) / count
    }

    fn handle_ssh_password_entry(&mut self, event: InputEvent) -> UpdateResult {
        // Slow on-device taps arrive as LongPress; treat as Tap here.
        let (InputEvent::Tap { x, y } | InputEvent::LongPress { x, y }) = event else {
            return UpdateResult::None;
        };
        let screen_width = self.width;
        let Some(entry) = self.ssh_password_entry.as_mut() else {
            return UpdateResult::None;
        };
        let button_y = 1000;
        if y >= button_y && y <= button_y + 84 {
            let x0 = MENU_SIDE_MARGIN;
            let x1 = self.width - MENU_SIDE_MARGIN;
            if x < x0 || x > x1 {
                return UpdateResult::None;
            }
            let gap = 16;
            let button_w = (self.width - MENU_SIDE_MARGIN * 2 - gap * 3) / 4;
            let button = ((x - x0) / (button_w + gap)).clamp(0, 3);
            match button {
                0 => {
                    self.ssh_password_entry = None;
                    return UpdateResult::Redraw { flashing: false };
                }
                1 => {
                    entry.uppercase = !entry.uppercase;
                    return UpdateResult::Redraw { flashing: false };
                }
                2 => {
                    entry.current.clear();
                    entry.error = None;
                    return UpdateResult::Redraw { flashing: false };
                }
                _ => {
                    if !entry.confirming {
                        if entry.current.chars().count() < 8 {
                            entry.error = Some("密码至少需要 8 个字符".into());
                            return UpdateResult::Redraw { flashing: false };
                        }
                        entry.first = std::mem::take(&mut entry.current);
                        entry.confirming = true;
                        entry.error = None;
                        return UpdateResult::Redraw { flashing: false };
                    }
                    if entry.current != entry.first {
                        entry.current.clear();
                        entry.error = Some("两次输入不一致，请重输".into());
                        return UpdateResult::Redraw { flashing: false };
                    }
                    let password = std::mem::take(&mut entry.current);
                    self.ssh_password_entry = None;
                    if let Err(error) = self.ssh_settings.set_password(&password) {
                        self.ssh_message = error;
                        return UpdateResult::Redraw { flashing: false };
                    }
                    return self.save_ssh_settings();
                }
            }
        }

        let row_y0 = 510;
        let row_h = 88;
        let row_gap = 14;
        for (row_idx, row) in SSH_KEY_ROWS.iter().enumerate() {
            let top = row_y0 + row_idx as i32 * (row_h + row_gap);
            if y < top || y > top + row_h {
                continue;
            }
            let count = row.chars().count() as i32 + if row_idx == 2 { 1 } else { 0 };
            let key_w = ((screen_width - MENU_SIDE_MARGIN * 2) - 16 - 8 * (count - 1)) / count;
            let row_width = key_w * count + 8 * (count - 1);
            let left = (self.width - row_width) / 2;
            let idx = ((x - left) / (key_w + 8)).clamp(0, count - 1) as usize;
            if x < left || x > left + row_width {
                return UpdateResult::None;
            }
            if row_idx == 2 && idx == 7 {
                entry.current.pop();
                entry.error = None;
            } else if entry.current.chars().count() < 64 {
                if let Some(ch) = row.chars().nth(idx) {
                    entry.current.push(if entry.uppercase {
                        ch.to_ascii_uppercase()
                    } else {
                        ch
                    });
                    entry.error = None;
                }
            }
            return UpdateResult::Redraw { flashing: false };
        }
        UpdateResult::None
    }

    fn render_ssh_password_entry(&self, canvas: &mut Canvas, fonts: &FontSet) {
        let Some(entry) = self.ssh_password_entry.as_ref() else {
            return;
        };
        let x = MENU_SIDE_MARGIN;
        let y = 220;
        let w = self.width - MENU_SIDE_MARGIN * 2;
        let h = 900;
        canvas.fill_rect(x, y, w, h, COLOR_WHITE);
        canvas.draw_rect_border(x, y, w, h, 4, COLOR_BLACK);
        let title = if entry.confirming {
            "再次输入密码"
        } else {
            "设置独立 SSH 密码"
        };
        canvas.draw_text_centered(fonts, x + 20, y + 24, w - 40, 64, title, 38.0, COLOR_BLACK);
        let mask = "*".repeat(entry.current.chars().count());
        canvas.draw_text_centered(fonts, x + 24, y + 112, w - 48, 70, &mask, 42.0, COLOR_DARK);
        canvas.draw_text_centered(
            fonts,
            x + 24,
            y + 182,
            w - 48,
            44,
            "至少 8 个字符；点按键盘输入",
            25.0,
            COLOR_GRAY,
        );
        if let Some(error) = entry.error.as_deref() {
            canvas.draw_text_centered(fonts, x + 24, y + 226, w - 48, 44, error, 25.0, COLOR_BLACK);
        }
        for (row_idx, row) in SSH_KEY_ROWS.iter().enumerate() {
            let chars: Vec<char> = row.chars().collect();
            let count = chars.len() as i32 + if row_idx == 2 { 1 } else { 0 };
            let key_w = self.ssh_key_width(count);
            let row_width = key_w * count + 8 * (count - 1);
            let left = (self.width - row_width) / 2;
            let top = 510 + row_idx as i32 * 102;
            for (idx, ch) in chars.iter().enumerate() {
                let bx = left + idx as i32 * (key_w + 8);
                canvas.fill_rect(bx, top, key_w, 88, COLOR_SOFT_BG);
                canvas.draw_rect_border(bx, top, key_w, 88, 2, COLOR_BLACK);
                let key = if entry.uppercase {
                    ch.to_ascii_uppercase().to_string()
                } else {
                    ch.to_string()
                };
                canvas.draw_text_centered(fonts, bx, top, key_w, 88, &key, 32.0, COLOR_BLACK);
            }
            if row_idx == 2 {
                let bx = left + 7 * (key_w + 8);
                canvas.fill_rect(bx, top, key_w, 88, COLOR_SOFT_BG);
                canvas.draw_rect_border(bx, top, key_w, 88, 2, COLOR_BLACK);
                canvas.draw_text_centered(fonts, bx, top, key_w, 88, "⌫", 30.0, COLOR_BLACK);
            }
        }
        let labels = [
            "取消",
            if entry.uppercase { "小写" } else { "大写" },
            "清空",
            if entry.confirming {
                "保存"
            } else {
                "下一步"
            },
        ];
        let gap = 16;
        let button_w = (w - gap * 3) / 4;
        for (idx, label) in labels.iter().enumerate() {
            let bx = x + idx as i32 * (button_w + gap);
            canvas.fill_rect(bx, 1000, button_w, 84, COLOR_SOFT_BG);
            canvas.draw_rect_border(bx, 1000, button_w, 84, 2, COLOR_BLACK);
            canvas.draw_text_centered(fonts, bx, 1000, button_w, 84, label, 28.0, COLOR_BLACK);
        }
    }

    fn library_page_count(&self) -> usize {
        if self.books.is_empty() {
            1
        } else {
            (self.books.len() + BOOKS_PER_PAGE - 1) / BOOKS_PER_PAGE
        }
    }

    fn handle_library(&mut self, event: InputEvent, fonts: Option<&FontSet>) -> UpdateResult {
        let cur_page = match self.screen {
            Screen::Library { page_idx } => page_idx,
            _ => return UpdateResult::None,
        };
        if self.library_menu != LibraryMenuState::Closed {
            // Slow on-device taps arrive as LongPress; treat as Tap
            // while a menu is open (same as the library center zone).
            let (InputEvent::Tap { x, y } | InputEvent::LongPress { x, y }) = event else {
                return UpdateResult::None;
            };
            if y < TOP_BAR_H {
                if let Some(label) = self.library_back_label() {
                    let back_x1 = MENU_SIDE_MARGIN + back_button_width(label);
                    if x >= MENU_SIDE_MARGIN - 16 && x <= back_x1 + 16 {
                        self.library_go_back();
                        return UpdateResult::Redraw { flashing: false };
                    }
                }
            }
            match self.library_menu {
                LibraryMenuState::Quick => {
                    let panel_bottom = TOP_BAR_H + 7 * OVERLAY_ROW_H;
                    if y < TOP_BAR_H || y >= panel_bottom {
                        self.library_menu = LibraryMenuState::Closed;
                        // Wrapper turns this into a full-screen GC16
                        // partial; a GL16 band (user-local) ghosted
                        // badly over covers on device.
                        return UpdateResult::Redraw { flashing: false };
                    }
                    let row = (y - TOP_BAR_H).div_euclid(OVERLAY_ROW_H);
                    match row {
                        QUICK_MENU_WIFI_ROW => {
                            self.toggle_wifi();
                            return UpdateResult::Redraw { flashing: false };
                        }
                        QUICK_MENU_NIGHT_ROW => {
                            self.toggle_night_mode();
                            return UpdateResult::Redraw { flashing: true };
                        }
                        QUICK_MENU_BRIGHTNESS_ROW => {
                            // Require the tap clearly inside the row's
                            // control band (user-local guard against
                            // accidental top/bottom-border hits).
                            let row_y = quick_menu_brightness_row_y();
                            if y < row_y + 12 || y > row_y + OVERLAY_ROW_H - 12 {
                                return UpdateResult::None;
                            }
                            if !self.handle_brightness_row_tap(x) { return UpdateResult::None; }
                        }
                        3 => {
                            self.state.library_sort = match self.state.library_sort { LibrarySortMode::Recent => LibrarySortMode::Title, LibrarySortMode::Title => LibrarySortMode::Recent };
                            self.sort_books();
                            self.save_state();
                        }
                        4 => { self.ssh_enabled_requested = !self.ssh_enabled_requested; return UpdateResult::SshChanged; }
                        5 => self.library_menu = LibraryMenuState::Settings,
                        6 => { self.save_state(); return UpdateResult::Exit; }
                        _ => {}
                        }
                    return UpdateResult::Redraw { flashing: false };
                }
                LibraryMenuState::DisplaySettings => return self.handle_display_settings_tap(x, y),
                LibraryMenuState::CityPicker { province_idx, city_idx, page, return_to_settings } => {
                    return self.handle_library_city_picker_tap(x, y, province_idx, city_idx, page, return_to_settings)
                }
                LibraryMenuState::Settings => return self.handle_library_settings_tap(x, y),
                LibraryMenuState::Closed => {}
            }
        }
        let total_pages = self.library_page_count();

        match event {
            InputEvent::KeyPrevPage | InputEvent::SwipeRight => {
                if cur_page > 0 {
                    self.screen = Screen::Library {
                        page_idx: cur_page - 1,
                    };
                    self.error_banner = None;
                    return UpdateResult::Redraw { flashing: false };
                }
                UpdateResult::None
            }
            InputEvent::KeyNextPage | InputEvent::SwipeLeft => {
                if cur_page + 1 < total_pages {
                    self.screen = Screen::Library {
                        page_idx: cur_page + 1,
                    };
                    self.error_banner = None;
                    return UpdateResult::Redraw { flashing: false };
                }
                UpdateResult::None
            }
            InputEvent::SwipeUp
            | InputEvent::SwipeDown
            | InputEvent::HoldMove { .. }
            | InputEvent::HoldEnd { .. }
            | InputEvent::VerticalDrag { .. }
            | InputEvent::VerticalDragEnd => UpdateResult::None,
            InputEvent::Tap { x, y } | InputEvent::LongPress { x, y } => {
                // Top-bar-height tap anywhere along the top edge opens
                // the dropdown directly (Kindle-like). Cover taps below
                // are unaffected.
                if y >= 0 && y < TOP_BAR_H {
                    self.wifi_enabled = device::get_wifi_enabled();
                    self.library_menu = LibraryMenuState::Quick;
                    return UpdateResult::Redraw { flashing: false };
                }
                let start = cur_page * BOOKS_PER_PAGE;
                let end = (start + BOOKS_PER_PAGE).min(self.books.len());
                for (slot, idx) in (start..end).enumerate() {
                    let (cx, cy) = Self::grid_cell_rect(slot);
                    if x >= cx && x <= cx + GRID_CELL_W && y >= cy && y <= cy + GRID_CELL_H {
                        return self.open_book(idx, fonts);
                    }
                }
                let footer_y = self.height - LIB_FOOTER_H;
                if y >= footer_y {
                    if x < self.width / 2 && cur_page > 0 {
                        self.error_banner = None;
                        self.screen = Screen::Library {
                            page_idx: cur_page - 1,
                        };
                        return UpdateResult::Redraw { flashing: false };
                    } else if x >= self.width / 2 && cur_page + 1 < total_pages {
                        self.error_banner = None;
                        self.screen = Screen::Library {
                            page_idx: cur_page + 1,
                        };
                        return UpdateResult::Redraw { flashing: false };
                    }
                }
                UpdateResult::None
            }
            InputEvent::OrientationChanged { .. } => UpdateResult::None,
        }
    }

    fn handle_library_settings_tap(&mut self, x: i32, y: i32) -> UpdateResult {
        let start_y = TOP_BAR_H + 104;
        if y < TOP_BAR_H || y >= TOP_BAR_H + 660 {
            self.library_menu = LibraryMenuState::Quick;
            return UpdateResult::Redraw { flashing: false };
        }
        if y < start_y || y >= start_y + 5 * OVERLAY_ROW_H {
            return UpdateResult::None;
        }
        let row = (y - start_y).div_euclid(OVERLAY_ROW_H);
        let (minus_x0, minus_x1, _, _, plus_x0, plus_x1) = self.settings_row_control_bounds();
        match row {
            0 => {
                let dir = if x >= minus_x0 && x <= minus_x1 {
                    -1
                } else if x >= plus_x0 && x <= plus_x1 {
                    1
                } else {
                    0
                };
                if dir != 0 && self.state.adjust_sleep_timeout(dir) {
                    self.save_state();
                    return UpdateResult::Redraw { flashing: false };
                }
            }
            1 => {
                if x >= plus_x0 {
                    self.ssh_enabled_requested = !self.ssh_enabled_requested;
                    return UpdateResult::SshChanged;
                }
            }
            2 => {
                if x >= plus_x0 {
                    self.ssh_password_entry = Some(SshPasswordEntry {
                        first: String::new(),
                        current: String::new(),
                        confirming: false,
                        uppercase: false,
                        error: None,
                    });
                    return UpdateResult::Redraw { flashing: false };
                }
            }
            3 => {
                if x >= plus_x0 {
                    self.ssh_settings.allow_passwordless = !self.ssh_settings.allow_passwordless;
                    return self.save_ssh_settings();
                }
            }
            4 => {
                self.library_menu = LibraryMenuState::CityPicker {
                    province_idx: None,
                    city_idx: None,
                    page: 0,
                    return_to_settings: true,
                };
                return UpdateResult::Redraw { flashing: false };
            }
            _ => {}
        }
        UpdateResult::None
    }

    fn handle_library_city_picker_tap(
        &mut self,
        x: i32,
        y: i32,
        province_idx: Option<usize>,
        city_idx: Option<usize>,
        page: usize,
        return_to_settings: bool,
    ) -> UpdateResult {
        use crate::screensaver::cities::PROVINCES;
        let parent = if return_to_settings {
            LibraryMenuState::Settings
        } else {
            LibraryMenuState::Quick
        };
        let panel_bottom = TOP_BAR_H + CITY_PICKER_H;
        if y >= panel_bottom {
            self.library_menu = parent;
            return UpdateResult::Redraw { flashing: false };
        }
        if y < TOP_BAR_H + CITY_PICKER_HEADER_H {
            let back_label = match (province_idx, city_idx) {
                (Some(p), Some(_)) if PROVINCES.get(p).is_some_and(|pr| pr.cities.len() > 1) => {
                    "‹ 选择城市"
                }
                (Some(_), _) => "‹ 选择省份",
                (None, _) => "",
            };
            let back_w = if back_label.is_empty() {
                0
            } else {
                back_button_width(back_label)
            };
            if x >= self.width - MENU_SIDE_MARGIN - 260 {
                self.library_menu = parent;
                return UpdateResult::Redraw { flashing: false };
            } else if province_idx.is_some() && x <= MENU_SIDE_MARGIN + back_w {
                let (next_p, next_c) = match (province_idx, city_idx) {
                    (Some(p), Some(_)) if PROVINCES.get(p).is_some_and(|pr| pr.cities.len() > 1) => {
                        (Some(p), None)
                    }
                    _ => (None, None),
                };
                self.library_menu = LibraryMenuState::CityPicker {
                    province_idx: next_p,
                    city_idx: next_c,
                    page: 0,
                    return_to_settings,
                };
                return UpdateResult::Redraw { flashing: false };
            }
            return UpdateResult::None;
        }
        let total = match (province_idx, city_idx) {
            (None, _) => PROVINCES.len(),
            (Some(p), None) => PROVINCES.get(p).map(|pr| pr.cities.len()).unwrap_or(0),
            (Some(p), Some(c)) => PROVINCES
                .get(p)
                .and_then(|pr| pr.cities.get(c))
                .map(|ct| ct.counties.len())
                .unwrap_or(0),
        };
        let total_pages = (total + CITY_PICKER_PER_PAGE - 1) / CITY_PICKER_PER_PAGE;
        let cur_page = page.min(total_pages.saturating_sub(1));
        if y >= panel_bottom - CITY_PICKER_FOOTER_H {
            if x <= MENU_SIDE_MARGIN + 200 && cur_page > 0 {
                self.library_menu = LibraryMenuState::CityPicker {
                    province_idx,
                    city_idx,
                    page: cur_page - 1,
                    return_to_settings,
                };
                return UpdateResult::Redraw { flashing: false };
            } else if x >= self.width - MENU_SIDE_MARGIN - 200 && cur_page + 1 < total_pages {
                self.library_menu = LibraryMenuState::CityPicker {
                    province_idx,
                    city_idx,
                    page: cur_page + 1,
                    return_to_settings,
                };
                return UpdateResult::Redraw { flashing: false };
            }
            return UpdateResult::None;
        }
        let start = cur_page * CITY_PICKER_PER_PAGE;
        let end = (start + CITY_PICKER_PER_PAGE).min(total);
        for local_idx in 0..(end - start) {
            if self.city_picker_cell_rect(local_idx).contains(x, y) {
                let idx = start + local_idx;
                match (province_idx, city_idx) {
                    (None, _) => {
                        if let Some(pr) = PROVINCES.get(idx) {
                            let next_c = if pr.cities.len() == 1 { Some(0) } else { None };
                            self.library_menu = LibraryMenuState::CityPicker {
                                province_idx: Some(idx),
                                city_idx: next_c,
                                page: 0,
                                return_to_settings,
                            };
                            return UpdateResult::Redraw { flashing: false };
                        }
                    }
                    (Some(p), None) => {
                        if let Some(city) = PROVINCES.get(p).and_then(|pr| pr.cities.get(idx)) {
                            if city.counties.len() == 1 {
                                let k = &city.counties[0];
                                self.screensaver_city = k.name.to_string();
                                self.screensaver_lat = k.lat;
                                self.screensaver_lon = k.lon;
                                self.pending_screensaver_city =
                                    Some((k.name.to_string(), k.lat, k.lon));
                                self.library_menu = parent;
                                return UpdateResult::SetScreensaverCity;
                            }
                            self.library_menu = LibraryMenuState::CityPicker {
                                province_idx: Some(p),
                                city_idx: Some(idx),
                                page: 0,
                                return_to_settings,
                            };
                            return UpdateResult::Redraw { flashing: false };
                        }
                    }
                    (Some(p), Some(c)) => {
                        if let Some(county) = PROVINCES
                            .get(p)
                            .and_then(|pr| pr.cities.get(c))
                            .and_then(|ct| ct.counties.get(idx))
                        {
                            self.screensaver_city = county.name.to_string();
                            self.screensaver_lat = county.lat;
                            self.screensaver_lon = county.lon;
                            self.pending_screensaver_city =
                                Some((county.name.to_string(), county.lat, county.lon));
                            self.library_menu = parent;
                            return UpdateResult::SetScreensaverCity;
                        }
                    }
                }
            }
        }
        UpdateResult::None
    }

    fn open_book(&mut self, book_idx: usize, fonts: Option<&FontSet>) -> UpdateResult {
        let entry = &self.books[book_idx];
        let book = match EpubBook::open(&entry.path) {
            Ok(b) => b,
            Err(err) => {
                eprintln!(
                    "[easydu] open book failed ({}): {err}",
                    entry.path.display()
                );
                self.error_banner = Some(format!("打开失败：{err}"));
                return UpdateResult::Redraw { flashing: false };
            }
        };

        let saved = self.state.get_progress(&book.key);
        let Some(chapter_idx) =
            clamp_chapter_idx(saved.map(|p| p.chapter_idx).unwrap_or(0), book.chapter_count())
        else {
            self.error_banner = Some("打开失败：这本书没有可读章节".to_string());
            return UpdateResult::Redraw { flashing: false };
        };
        let para_idx = saved.map(|p| p.para_idx).unwrap_or(0);
        let para_byte_offset = saved.map(|p| p.para_byte_offset).unwrap_or(0);

        let paragraphs = match book.load_chapter(chapter_idx) {
            Ok(p) => p,
            Err(err) => {
                eprintln!("[easydu] load chapter failed: {err}");
                self.error_banner = Some(format!("章节读取失败：{err}"));
                return UpdateResult::Redraw { flashing: false };
            }
        };

        let chapter_images = Self::load_images_for_layout(
            &book,
            &paragraphs,
            self.width,
            self.height,
            &self.state.settings,
        );
        let pages = Self::layout_paragraphs_with_images(
            self.width,
            self.height,
            &self.state.settings,
            &paragraphs,
            fonts,
            &chapter_images,
        );
        let page_idx = page_for_para_offset(&pages, para_idx, para_byte_offset);

        self.error_banner = None;
        self.turns_since_full_refresh = 0;
        self.screen = Screen::Reader(ReaderSession {
            book,
            chapter_idx,
            paragraphs,
            pages,
            page_idx,
            menu_state: ReaderMenuState::Closed,
            toc_expanded: HashSet::new(),
            toc_pending_scroll_px: None,
            book_page_counts: None,
            book_toc_offsets: None,
            jump_back: None,
            word_card: None,
            selection: None,
            chapter_images,
        });
        if self.state.progress_mode != ProgressMode::ChapterPage {
            self.ensure_book_page_counts(fonts);
        }
        self.record_current_progress();
        UpdateResult::RedrawMode {
            mode: RefreshMode::Gc16Partial,
        }
    }

    fn load_images_for_layout(
        book: &EpubBook,
        paragraphs: &[Paragraph],
        width: i32,
        height: i32,
        settings: &LayoutSettings,
    ) -> HashMap<String, crate::epub::DecodedImage> {
        let body_width = (width - settings.side_margin * 2).max(100);
        let body_height = (height - READER_TOP_PAD - READER_FOOTER_H - READER_BOTTOM_PAD).max(100);
        let max_img_h = ((body_height as f32) * 0.72).round() as i32;
        book.load_chapter_images(paragraphs, body_width, max_img_h)
    }

    fn layout_paragraphs_with_images(
        width: i32,
        height: i32,
        settings: &LayoutSettings,
        paragraphs: &[Paragraph],
        fonts: Option<&FontSet>,
        images: &HashMap<String, crate::epub::DecodedImage>,
    ) -> Vec<Page> {
        let body_top = READER_TOP_PAD;
        let body_height = height - READER_TOP_PAD - READER_FOOTER_H - READER_BOTTOM_PAD;
        let body_width = width - settings.side_margin * 2;
        let img_size = |path: &str| images.get(path).map(|d| (d.width, d.height));
        match fonts {
            Some(f) => paginate_chapter_with_images(
                paragraphs,
                body_top,
                body_height,
                body_width,
                settings,
                f,
                img_size,
            ),
            None => paginate_chapter_with_measure_and_images(
                paragraphs,
                body_top,
                body_height,
                body_width,
                settings,
                |s, sz| s.chars().count() as f32 * sz * 0.55,
                img_size,
            ),
        }
    }

    fn layout_paragraphs_with(
        width: i32,
        height: i32,
        settings: &LayoutSettings,
        paragraphs: &[Paragraph],
        fonts: Option<&FontSet>,
    ) -> Vec<Page> {
        let empty = HashMap::new();
        Self::layout_paragraphs_with_images(width, height, settings, paragraphs, fonts, &empty)
    }

    fn layout_paragraphs(&self, paragraphs: &[Paragraph], fonts: Option<&FontSet>) -> Vec<Page> {
        Self::layout_paragraphs_with(self.width, self.height, &self.state.settings, paragraphs, fonts)
    }

    fn toc_max_scroll_for_len(vis_len: usize, vp_h: i32) -> i32 {
        ((vis_len as i32) * TOC_ROW_H - vp_h).max(0)
    }

    fn compute_percent(
        chapter_idx: usize,
        chapter_count: usize,
        page_idx: usize,
        page_count: usize,
    ) -> u8 {
        if chapter_count == 0 {
            return 0;
        }
        let ch_frac = if page_count > 1 {
            page_idx as f32 / (page_count - 1) as f32
        } else {
            1.0
        };
        let overall = ((chapter_idx as f32 + ch_frac) / chapter_count as f32) * 100.0;
        overall.round().clamp(0.0, 100.0) as u8
    }

    pub fn sleep_timeout_mins(&self) -> u32 {
        self.state.sleep_timeout_mins
    }

    #[allow(dead_code)]
    pub fn set_screensaver_city_label(&mut self, city: impl Into<String>) {
        self.screensaver_city = city.into();
    }

    pub fn set_screensaver_location(&mut self, city: impl Into<String>, lat: f64, lon: f64) {
        self.screensaver_city = city.into();
        self.screensaver_lat = lat;
        self.screensaver_lon = lon;
    }

    pub fn take_pending_screensaver_city(&mut self) -> Option<(String, f64, f64)> {
        self.pending_screensaver_city.take()
    }

    pub fn save_current_state(&mut self) {
        self.record_current_progress();
    }

    fn record_current_progress(&mut self) {
        let Screen::Reader(ref s) = self.screen else {
            return;
        };
        let (para_idx, para_byte_offset) = s
            .pages
            .get(s.page_idx)
            .map(|p| {
                p.lines
                    .first()
                    .map(|l| (l.para_idx, l.para_byte_start))
                    .unwrap_or((p.first_para_idx, 0))
            })
            .unwrap_or((0, 0));
        let percent = if let Some((cur, total)) = Self::book_page_position(s) {
            ((cur as f32 / total as f32) * 100.0)
                .round()
                .clamp(1.0, 100.0) as u8
        } else {
            Self::compute_percent(
                s.chapter_idx,
                s.book.chapter_count(),
                s.page_idx,
                s.pages.len(),
            )
        };
        let now_ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let key = s.book.key.clone();
        self.state.set_progress(
            key,
            BookProgress {
                chapter_idx: s.chapter_idx,
                para_idx,
                para_byte_offset,
                percent,
                last_read_ts: now_ts,
            },
        );
        self.save_state();
    }

    fn card_rect(&self, card: &WordCard) -> CardRect {
        let w = self.width - CARD_MARGIN_X * 2;
        match card.mode {
            CardMode::LocalDict | CardMode::AiLoading => {
                let h = CARD_LOCAL_H.min(self.height - 160);
                let y = if card.hit.line_y >= self.height / 2 {
                    44
                } else {
                    self.height - h - 44
                };
                CardRect {
                    x: CARD_MARGIN_X,
                    y,
                    w,
                    h,
                }
            }
            CardMode::AiExplain => {
                let h = (self.height - 130).max(CARD_LOCAL_H);
                CardRect {
                    x: CARD_MARGIN_X,
                    y: (self.height - h) / 2,
                    w,
                    h,
                }
            }
        }
    }

    fn full_card_rect(&self) -> CardRect {
        let w = self.width - CARD_MARGIN_X * 2;
        let h = (self.height - 130).max(CARD_LOCAL_H);
        CardRect {
            x: CARD_MARGIN_X,
            y: (self.height - h) / 2,
            w,
            h,
        }
    }

    fn visible_lines_for_session(
        &self,
        s: &ReaderSession,
        scroll_y_px: i32,
    ) -> (Vec<VisibleLine>, i32) {
        if scroll_y_px <= 0 {
            return (page_visible_lines(&s.pages, s.page_idx), 0);
        }
        let body_top = READER_TOP_PAD;
        let body_bottom = self.height - READER_FOOTER_H - READER_BOTTOM_PAD;
        let para_gap = (self.state.settings.font_size * 0.45).round() as i32;
        build_scrolled_lines(
            &s.pages,
            s.page_idx,
            scroll_y_px,
            body_top,
            body_bottom,
            para_gap,
        )
    }

    fn hit_pos_in_lines(
        &self,
        lines: &[VisibleLine],
        x: i32,
        y: i32,
        fonts: Option<&FontSet>,
    ) -> Option<TextPos> {
        let margin = self.state.settings.side_margin;
        let body_w = self.width - margin * 2;
        match fonts {
            Some(f) => hit_test_visible_pos(lines, x, y, margin, body_w, f),
            None => hit_test_visible_pos_with_measure(lines, x, y, margin, body_w, |s, sz| {
                s.chars().count() as f32 * sz * 0.55
            }),
        }
    }

    fn selection_dirty_band(&self, lines: &[VisibleLine], a: TextPos, b: TextPos) -> (i32, i32) {
        let min_top = READER_TOP_PAD;
        let max_bot = self.height - READER_FOOTER_H;
        let mut top: Option<i32> = None;
        let mut bot: Option<i32> = None;
        let lo = (a.page_idx, a.line_idx).min((b.page_idx, b.line_idx));
        let hi = (a.page_idx, a.line_idx).max((b.page_idx, b.line_idx));
        for vl in lines {
            let key = (vl.page_idx, vl.line_idx);
            if key >= lo && key <= hi {
                top = Some(top.map_or(vl.line.y - 8, |m| m.min(vl.line.y - 8)));
                let line_bot = vl.line.y + vl.line.line_height + 8;
                bot = Some(bot.map_or(line_bot, |m| m.max(line_bot)));
            }
        }
        match (top, bot) {
            (Some(t), Some(bt)) => {
                let y0 = t.clamp(min_top, max_bot);
                let y1 = bt.clamp(y0, max_bot);
                (y0, (y1 - y0).max(1))
            }
            _ => (min_top, (max_bot - min_top).max(1)),
        }
    }

    fn action_bar_rect(&self) -> CardRect {
        let x = (self.width - ACTION_BAR_W - 24).max(24);
        let center_y = self.height / 2;
        let max_y = (self.height - READER_FOOTER_H - ACTION_BAR_H - 16).max(24);
        let y = (center_y - ACTION_BAR_H / 2).clamp(24, max_y);
        CardRect {
            x,
            y,
            w: ACTION_BAR_W,
            h: ACTION_BAR_H,
        }
    }

    fn handle_reader(&mut self, event: InputEvent, fonts: Option<&FontSet>) -> UpdateResult {
        let (has_card, has_selection, menu_state) = match self.screen {
            Screen::Reader(ref s) => (s.word_card.is_some(), s.selection.is_some(), s.menu_state),
            _ => return UpdateResult::None,
        };

        if has_card {
            return self.handle_word_card(event);
        }

        if has_selection {
            return self.handle_selection(event, fonts);
        }

        if menu_state != ReaderMenuState::Closed {
            return self.handle_reader_overlay(event, fonts);
        }

        match event {
            // LongPress anywhere (including top lines of text) starts
            // word lookup / sentence selection. Only Tap on the top
            // strip opens the dropdown menu.
            InputEvent::LongPress { x, y } => self.handle_start_selection(x, y, fonts),
            InputEvent::HoldMove { .. }
            | InputEvent::HoldEnd { .. }
            | InputEvent::VerticalDrag { .. }
            | InputEvent::VerticalDragEnd => UpdateResult::None,
            InputEvent::KeyPrevPage => {
                if self.state.swap_page_keys {
                    self.reader_next_page(fonts)
                } else {
                    self.reader_prev_page(fonts)
                }
            }
            InputEvent::KeyNextPage => {
                if self.state.swap_page_keys {
                    self.reader_prev_page(fonts)
                } else {
                    self.reader_next_page(fonts)
                }
            }
            InputEvent::SwipeRight => self.reader_prev_page(fonts),
            InputEvent::SwipeLeft => self.reader_next_page(fonts),
            InputEvent::SwipeUp | InputEvent::SwipeDown => UpdateResult::None,
            InputEvent::Tap { x, y } => {
                if y >= self.height - READER_FOOTER_H && x >= self.width / 2 {
                    self.state.progress_mode = self.state.progress_mode.next();
                    if self.state.progress_mode != ProgressMode::ChapterPage {
                        self.ensure_book_page_counts(fonts);
                    }
                    self.save_state();
                    UpdateResult::Redraw { flashing: false }
                } else if self.is_reader_menu_tap(x, y) {
                    self.wifi_enabled = device::get_wifi_enabled();
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.menu_state = ReaderMenuState::TopBar;
                    }
                    // Menu open, same as library: wrapper GC16
                    // partial full-screen (GL16 band ghosted and
                    // its 170px height predates the dropdown).
                    UpdateResult::Redraw { flashing: true }
                } else {
                    UpdateResult::None
                }
            }
            InputEvent::OrientationChanged { .. } => UpdateResult::None,
        }
    }

    fn handle_start_selection(&mut self, x: i32, y: i32, fonts: Option<&FontSet>) -> UpdateResult {
        let (pos, band) = match self.screen {
            Screen::Reader(ref s) => {
                let (lines, _) = self.visible_lines_for_session(s, 0);
                let Some(p) = self.hit_pos_in_lines(&lines, x, y, fonts) else {
                    return UpdateResult::None;
                };
                let b = self.selection_dirty_band(&lines, p, p);
                (p, b)
            }
            _ => return UpdateResult::None,
        };
        if let Screen::Reader(ref mut s) = self.screen {
            s.selection = Some(TextSelection {
                anchor: pos,
                end: pos,
                anchor_xy: (x, y),
                scroll_y_px: 0,
                allow_corner_scroll: false,
                was_in_corner: false,
                phase: SelectionPhase::Dragging,
                selected_text: String::new(),
                context: String::new(),
                before_context: String::new(),
                after_context: String::new(),
                translate_text: None,
                translate_error: None,
                translate_cached: false,
                explain_text: None,
                explain_error: None,
                explain_cached: false,
                scroll: 0,
                max_scroll: 0,
                body_top: 0,
                body_h: 0,
                drag_state: None,
            });
        }
        UpdateResult::RedrawRegion {
            top_y: band.0,
            height: band.1,
            mode: RefreshMode::Auto,
        }
    }

    fn trigger_passage_ai(&mut self, kind: PassageAiKind) -> UpdateResult {
        if kind == PassageAiKind::Explain {
            let exact_hit = match self.screen {
                Screen::Reader(ref s) => {
                    let Some(ref sel) = s.selection else {
                        return UpdateResult::None;
                    };
                    self.term_cache
                        .get_exact_term(&s.book.key, &sel.selected_text)
                }
                _ => return UpdateResult::None,
            };
            if let Some((term_key, entry)) = exact_hit {
                if self.term_cache.increment_hit(&term_key) {
                    if let Some(ref path) = self.term_cache_path {
                        if let Err(err) = self.term_cache.save(path) {
                            eprintln!("[easydu-ai] warning: term cache save failed: {err}");
                        }
                    }
                }
                if let Screen::Reader(ref mut s) = self.screen {
                    if let Some(ref mut sel) = s.selection {
                        sel.explain_text =
                            Some(format!("# 特殊词与用语\n- **{}**：{}", entry.term, entry.meaning));
                        sel.explain_error = None;
                        sel.explain_cached = true;
                        sel.phase = SelectionPhase::ResultCard(PassageAiKind::Explain);
                        sel.scroll = 0;
                        sel.max_scroll = 0;
                        sel.drag_state = None;
                    }
                }
                return UpdateResult::Redraw { flashing: false };
            }
        }

        let cache_lookup = match self.screen {
            Screen::Reader(ref s) => {
                let Some(ref sel) = s.selection else {
                    return UpdateResult::None;
                };
                let tag = match kind {
                    PassageAiKind::Translate => PASSAGE_TRANSLATE_CACHE_TAG,
                    PassageAiKind::Explain => PASSAGE_EXPLAIN_CACHE_TAG,
                };
                let key = AiCache::make_key(&s.book.key, tag, &sel.selected_text);
                self.ai_cache.get(&key).map(|t| t.to_string())
            }
            _ => return UpdateResult::None,
        };

        if let Screen::Reader(ref mut s) = self.screen {
            if let Some(ref mut sel) = s.selection {
                let has_in_mem = match kind {
                    PassageAiKind::Translate => sel.translate_text.is_some(),
                    PassageAiKind::Explain => sel.explain_text.is_some(),
                };
                if has_in_mem {
                    sel.phase = SelectionPhase::ResultCard(kind);
                    sel.scroll = 0;
                    sel.max_scroll = 0;
                    sel.drag_state = None;
                    return UpdateResult::Redraw { flashing: false };
                }
                if let Some(text) = cache_lookup {
                    match kind {
                        PassageAiKind::Translate => {
                            sel.translate_text = Some(text);
                            sel.translate_error = None;
                            sel.translate_cached = true;
                        }
                        PassageAiKind::Explain => {
                            sel.explain_text = Some(text);
                            sel.explain_error = None;
                            sel.explain_cached = true;
                        }
                    }
                    sel.phase = SelectionPhase::ResultCard(kind);
                    sel.scroll = 0;
                    sel.max_scroll = 0;
                    sel.drag_state = None;
                    return UpdateResult::Redraw { flashing: false };
                }
                sel.phase = SelectionPhase::Loading(kind);
                sel.scroll = 0;
                sel.max_scroll = 0;
                sel.drag_state = None;
                return UpdateResult::FetchAi;
            }
        }
        UpdateResult::None
    }

    fn handle_selection(&mut self, event: InputEvent, fonts: Option<&FontSet>) -> UpdateResult {
        let (
            phase,
            anchor,
            end,
            anchor_xy,
            scroll_y_px,
            allow_corner_scroll,
            was_in_corner,
            cur_scroll,
            max_scroll,
            sel_body_top,
            sel_body_h,
        ) = match self.screen {
            Screen::Reader(ref s) => {
                let Some(ref sel) = s.selection else {
                    return UpdateResult::None;
                };
                (
                    sel.phase,
                    sel.anchor,
                    sel.end,
                    sel.anchor_xy,
                    sel.scroll_y_px,
                    sel.allow_corner_scroll,
                    sel.was_in_corner,
                    sel.scroll,
                    sel.max_scroll,
                    sel.body_top,
                    sel.body_h,
                )
            }
            _ => return UpdateResult::None,
        };

        match phase {
            SelectionPhase::Dragging => match event {
                InputEvent::HoldMove { x, y } => {
                    // Exact KOReader onHoldPan corner-scroll behavior:
                    // - bottom-right corner (x > 7/8 w, y > 7/8 h): scroll forward 1/3 screen once
                    // - top-left corner (x < 1/8 w, y < 1/8 h): scroll backward 1/3 screen once
                    // - locked with was_in_corner until finger leaves the corner
                    let in_next_corner = x > (self.width * 7) / 8 && y > (self.height * 7) / 8;
                    let in_prev_corner = x < self.width / 8 && y < self.height / 8;

                    let mut next_allow = allow_corner_scroll;
                    let mut next_was_in = was_in_corner;
                    let mut next_scroll_y = scroll_y_px;
                    let mut did_scroll = false;

                    if !next_allow {
                        if !in_next_corner && !in_prev_corner {
                            next_allow = true;
                        }
                    } else if in_next_corner || in_prev_corner {
                        if was_in_corner {
                            return UpdateResult::None;
                        }
                        next_was_in = true;
                        let max_scroll_px = match self.screen {
                            Screen::Reader(ref s) => {
                                let body_top = READER_TOP_PAD;
                                let body_bottom = self.height - READER_FOOTER_H - READER_BOTTOM_PAD;
                                let para_gap = (self.state.settings.font_size * 0.45).round() as i32;
                                build_scrolled_lines(
                                    &s.pages,
                                    s.page_idx,
                                    scroll_y_px,
                                    body_top,
                                    body_bottom,
                                    para_gap,
                                )
                                .1
                            }
                            _ => return UpdateResult::None,
                        };
                        let step = self.height / 3;
                        let target = if in_next_corner {
                            (scroll_y_px + step).min(max_scroll_px)
                        } else {
                            (scroll_y_px - step).max(0)
                        };
                        if target != scroll_y_px {
                            next_scroll_y = target;
                            did_scroll = true;
                        }
                        if let Screen::Reader(ref mut s) = self.screen {
                            if let Some(ref mut sel) = s.selection {
                                sel.allow_corner_scroll = next_allow;
                                sel.was_in_corner = next_was_in;
                                sel.scroll_y_px = next_scroll_y;
                            }
                        }
                        return if did_scroll {
                            UpdateResult::Redraw { flashing: false }
                        } else {
                            UpdateResult::None
                        };
                    } else {
                        next_was_in = false;
                    }

                    let (new_end, dirty_band) = match self.screen {
                        Screen::Reader(ref s) => {
                            let (lines, _) = self.visible_lines_for_session(s, next_scroll_y);
                            let hit = self.hit_pos_in_lines(&lines, x, y, fonts);
                            let band = hit.map(|pos| self.selection_dirty_band(&lines, end, pos));
                            (hit, band)
                        }
                        _ => return UpdateResult::None,
                    };
                    let mut end_changed = false;
                    if let Screen::Reader(ref mut s) = self.screen {
                        if let Some(ref mut sel) = s.selection {
                            sel.allow_corner_scroll = next_allow;
                            sel.was_in_corner = next_was_in;
                            sel.scroll_y_px = next_scroll_y;
                            if let Some(pos) = new_end {
                                if pos != sel.end {
                                    sel.end = pos;
                                    end_changed = true;
                                }
                            }
                        }
                    }
                    if end_changed {
                        let (top_y, height) = dirty_band.unwrap_or((
                            READER_TOP_PAD,
                            self.height - READER_TOP_PAD - READER_FOOTER_H,
                        ));
                        UpdateResult::RedrawRegion {
                            top_y,
                            height,
                            mode: RefreshMode::Auto,
                        }
                    } else {
                        UpdateResult::None
                    }
                }
                InputEvent::HoldEnd { x, y } => {
                    let (final_end, selected_text, context, before_context, after_context) =
                        match self.screen {
                            Screen::Reader(ref s) => {
                                let (lines, _) = self.visible_lines_for_session(s, scroll_y_px);
                                let pos =
                                    self.hit_pos_in_lines(&lines, x, y, fonts).unwrap_or(end);
                                let text = extract_text_range(&s.pages, anchor, pos);
                                let ctx =
                                    extract_passage_context(&s.paragraphs, &s.pages, anchor, pos);
                                let (before_ctx, after_ctx) = extract_before_after_context(
                                    &s.paragraphs,
                                    &s.pages,
                                    anchor,
                                    pos,
                                    PASSAGE_EXPLAIN_CONTEXT_CHARS,
                                );
                                (pos, text, ctx, before_ctx, after_ctx)
                            }
                            _ => return UpdateResult::None,
                        };
                    if anchor == final_end || selected_text.is_empty() {
                        let dirty = match self.screen {
                            Screen::Reader(ref s) => {
                                let (lines, _) = self.visible_lines_for_session(s, scroll_y_px);
                                self.selection_dirty_band(&lines, anchor, end)
                            }
                            _ => (READER_TOP_PAD, self.height - READER_TOP_PAD - READER_FOOTER_H),
                        };
                        if let Screen::Reader(ref mut s) = self.screen {
                            s.selection = None;
                        }
                        let res = self.handle_long_press_word(anchor_xy.0, anchor_xy.1, fonts);
                        if matches!(res, UpdateResult::None) {
                            return if scroll_y_px > 0 {
                                UpdateResult::Redraw { flashing: false }
                            } else {
                                UpdateResult::RedrawRegion {
                                    top_y: dirty.0,
                                    height: dirty.1,
                                    mode: RefreshMode::Auto,
                                }
                            };
                        }
                        return res;
                    }
                    if let Screen::Reader(ref mut s) = self.screen {
                        if let Some(ref mut sel) = s.selection {
                            sel.end = final_end;
                            sel.selected_text = selected_text;
                            sel.context = context;
                            sel.before_context = before_context;
                            sel.after_context = after_context;
                            sel.phase = SelectionPhase::ActionBar;
                        }
                    }
                    UpdateResult::Redraw { flashing: false }
                }
                InputEvent::KeyPrevPage
                | InputEvent::KeyNextPage
                | InputEvent::Tap { .. }
                | InputEvent::LongPress { .. } => {
                    // Escape hatch: if HoldEnd was ever dropped, do not soft-lock the reader.
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.selection = None;
                    }
                    UpdateResult::Redraw { flashing: false }
                }
                _ => UpdateResult::None,
            },
            SelectionPhase::ActionBar => match event {
                InputEvent::Tap { x, y } | InputEvent::LongPress { x, y } => {
                    let bar = self.action_bar_rect();
                    if y >= bar.y && y <= bar.y + bar.h && x >= bar.x && x <= bar.x + bar.w {
                        let btns = action_bar_buttons(&bar);
                        if x >= btns[0].0 && x <= btns[0].1 {
                            return self.trigger_passage_ai(PassageAiKind::Explain);
                        }
                        if x >= btns[1].0 && x <= btns[1].1 {
                            return self.trigger_passage_ai(PassageAiKind::Translate);
                        }
                        return UpdateResult::None;
                    }
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.selection = None;
                    }
                    UpdateResult::Redraw { flashing: false }
                }
                InputEvent::KeyPrevPage | InputEvent::KeyNextPage => {
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.selection = None;
                    }
                    UpdateResult::Redraw { flashing: false }
                }
                _ => UpdateResult::None,
            },
            SelectionPhase::Loading(_) => match event {
                InputEvent::KeyPrevPage => {
                    self.cancel_active_ai_request();
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.selection = None;
                    }
                    UpdateResult::Redraw { flashing: false }
                }
                InputEvent::Tap { x, y } | InputEvent::LongPress { x, y } => {
                    let rect = self.full_card_rect();
                    let footer_y = rect.y + rect.h - CARD_FOOTER_H;
                    let (_, _, close_x0, close_x1) = card_footer_button_bounds(&rect);
                    let close_hit = !rect.contains(x, y)
                        || (y < rect.y + 112 && x >= rect.x + rect.w - 130)
                        || (y >= footer_y && x >= close_x0 && x <= close_x1);
                    if close_hit {
                        self.cancel_active_ai_request();
                        if let Screen::Reader(ref mut s) = self.screen {
                            s.selection = None;
                        }
                        return UpdateResult::Redraw { flashing: false };
                    }
                    UpdateResult::None
                }
                _ => UpdateResult::None,
            },
            SelectionPhase::ResultCard(kind) => {
                let rect = self.full_card_rect();
                let body_bottom = rect.y + rect.h - CARD_FOOTER_H - 16;
                let fallback_top = rect.y + 136;
                let body_top = if sel_body_top > 0 {
                    sel_body_top
                } else {
                    fallback_top
                };
                let body_h = if sel_body_h > 0 {
                    sel_body_h
                } else {
                    (body_bottom - body_top).max(160)
                };
                let scroll_step = (body_h - 52).max(52);

                match event {
                    InputEvent::SwipeUp | InputEvent::KeyNextPage => {
                        if let Screen::Reader(ref mut s) = self.screen {
                            if let Some(ref mut sel) = s.selection {
                                if sel.scroll < sel.max_scroll {
                                    sel.scroll = (sel.scroll + scroll_step).min(sel.max_scroll);
                                    return UpdateResult::Redraw { flashing: false };
                                }
                            }
                        }
                        UpdateResult::None
                    }
                    InputEvent::SwipeDown | InputEvent::KeyPrevPage => {
                        if let Screen::Reader(ref mut s) = self.screen {
                            if let Some(ref mut sel) = s.selection {
                                if sel.scroll > 0 {
                                    sel.scroll = (sel.scroll - scroll_step).max(0);
                                    return UpdateResult::Redraw { flashing: false };
                                }
                            }
                        }
                        UpdateResult::None
                    }
                    InputEvent::VerticalDrag { start_x, y, dy, .. } => {
                        if max_scroll <= 0 {
                            return UpdateResult::None;
                        }
                        if let Screen::Reader(ref mut s) = self.screen {
                            if let Some(ref mut sel) = s.selection {
                                if start_x >= rect.x + rect.w - 72 && start_x <= rect.x + rect.w {
                                    let frac =
                                        ((y - body_top) as f32 / body_h as f32).clamp(0.0, 1.0);
                                    let target_scroll = (frac * max_scroll as f32).round() as i32;
                                    sel.drag_state =
                                        Some(CardDragState::Scrollbar { target_scroll });
                                } else if start_x >= rect.x && start_x <= rect.x + rect.w {
                                    let next_dy = match sel.drag_state {
                                        Some(CardDragState::Swipe { total_dy }) => total_dy + dy,
                                        _ => dy,
                                    };
                                    sel.drag_state =
                                        Some(CardDragState::Swipe { total_dy: next_dy });
                                }
                            }
                        }
                        UpdateResult::None
                    }
                    InputEvent::VerticalDragEnd => {
                        if let Screen::Reader(ref mut s) = self.screen {
                            if let Some(ref mut sel) = s.selection {
                                match sel.drag_state.take() {
                                    Some(CardDragState::Scrollbar { target_scroll }) => {
                                        let target = target_scroll.clamp(0, sel.max_scroll);
                                        if target != sel.scroll {
                                            sel.scroll = target;
                                            return UpdateResult::Redraw { flashing: false };
                                        }
                                    }
                                    Some(CardDragState::Swipe { total_dy })
                                        if total_dy.abs() >= 20 =>
                                    {
                                        let target = if total_dy < 0 {
                                            (sel.scroll + scroll_step).min(sel.max_scroll)
                                        } else {
                                            (sel.scroll - scroll_step).max(0)
                                        };
                                        if target != sel.scroll {
                                            sel.scroll = target;
                                            return UpdateResult::Redraw { flashing: false };
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        UpdateResult::None
                    }
                    InputEvent::Tap { x, y } | InputEvent::LongPress { x, y } => {
                        if !rect.contains(x, y) || (y < rect.y + 112 && x >= rect.x + rect.w - 130)
                        {
                            if let Screen::Reader(ref mut s) = self.screen {
                                s.selection = None;
                            }
                            return UpdateResult::Redraw { flashing: false };
                        }
                        let footer_y = rect.y + rect.h - CARD_FOOTER_H;
                        if y >= footer_y {
                            let (left_x0, left_x1, close_x0, close_x1) =
                                card_footer_button_bounds(&rect);
                            if x >= close_x0 && x <= close_x1 {
                                if let Screen::Reader(ref mut s) = self.screen {
                                    s.selection = None;
                                }
                                return UpdateResult::Redraw { flashing: false };
                            }
                            if x >= left_x0 && x <= left_x1 {
                                let other = match kind {
                                    PassageAiKind::Translate => PassageAiKind::Explain,
                                    PassageAiKind::Explain => PassageAiKind::Translate,
                                };
                                return self.trigger_passage_ai(other);
                            }
                            return UpdateResult::None;
                        }
                        if max_scroll > 0
                            && x >= rect.x + rect.w - 72
                            && y >= body_top
                            && y <= body_bottom
                        {
                            let frac = ((y - body_top) as f32 / body_h as f32).clamp(0.0, 1.0);
                            let target = (frac * max_scroll as f32).round() as i32;
                            if target != cur_scroll {
                                if let Screen::Reader(ref mut s) = self.screen {
                                    if let Some(ref mut sel) = s.selection {
                                        sel.scroll = target;
                                    }
                                }
                                return UpdateResult::Redraw { flashing: false };
                            }
                        }
                        UpdateResult::None
                    }
                    _ => UpdateResult::None,
                }
            }
        }
    }

    fn handle_long_press_word(&mut self, x: i32, y: i32, fonts: Option<&FontSet>) -> UpdateResult {
        let Some(f) = fonts else {
            return UpdateResult::None;
        };
        let hit = match self.screen {
            Screen::Reader(ref s) => {
                let Some(page) = s.pages.get(s.page_idx) else {
                    return UpdateResult::None;
                };
                let margin = self.state.settings.side_margin;
                let body_w = self.width - margin * 2;
                hit_test_word(page, &s.paragraphs, x, y, margin, body_w, f)
            }
            _ => return UpdateResult::None,
        };

        let Some(hit) = hit else {
            return UpdateResult::None;
        };

        let result = self.dict.lookup(&hit.word);
        if let Screen::Reader(ref mut s) = self.screen {
            s.word_card = Some(WordCard {
                hit,
                dict: result,
                mode: CardMode::LocalDict,
                local_scroll: 0,
                local_max_scroll: 0,
                ai_text: None,
                ai_error: None,
                ai_cached: false,
                ai_scroll: 0,
                ai_max_scroll: 0,
                ai_body_top: 0,
                ai_body_h: 0,
                drag_state: None,
            });
        }
        UpdateResult::Redraw { flashing: false }
    }

    fn handle_word_card(&mut self, event: InputEvent) -> UpdateResult {
        let (
            rect,
            mode,
            local_scroll,
            local_max,
            ai_scroll,
            ai_max,
            ai_body_top,
            ai_body_h,
            cached_text,
        ) = match self.screen {
            Screen::Reader(ref s) => {
                let Some(ref card) = s.word_card else {
                    return UpdateResult::None;
                };
                let rect = self.card_rect(card);
                let key = word_ai_cache_key(&s.book.key, &card.hit.word, &card.hit.sentence);
                let cached = self.ai_cache.get(&key).map(|t| t.to_string());
                (
                    rect,
                    card.mode,
                    card.local_scroll,
                    card.local_max_scroll,
                    card.ai_scroll,
                    card.ai_max_scroll,
                    card.ai_body_top,
                    card.ai_body_h,
                    cached,
                )
            }
            _ => return UpdateResult::None,
        };

        let body_bottom = rect.y + rect.h - CARD_FOOTER_H - 16;
        let (body_top, body_h) = if mode == CardMode::AiExplain && ai_body_h > 0 {
            (ai_body_top, ai_body_h)
        } else {
            let top = rect.y + 152;
            (top, (body_bottom - top).max(120))
        };
        let scroll_step = (body_h - 46).max(46);

        match event {
            InputEvent::SwipeUp | InputEvent::KeyNextPage => {
                if let Screen::Reader(ref mut s) = self.screen {
                    if let Some(ref mut c) = s.word_card {
                        match c.mode {
                            CardMode::LocalDict if c.local_scroll < c.local_max_scroll => {
                                c.local_scroll =
                                    (c.local_scroll + scroll_step).min(c.local_max_scroll);
                                return UpdateResult::Redraw { flashing: false };
                            }
                            CardMode::AiExplain if c.ai_scroll < c.ai_max_scroll => {
                                c.ai_scroll = (c.ai_scroll + scroll_step).min(c.ai_max_scroll);
                                return UpdateResult::Redraw { flashing: false };
                            }
                            _ => {}
                        }
                    }
                }
                UpdateResult::None
            }
            InputEvent::SwipeDown | InputEvent::KeyPrevPage => {
                if mode == CardMode::AiLoading && matches!(event, InputEvent::KeyPrevPage) {
                    self.cancel_active_ai_request();
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.word_card = None;
                    }
                    return UpdateResult::Redraw { flashing: false };
                }
                if let Screen::Reader(ref mut s) = self.screen {
                    if let Some(ref mut c) = s.word_card {
                        match c.mode {
                            CardMode::LocalDict if c.local_scroll > 0 => {
                                c.local_scroll = (c.local_scroll - scroll_step).max(0);
                                return UpdateResult::Redraw { flashing: false };
                            }
                            CardMode::AiExplain if c.ai_scroll > 0 => {
                                c.ai_scroll = (c.ai_scroll - scroll_step).max(0);
                                return UpdateResult::Redraw { flashing: false };
                            }
                            _ => {}
                        }
                    }
                }
                UpdateResult::None
            }
            InputEvent::VerticalDrag { start_x, y, dy, .. } => {
                let max_scroll = match mode {
                    CardMode::LocalDict => local_max,
                    CardMode::AiExplain => ai_max,
                    CardMode::AiLoading => 0,
                };
                if max_scroll <= 0 {
                    return UpdateResult::None;
                }
                if let Screen::Reader(ref mut s) = self.screen {
                    if let Some(ref mut c) = s.word_card {
                        if start_x >= rect.x + rect.w - 72 && start_x <= rect.x + rect.w {
                            let frac = ((y - body_top) as f32 / body_h as f32).clamp(0.0, 1.0);
                            let target_scroll = (frac * max_scroll as f32).round() as i32;
                            c.drag_state = Some(CardDragState::Scrollbar { target_scroll });
                        } else if start_x >= rect.x && start_x <= rect.x + rect.w {
                            let next_dy = match c.drag_state {
                                Some(CardDragState::Swipe { total_dy }) => total_dy + dy,
                                _ => dy,
                            };
                            c.drag_state = Some(CardDragState::Swipe { total_dy: next_dy });
                        }
                    }
                }
                UpdateResult::None
            }
            InputEvent::VerticalDragEnd => {
                if let Screen::Reader(ref mut s) = self.screen {
                    if let Some(ref mut c) = s.word_card {
                        let drag = c.drag_state.take();
                        let (cur, max) = match c.mode {
                            CardMode::LocalDict => (c.local_scroll, c.local_max_scroll),
                            CardMode::AiExplain => (c.ai_scroll, c.ai_max_scroll),
                            CardMode::AiLoading => return UpdateResult::None,
                        };
                        let target = match drag {
                            Some(CardDragState::Scrollbar { target_scroll }) => {
                                Some(target_scroll.clamp(0, max))
                            }
                            Some(CardDragState::Swipe { total_dy }) if total_dy.abs() >= 20 => {
                                Some(if total_dy < 0 {
                                    (cur + scroll_step).min(max)
                                } else {
                                    (cur - scroll_step).max(0)
                                })
                            }
                            _ => None,
                        };
                        if let Some(target) = target {
                            if target != cur {
                                match c.mode {
                                    CardMode::LocalDict => c.local_scroll = target,
                                    CardMode::AiExplain => c.ai_scroll = target,
                                    CardMode::AiLoading => {}
                                }
                                return UpdateResult::Redraw { flashing: false };
                            }
                        }
                    }
                }
                UpdateResult::None
            }
            InputEvent::SwipeLeft
            | InputEvent::SwipeRight
            | InputEvent::HoldMove { .. }
            | InputEvent::HoldEnd { .. } => UpdateResult::None,
            InputEvent::Tap { x, y } | InputEvent::LongPress { x, y } => {
                // Tap outside card closes it
                if !rect.contains(x, y) {
                    self.cancel_active_ai_request();
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.word_card = None;
                    }
                    return UpdateResult::Redraw { flashing: false };
                }

                // Top-right [ × ] close button
                if y < rect.y + 112 && x >= rect.x + rect.w - 130 {
                    self.cancel_active_ai_request();
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.word_card = None;
                    }
                    return UpdateResult::Redraw { flashing: false };
                }

                // Footer buttons
                let footer_y = rect.y + rect.h - CARD_FOOTER_H;
                if y >= footer_y {
                    let (left_x0, left_x1, close_x0, close_x1) = card_footer_button_bounds(&rect);
                    if x >= close_x0 && x <= close_x1 {
                        self.cancel_active_ai_request();
                        if let Screen::Reader(ref mut s) = self.screen {
                            s.word_card = None;
                        }
                        return UpdateResult::Redraw { flashing: false };
                    }

                    if x >= left_x0 && x <= left_x1 {
                        if mode == CardMode::LocalDict {
                            if let Some(text) = cached_text {
                                if let Screen::Reader(ref mut s) = self.screen {
                                    if let Some(ref mut c) = s.word_card {
                                        c.mode = CardMode::AiExplain;
                                        c.ai_text = Some(text);
                                        c.ai_error = None;
                                        c.ai_cached = true;
                                        c.ai_scroll = 0;
                                        c.ai_max_scroll = 0;
                                        c.drag_state = None;
                                    }
                                }
                                return UpdateResult::Redraw { flashing: false };
                            }
                            if let Screen::Reader(ref mut s) = self.screen {
                                if let Some(ref mut c) = s.word_card {
                                    c.mode = CardMode::AiLoading;
                                    c.ai_error = None;
                                    c.drag_state = None;
                                }
                            }
                            return UpdateResult::FetchAi;
                        } else if mode == CardMode::AiExplain {
                            if let Screen::Reader(ref mut s) = self.screen {
                                if let Some(ref mut c) = s.word_card {
                                    c.mode = CardMode::LocalDict;
                                    c.drag_state = None;
                                }
                            }
                            return UpdateResult::Redraw { flashing: false };
                        }
                    }
                    return UpdateResult::None;
                }

                // Tap on right scrollbar track jumps proportionally
                let (cur_scroll, max_scroll) = match mode {
                    CardMode::LocalDict => (local_scroll, local_max),
                    CardMode::AiExplain => (ai_scroll, ai_max),
                    CardMode::AiLoading => (0, 0),
                };
                if max_scroll > 0 && x >= rect.x + rect.w - 72 && y >= body_top && y <= body_bottom
                {
                    let frac = ((y - body_top) as f32 / body_h as f32).clamp(0.0, 1.0);
                    let target = (frac * max_scroll as f32).round() as i32;
                    if target != cur_scroll {
                        if let Screen::Reader(ref mut s) = self.screen {
                            if let Some(ref mut c) = s.word_card {
                                match c.mode {
                                    CardMode::LocalDict => c.local_scroll = target,
                                    CardMode::AiExplain => c.ai_scroll = target,
                                    CardMode::AiLoading => {}
                                }
                            }
                        }
                        return UpdateResult::Redraw { flashing: false };
                    }
                }
                UpdateResult::None
            }
            InputEvent::OrientationChanged { .. } => UpdateResult::None,
        }
    }

    fn toc_panel_height(&self) -> i32 {
        (self.height - TOP_BAR_H - TOC_BOTTOM_RESERVE).max(TOC_ROW_H * 4)
    }

    fn toc_viewport_height(&self) -> i32 {
        (self.toc_panel_height() - 24).max(TOC_ROW_H)
    }

    fn toc_max_scroll_px(&self, visible_len: usize) -> i32 {
        ((visible_len as i32) * TOC_ROW_H - self.toc_viewport_height()).max(0)
    }

    fn toc_redraw_region(&self) -> UpdateResult {
        UpdateResult::RedrawRegion {
            top_y: TOP_BAR_H,
            height: self.toc_panel_height(),
            mode: RefreshMode::Auto,
        }
    }

    fn toc_has_children(toc: &[TocItem], idx: usize) -> bool {
        toc.get(idx + 1)
            .map(|next| next.level > toc[idx].level)
            .unwrap_or(false)
    }

    fn toc_parent(toc: &[TocItem], idx: usize) -> Option<usize> {
        let level = toc.get(idx)?.level;
        if level == 0 {
            return None;
        }
        (0..idx).rev().find(|&j| toc[j].level < level)
    }

    fn toc_visible_indices(toc: &[TocItem], expanded: &HashSet<usize>) -> Vec<usize> {
        let mut visible = Vec::with_capacity(toc.len());
        let mut stack: Vec<(usize, u8)> = Vec::new();
        for (i, item) in toc.iter().enumerate() {
            while stack.last().is_some_and(|&(_, lvl)| lvl >= item.level) {
                stack.pop();
            }
            if stack.iter().all(|&(anc, _)| expanded.contains(&anc)) {
                visible.push(i);
            }
            stack.push((i, item.level));
        }
        visible
    }

    fn toc_expand_ancestors(toc: &[TocItem], target_idx: usize) -> HashSet<usize> {
        let mut expanded = HashSet::new();
        let mut cur = target_idx;
        while let Some(parent) = Self::toc_parent(toc, cur) {
            expanded.insert(parent);
            cur = parent;
        }
        expanded
    }

    fn find_anchor_page(paragraphs: &[Paragraph], pages: &[Page], anchor: &str) -> Option<usize> {
        let para_idx = paragraphs
            .iter()
            .position(|p| p.anchors.iter().any(|a| a == anchor))?;
        Some(page_for_para(pages, para_idx))
    }

    fn toc_item_book_page(s: &ReaderSession, toc_idx: usize, item: &TocItem) -> usize {
        if let Some(ref counts) = s.book_page_counts {
            if !counts.is_empty() {
                let before: usize = counts.iter().take(item.chapter_idx).sum();
                let offset = if item.chapter_idx == s.chapter_idx {
                    item.anchor
                        .as_deref()
                        .and_then(|a| Self::find_anchor_page(&s.paragraphs, &s.pages, a))
                        .unwrap_or(0)
                } else {
                    s.book_toc_offsets
                        .as_ref()
                        .and_then(|v| v.get(toc_idx).copied())
                        .unwrap_or(0)
                };
                let total: usize = counts.iter().sum::<usize>().max(1);
                return (before + offset + 1).min(total);
            }
        }
        item.chapter_idx + 1
    }

    fn active_toc_index(s: &ReaderSession) -> usize {
        let cur_last_para = s
            .pages
            .get(s.page_idx)
            .and_then(|p| p.lines.last().map(|l| l.para_idx))
            .unwrap_or(0);
        let mut active = 0usize;
        for (i, item) in s.book.toc.iter().enumerate() {
            if item.chapter_idx < s.chapter_idx {
                active = i;
            } else if item.chapter_idx == s.chapter_idx {
                if let Some(ref anc) = item.anchor {
                    if let Some(p_idx) = s
                        .paragraphs
                        .iter()
                        .position(|p| p.anchors.iter().any(|a| a == anc))
                    {
                        if p_idx <= cur_last_para {
                            active = i;
                        }
                    }
                } else {
                    active = i;
                }
            }
        }
        active
    }

    fn settings_row_control_bounds(&self) -> (i32, i32, i32, i32, i32, i32) {
        let plus_x1 = self.width - MENU_SIDE_MARGIN;
        let plus_x0 = plus_x1 - OVERLAY_BTN_W;
        let val_x1 = plus_x0;
        let val_x0 = val_x1 - OVERLAY_VAL_W;
        let minus_x1 = val_x0;
        let minus_x0 = minus_x1 - OVERLAY_BTN_W;
        (minus_x0, minus_x1, val_x0, val_x1, plus_x0, plus_x1)
    }

    fn brightness_bar_bounds(&self) -> (i32, i32) {
        let plus_x1 = self.width - MENU_SIDE_MARGIN;
        let plus_x0 = plus_x1 - OVERLAY_BTN_W;
        let bar_x1 = plus_x0 - 20;
        let minus_x1 = BRIGHTNESS_MINUS_X + OVERLAY_BTN_W;
        let bar_x0 = minus_x1 + 20;
        (bar_x0, bar_x1)
    }

    fn active_brightness_step(&self) -> u8 {
        brightness_step(self.frontlight)
    }

    /// Move the active (day or night) brightness by whole steps, 1..=20.
    fn adjust_active_brightness_step(&mut self, dir: i32) {
        let step = (self.active_brightness_step() as i32 + dir).clamp(1, BRIGHTNESS_STEPS as i32);
        self.set_active_brightness(brightness_level_for_step(step as u8));
    }

    fn set_active_brightness_step_from_frac(&mut self, frac: f32) {
        let step = brightness_step_from_frac(frac);
        self.set_active_brightness(brightness_level_for_step(step));
    }

    /// Shared dropdown brightness row (QUICK_MENU_BRIGHTNESS_ROW): − one step / slider / + one step.
    /// Returns true only when the step actually changed, so dead
    /// zones and taps at the 1/20 limit redraw nothing.
    fn handle_brightness_row_tap(&mut self, x: i32) -> bool {
        let before = self.active_brightness_step();
        let (bar_x0, bar_x1) = self.brightness_bar_bounds();
        let plus_x0 = self.width - MENU_SIDE_MARGIN - OVERLAY_BTN_W;
        if x >= BRIGHTNESS_MINUS_X && x < BRIGHTNESS_MINUS_X + OVERLAY_BTN_W {
            self.adjust_active_brightness_step(-1);
        } else if x >= plus_x0 && x <= plus_x0 + OVERLAY_BTN_W {
            self.adjust_active_brightness_step(1);
        } else if x >= bar_x0 && x <= bar_x1 {
            let frac = (x - bar_x0) as f32 / (bar_x1 - bar_x0).max(1) as f32;
            self.set_active_brightness_step_from_frac(frac);
        }
        self.active_brightness_step() != before
    }

    fn toggle_night_mode(&mut self) {
        self.state.night_mode = !self.state.night_mode;
        // Write snapped values back, not just to the frontlight.
        self.state.day_brightness = snap_brightness(self.state.day_brightness);
        self.state.night_brightness = snap_brightness(self.state.night_brightness);
        let prev = self.frontlight;
        self.frontlight = if self.state.night_mode {
            self.state.night_brightness
        } else {
            self.state.day_brightness
        };
        device::set_frontlight_logged(self.frontlight, Some(prev), "toggle-night-mode");
        self.save_state();
    }

    /// Open the TOC panel positioned at the current chapter (shared by the
    /// top-bar 目录 button and the reader dropdown 目录 row).
    fn open_reader_toc(&mut self, fonts: Option<&FontSet>) {
        self.ensure_book_page_counts(fonts);
        let vp_h = self.toc_viewport_height();
        if let Screen::Reader(ref mut s) = self.screen {
            let active = Self::active_toc_index(s);
            s.toc_expanded = Self::toc_expand_ancestors(&s.book.toc, active);
            let visible = Self::toc_visible_indices(&s.book.toc, &s.toc_expanded);
            let vis_pos = visible.iter().position(|&idx| idx == active).unwrap_or(0);
            let max_px = Self::toc_max_scroll_for_len(visible.len(), vp_h);
            let initial_px = ((vis_pos as i32 - 2).max(0) * TOC_ROW_H).clamp(0, max_px);
            s.toc_pending_scroll_px = None;
            s.menu_state = ReaderMenuState::Toc {
                scroll_px: initial_px,
            };
        }
    }

    /// Label of the layer the reader back button returns to.
    fn reader_back_label(&self) -> &'static str {
        match self.screen {
            Screen::Reader(ref sess) => match sess.menu_state {
                ReaderMenuState::Closed | ReaderMenuState::TopBar => "‹ 书架",
                ReaderMenuState::Settings => "‹ 菜单",
                ReaderMenuState::DisplaySettings => "‹ 设置",
                ReaderMenuState::Toc { .. } => "‹ 阅读",
                ReaderMenuState::CityPicker { province_idx, city_idx, .. } => {
                    match (province_idx, city_idx) {
                        (Some(p), Some(_))
                            if crate::screensaver::cities::PROVINCES
                                .get(p)
                                .is_some_and(|pr| pr.cities.len() > 1) =>
                        {
                            "‹ 选择城市"
                        }
                        (Some(_), _) => "‹ 选择省份",
                        (None, _) => "‹ 设置",
                    }
                }
            },
            Screen::Library { .. } => "‹ 书架",
        }
    }

    /// Label of the layer the library back button returns to;
    /// None at the outermost layer (plain bookshelf).
    fn library_back_label(&self) -> Option<&'static str> {
        match self.library_menu {
            LibraryMenuState::Closed => None,
            LibraryMenuState::Quick => Some("‹ 书架"),
            LibraryMenuState::Settings => Some("‹ 菜单"),
            LibraryMenuState::DisplaySettings => Some("‹ 设备设置"),
            LibraryMenuState::CityPicker { province_idx, city_idx, return_to_settings, .. } => {
                match (province_idx, city_idx) {
                    (Some(p), Some(_))
                        if crate::screensaver::cities::PROVINCES
                            .get(p)
                            .is_some_and(|pr| pr.cities.len() > 1) =>
                    {
                        Some("‹ 选择城市")
                    }
                    (Some(_), _) => Some("‹ 选择省份"),
                    (None, _) if return_to_settings => Some("‹ 设备设置"),
                    (None, _) => Some("‹ 菜单"),
                }
            }
        }
    }

    fn library_current_layer_title(&self) -> &'static str {
        match self.library_menu {
            LibraryMenuState::Closed => "EasyDu · 书架",
            LibraryMenuState::Quick => "菜单",
            LibraryMenuState::Settings => "设备设置",
            LibraryMenuState::DisplaySettings => "亮度与夜间模式",
            LibraryMenuState::CityPicker { .. } => "屏保地点",
        }
    }

    /// Go up exactly one layer in the library; returns false at the top.
    fn library_go_back(&mut self) -> bool {
        match self.library_menu {
            LibraryMenuState::Closed => false,
            LibraryMenuState::Quick => {
                self.library_menu = LibraryMenuState::Closed;
                true
            }
            LibraryMenuState::Settings => {
                self.library_menu = LibraryMenuState::Quick;
                true
            }
            LibraryMenuState::DisplaySettings => {
                self.library_menu = LibraryMenuState::Settings;
                true
            }
            LibraryMenuState::CityPicker { province_idx, city_idx, return_to_settings, .. } => {
                self.library_menu = match (province_idx, city_idx) {
                    (Some(p), Some(_))
                        if crate::screensaver::cities::PROVINCES
                            .get(p)
                            .is_some_and(|pr| pr.cities.len() > 1) =>
                    {
                        LibraryMenuState::CityPicker {
                            province_idx: Some(p),
                            city_idx: None,
                            page: 0,
                            return_to_settings,
                        }
                    }
                    (Some(_), _) => LibraryMenuState::CityPicker {
                        province_idx: None,
                        city_idx: None,
                        page: 0,
                        return_to_settings,
                    },
                    (None, _) if return_to_settings => LibraryMenuState::Settings,
                    (None, _) => LibraryMenuState::Quick,
                };
                true
            }
        }
    }

    fn top_bar_button_bounds(&self) -> ((i32, i32), (i32, i32)) {
        let back = (MENU_SIDE_MARGIN, MENU_SIDE_MARGIN + back_button_width(self.reader_back_label()));
        let toc_x1 = self.width - MENU_SIDE_MARGIN;
        let toc_x0 = toc_x1 - MENU_TAB_W;
        (back, (toc_x0, toc_x1))
    }

    fn handle_reader_overlay(
        &mut self,
        event: InputEvent,
        fonts: Option<&FontSet>,
    ) -> UpdateResult {
        let menu_state = match self.screen {
            Screen::Reader(ref s) => s.menu_state,
            _ => return UpdateResult::None,
        };

        if let ReaderMenuState::Toc { scroll_px } = menu_state {
            match event {
                InputEvent::VerticalDrag { start_x, y, dy, .. } => {
                    let panel_bottom = TOP_BAR_H + self.toc_panel_height();
                    let vp_h = self.toc_viewport_height();
                    let list_start = TOP_BAR_H + 12;
                    let list_bottom = panel_bottom - 12;
                    if let Screen::Reader(ref mut s) = self.screen {
                        let vis_len = Self::toc_visible_indices(&s.book.toc, &s.toc_expanded).len();
                        let max_px = Self::toc_max_scroll_for_len(vis_len, vp_h);
                        if max_px > 0 {
                            let base_px = s.toc_pending_scroll_px.unwrap_or(scroll_px);
                            let target_px = if start_x >= self.width - TOC_SCROLLBAR_HIT_W {
                                let frac = ((y - list_start) as f32
                                    / (list_bottom - list_start).max(1) as f32)
                                    .clamp(0.0, 1.0);
                                (frac * max_px as f32).round() as i32
                            } else {
                                (base_px - dy).clamp(0, max_px)
                            };
                            s.toc_pending_scroll_px = Some(target_px);
                        }
                    }
                    // Commit once on VerticalDragEnd to avoid e-ink flashing storm during drag.
                    return UpdateResult::None;
                }
                InputEvent::VerticalDragEnd => {
                    let mut changed = false;
                    if let Screen::Reader(ref mut s) = self.screen {
                        if let Some(target_px) = s.toc_pending_scroll_px.take() {
                            if target_px != scroll_px {
                                s.menu_state = ReaderMenuState::Toc {
                                    scroll_px: target_px,
                                };
                                changed = true;
                            }
                        }
                    }
                    return if changed {
                        self.toc_redraw_region()
                    } else {
                        UpdateResult::None
                    };
                }
                InputEvent::KeyPrevPage | InputEvent::SwipeDown | InputEvent::SwipeRight => {
                    let step_px = (self.toc_viewport_height() / 2).max(TOC_ROW_H);
                    let next = (scroll_px - step_px).max(0);
                    if next != scroll_px {
                        if let Screen::Reader(ref mut s) = self.screen {
                            s.menu_state = ReaderMenuState::Toc { scroll_px: next };
                            s.toc_pending_scroll_px = None;
                        }
                        return self.toc_redraw_region();
                    }
                    return UpdateResult::None;
                }
                InputEvent::KeyNextPage | InputEvent::SwipeUp | InputEvent::SwipeLeft => {
                    let vp_h = self.toc_viewport_height();
                    let step_px = (vp_h / 2).max(TOC_ROW_H);
                    let mut changed = false;
                    if let Screen::Reader(ref mut s) = self.screen {
                        let vis_len = Self::toc_visible_indices(&s.book.toc, &s.toc_expanded).len();
                        let max_px = Self::toc_max_scroll_for_len(vis_len, vp_h);
                        let next = (scroll_px + step_px).min(max_px);
                        if next != scroll_px {
                            s.menu_state = ReaderMenuState::Toc { scroll_px: next };
                            s.toc_pending_scroll_px = None;
                            changed = true;
                        }
                    }
                    return if changed {
                        self.toc_redraw_region()
                    } else {
                        UpdateResult::None
                    };
                }
                // Slow taps arrive as LongPress; treat as Tap.
                InputEvent::Tap { .. } | InputEvent::LongPress { .. } => {}
                _ => return UpdateResult::None,
            }
        }

        // Slow taps arrive as LongPress; treat as Tap in overlays.
        let (InputEvent::Tap { x, y } | InputEvent::LongPress { x, y }) = event else {
            return match event {
                InputEvent::KeyPrevPage | InputEvent::KeyNextPage => {
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.menu_state = ReaderMenuState::Closed;
                    }
                    UpdateResult::Redraw { flashing: false }
                }
                _ => UpdateResult::None,
            };
        };

        if y < TOP_BAR_H {
            let ((back_x0, back_x1), (toc_x0, toc_x1)) = self.top_bar_button_bounds();
            let (jump_x0, jump_x1) = self.reader_jump_back_bounds();
            if matches!(self.screen, Screen::Reader(ref s) if s.jump_back.is_some())
                && x >= jump_x0 - 8
                && x <= jump_x1 + 8
            {
                return self.jump_back_to_saved_position(fonts);
            }
            if x >= back_x0 - 16 && x <= back_x1 + 16 {
                // Back goes up exactly one layer, matching the label:
                // 设置→菜单， 亮度页/屏保地点→设置， 目录→阅读正文，
                // 菜单/正文→书架.
                let state = match self.screen {
                    Screen::Reader(ref sess) => sess.menu_state,
                    _ => ReaderMenuState::Closed,
                };
                match state {
                    ReaderMenuState::Closed | ReaderMenuState::TopBar => {
                        self.cancel_active_ai_request();
                        self.record_current_progress();
                        self.sort_books();
                        self.screen = Screen::Library { page_idx: 0 };
                        self.turns_since_full_refresh = 0;
                        return UpdateResult::RedrawMode {
                            mode: RefreshMode::Gc16Partial,
                        };
                    }
                    ReaderMenuState::Settings => {
                        if let Screen::Reader(ref mut sess) = self.screen {
                            sess.menu_state = ReaderMenuState::TopBar;
                        }
                    }
                    ReaderMenuState::DisplaySettings => {
                        if let Screen::Reader(ref mut sess) = self.screen {
                            sess.menu_state = ReaderMenuState::Settings;
                        }
                    }
                    ReaderMenuState::Toc { .. } => {
                        if let Screen::Reader(ref mut sess) = self.screen {
                            sess.menu_state = ReaderMenuState::Closed;
                        }
                    }
                    ReaderMenuState::CityPicker { province_idx, city_idx, .. } => {
                        if let Screen::Reader(ref mut sess) = self.screen {
                            sess.menu_state = match (province_idx, city_idx) {
                                (Some(p), Some(_))
                                    if crate::screensaver::cities::PROVINCES
                                        .get(p)
                                        .is_some_and(|pr| pr.cities.len() > 1) =>
                                {
                                    ReaderMenuState::CityPicker {
                                        province_idx: Some(p),
                                        city_idx: None,
                                        page: 0,
                                    }
                                }
                                (Some(_), _) => ReaderMenuState::CityPicker {
                                    province_idx: None,
                                    city_idx: None,
                                    page: 0,
                                },
                                (None, _) => ReaderMenuState::Settings,
                            };
                        }
                    }
                }
                return UpdateResult::Redraw { flashing: false };
            }
            if x >= toc_x0 - 10 && x <= toc_x1 + 10 {
                let is_open = matches!(
                    self.screen,
                    Screen::Reader(ReaderSession {
                        menu_state: ReaderMenuState::Toc { .. },
                        ..
                    })
                );
                if is_open {
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.menu_state = ReaderMenuState::TopBar;
                    }
                } else {
                    self.open_reader_toc(fonts);
                }
                return UpdateResult::Redraw { flashing: false };
            }
            if self.is_reader_menu_tap(x, y) {
                let opening = !matches!(
                    self.screen,
                    Screen::Reader(ReaderSession { menu_state: ReaderMenuState::TopBar, .. })
                );
                if let Screen::Reader(ref mut s) = self.screen {
                    s.menu_state = if s.menu_state == ReaderMenuState::TopBar {
                        ReaderMenuState::Closed
                    } else {
                        ReaderMenuState::TopBar
                    };
                }
                // Wrapper: GC16 partial full-screen on open/close
                // (user-local GL16 band ghosted; see library menu).
                return UpdateResult::Redraw { flashing: opening };
            }
            return UpdateResult::None;
        }

        match menu_state {
            ReaderMenuState::Closed => UpdateResult::None,
            ReaderMenuState::TopBar => {
                let panel_bottom = TOP_BAR_H + 7 * OVERLAY_ROW_H;
                if y >= panel_bottom {
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.menu_state = ReaderMenuState::Closed;
                    }
                    return UpdateResult::Redraw { flashing: false };
                }
                let row = (y - TOP_BAR_H).div_euclid(OVERLAY_ROW_H);
                match row {
                    QUICK_MENU_WIFI_ROW => {
                        self.toggle_wifi();
                        return UpdateResult::Redraw { flashing: false };
                    }
                    QUICK_MENU_NIGHT_ROW => {
                        self.toggle_night_mode();
                        return UpdateResult::Redraw { flashing: true };
                    }
                    QUICK_MENU_BRIGHTNESS_ROW => {
                        let row_y = quick_menu_brightness_row_y();
                        if y < row_y + 12 || y > row_y + OVERLAY_ROW_H - 12 {
                            return UpdateResult::None;
                        }
                        if !self.handle_brightness_row_tap(x) { return UpdateResult::None; }
                    }
                    3 | 5 => {
                        if let Screen::Reader(ref mut s) = self.screen {
                            s.menu_state = ReaderMenuState::Settings;
                        }
                    }
                    4 => self.open_reader_toc(fonts),
                    6 => {
                        self.record_current_progress();
                        self.save_state();
                        return UpdateResult::Exit;
                    }
                    _ => {}
                }
                UpdateResult::Redraw { flashing: false }
            }
            ReaderMenuState::Settings => self.handle_reader_settings_tap(x, y, fonts),
            ReaderMenuState::DisplaySettings => self.handle_display_settings_tap(x, y),
            ReaderMenuState::Toc { scroll_px } => self.handle_toc_panel_tap(x, y, scroll_px, fonts),
            ReaderMenuState::CityPicker { province_idx, city_idx, page } => {
                self.handle_city_picker_tap(x, y, province_idx, city_idx, page)
            }
        }
    }

    fn toggle_wifi(&mut self) {
        let next = !self.wifi_enabled.unwrap_or(false);
        device::set_wifi_enabled(next);
        self.wifi_enabled = Some(next);
    }

    fn handle_reader_settings_tap(
        &mut self,
        x: i32,
        y: i32,
        fonts: Option<&FontSet>,
    ) -> UpdateResult {
        if y < TOP_BAR_H + 24 || y > TOP_BAR_H + 540 + 2 * OVERLAY_ROW_H {
            if let Screen::Reader(ref mut s) = self.screen {
                s.menu_state = ReaderMenuState::TopBar;
            }
            return UpdateResult::Redraw { flashing: false };
        }
        let row = (y - (TOP_BAR_H + 104)).div_euclid(OVERLAY_ROW_H);
        if row == 0 {
            if x > self.width / 2 {
                if let Screen::Reader(ref mut s) = self.screen {
                    s.menu_state = ReaderMenuState::DisplaySettings;
                }
                return UpdateResult::Redraw { flashing: false };
            }
            return UpdateResult::None;
        }
        if row == 4 {
            if x > self.width / 2 {
                self.state.swap_page_keys = !self.state.swap_page_keys;
                self.save_state();
                return UpdateResult::Redraw { flashing: false };
            }
            return UpdateResult::None;
        }
        if row == 5 {
            if x > self.width / 2 {
                self.state.show_footer_status = !self.state.show_footer_status;
                self.save_state();
                return UpdateResult::Redraw { flashing: false };
            }
            return UpdateResult::None;
        }
        let (minus_x0, minus_x1, _, _, plus_x0, plus_x1) = self.settings_row_control_bounds();
        let dir = if x >= minus_x0 && x <= minus_x1 {
            -1
        } else if x >= plus_x0 && x <= plus_x1 {
            1
        } else {
            0
        };
        if dir == 0 {
            return UpdateResult::None;
        }
        let changed = match row {
            1 => self
                .state
                .settings
                .adjust_font_size(dir as f32 * LayoutSettings::FONT_SIZE_STEP),
            2 => self
                .state
                .settings
                .adjust_line_height(dir as f32 * LayoutSettings::LINE_HEIGHT_STEP),
            3 => self
                .state
                .settings
                .adjust_margin(dir * LayoutSettings::MARGIN_STEP),
            _ => false,
        };
        if changed {
            self.reflow_current_chapter(fonts);
            self.record_current_progress();
            UpdateResult::Redraw { flashing: false }
        } else {
            UpdateResult::None
        }
    }

    fn set_active_brightness(&mut self, level: u8) {
        let level = snap_brightness(level.clamp(device::FRONTLIGHT_MIN, device::FRONTLIGHT_MAX));
        let stored = if self.state.night_mode {
            self.state.night_brightness
        } else {
            self.state.day_brightness
        };
        if level == self.frontlight && level == stored {
            return; // No change: skip set_frontlight + save_state.
        }
        let prev = self.frontlight;
        self.frontlight = level;
        if self.state.night_mode {
            self.state.night_brightness = level;
        } else {
            self.state.day_brightness = level;
        }
        device::set_frontlight_logged(level, Some(prev), "set-active-brightness");
        self.save_state();
    }

    fn handle_display_settings_tap(&mut self, x: i32, y: i32) -> UpdateResult {
        if y < TOP_BAR_H + 24 || y > TOP_BAR_H + 620 {
            if let Screen::Reader(ref mut s) = self.screen {
                s.menu_state = ReaderMenuState::Settings;
            }
            if matches!(self.screen, Screen::Library { .. }) {
                self.library_menu = LibraryMenuState::Settings;
            }
            return UpdateResult::Redraw { flashing: false };
        }
        let (bar_x0, bar_x1) = self.brightness_bar_bounds();
        let button_left = BRIGHTNESS_MINUS_X;
        let button_right = self.width - MENU_SIDE_MARGIN - OVERLAY_BTN_W;
        let row = y - TOP_BAR_H;
        if row >= 100 && row < 190 {
            let before = self.active_brightness_step();
            if x >= button_left && x <= button_left + OVERLAY_BTN_W {
                self.adjust_active_brightness_step(-1);
            } else if x >= button_right {
                self.adjust_active_brightness_step(1);
            } else if x >= bar_x0 && x <= bar_x1 {
                let frac = (x - bar_x0) as f32 / (bar_x1 - bar_x0).max(1) as f32;
                self.set_active_brightness_step_from_frac(frac);
            }
            return if self.active_brightness_step() != before {
                UpdateResult::Redraw { flashing: false }
            } else {
                UpdateResult::None
            };
        } else if row >= 260 && row < 350 && x >= self.width - MENU_SIDE_MARGIN - DISPLAY_NIGHT_TOGGLE_W
        {
            self.toggle_night_mode();
            return UpdateResult::Redraw { flashing: true };
        } else if self.state.night_mode && row >= 390 && row < 510 {
            let cur_step = brightness_step(self.state.night_brightness) as i32;
            let next = if x >= button_left && x <= button_left + OVERLAY_BTN_W {
                Some(brightness_level_for_step((cur_step - 1).clamp(1, BRIGHTNESS_STEPS as i32) as u8))
            } else if x >= button_right {
                Some(brightness_level_for_step((cur_step + 1).clamp(1, BRIGHTNESS_STEPS as i32) as u8))
            } else if x >= bar_x0 && x <= bar_x1 {
                let frac = ((x - bar_x0) as f32 / (bar_x1 - bar_x0).max(1) as f32).clamp(0.0, 1.0);
                Some(brightness_level_for_step(brightness_step_from_frac(frac)))
            } else {
                None
            };
            if let Some(level) = next {
                // night_mode is on in this row, so this writes the
                // night level and early-returns when unchanged.
                let before = self.active_brightness_step();
                self.set_active_brightness(level);
                return if self.active_brightness_step() != before {
                    UpdateResult::Redraw { flashing: false }
                } else {
                    UpdateResult::None
                };
            }
        } else if row >= 520 {
            if let Screen::Reader(ref mut s) = self.screen {
                s.menu_state = ReaderMenuState::Settings;
            }
            if matches!(self.screen, Screen::Library { .. }) {
                self.library_menu = LibraryMenuState::Settings;
            }
            return UpdateResult::Redraw { flashing: false };
        }
        UpdateResult::None
    }

    fn handle_toc_panel_tap(
        &mut self,
        x: i32,
        y: i32,
        scroll_px: i32,
        fonts: Option<&FontSet>,
    ) -> UpdateResult {
        let panel_h = self.toc_panel_height();
        let panel_bottom = TOP_BAR_H + panel_h;
        if y >= panel_bottom {
            if let Screen::Reader(ref mut s) = self.screen {
                s.menu_state = ReaderMenuState::Closed;
            }
            return UpdateResult::Redraw { flashing: false };
        }

        let list_start = TOP_BAR_H + 12;
        let list_bottom = panel_bottom - 12;

        enum TocTapAction {
            None,
            Redraw,
            Jump {
                chapter_idx: usize,
                anchor: Option<String>,
            },
        }

        let vp_h = self.toc_viewport_height();
        let action = match self.screen {
            Screen::Reader(ref mut s) => {
                let visible = Self::toc_visible_indices(&s.book.toc, &s.toc_expanded);
                let max_px = Self::toc_max_scroll_for_len(visible.len(), vp_h);
                let cur_px = scroll_px.clamp(0, max_px);

                // Tap on right-side scrollbar track jumps proportionally
                if max_px > 0
                    && x >= self.width - TOC_SCROLLBAR_HIT_W
                    && y >= list_start
                    && y <= list_bottom
                {
                    let frac = ((y - list_start) as f32 / (list_bottom - list_start).max(1) as f32)
                        .clamp(0.0, 1.0);
                    let target_px = (frac * max_px as f32).round() as i32;
                    if target_px != cur_px {
                        s.menu_state = ReaderMenuState::Toc {
                            scroll_px: target_px,
                        };
                        s.toc_pending_scroll_px = None;
                        TocTapAction::Redraw
                    } else {
                        TocTapAction::None
                    }
                } else {
                    let content_y = cur_px + (y - list_start);
                    if y >= list_start && y < list_bottom && content_y >= 0 {
                        let vis_idx = (content_y / TOC_ROW_H) as usize;
                        if let Some(&toc_idx) = visible.get(vis_idx) {
                            let has_tree = s
                                .book
                                .toc
                                .iter()
                                .enumerate()
                                .any(|(i, _)| Self::toc_has_children(&s.book.toc, i));
                            let has_children = Self::toc_has_children(&s.book.toc, toc_idx);
                            let item = &s.book.toc[toc_idx];
                            let indent = (item.level.min(3) as i32) * TOC_INDENT_STEP;
                            let tx = MENU_SIDE_MARGIN
                                + indent
                                + if has_tree { TOC_TRIANGLE_COL_W } else { 12 };
                            if has_children && x < tx {
                                if !s.toc_expanded.remove(&toc_idx) {
                                    s.toc_expanded.insert(toc_idx);
                                }
                                let new_vis_len =
                                    Self::toc_visible_indices(&s.book.toc, &s.toc_expanded).len();
                                let new_max_px = Self::toc_max_scroll_for_len(new_vis_len, vp_h);
                                s.menu_state = ReaderMenuState::Toc {
                                    scroll_px: cur_px.clamp(0, new_max_px),
                                };
                                s.toc_pending_scroll_px = None;
                                TocTapAction::Redraw
                            } else {
                                TocTapAction::Jump {
                                    chapter_idx: item.chapter_idx,
                                    anchor: item.anchor.clone(),
                                }
                            }
                        } else {
                            TocTapAction::None
                        }
                    } else {
                        TocTapAction::None
                    }
                }
            }
            _ => return UpdateResult::None,
        };

        match action {
            TocTapAction::None => UpdateResult::None,
            TocTapAction::Redraw => self.toc_redraw_region(),
            TocTapAction::Jump {
                chapter_idx: ch_idx,
                anchor,
            } => {
                let (same_chapter, prev_pos) = match self.screen {
                    Screen::Reader(ref s) => {
                        let para_idx = s
                            .pages
                            .get(s.page_idx)
                            .and_then(|p| p.lines.first())
                            .map(|l| l.para_idx)
                            .unwrap_or(0);
                        (s.chapter_idx == ch_idx, (s.chapter_idx, para_idx))
                    }
                    _ => return UpdateResult::None,
                };
                if same_chapter {
                    if let Screen::Reader(ref mut s) = self.screen {
                        let target_page = anchor
                            .as_deref()
                            .and_then(|a| Self::find_anchor_page(&s.paragraphs, &s.pages, a))
                            .unwrap_or(0);
                        if target_page != s.page_idx {
                            s.jump_back = Some(prev_pos);
                        }
                        s.page_idx = target_page;
                        s.menu_state = ReaderMenuState::Closed;
                    }
                    self.record_current_progress();
                    self.turns_since_full_refresh = 0;
                    return UpdateResult::Redraw { flashing: false };
                }
                let loaded = match self.screen {
                    Screen::Reader(ref s) => s.book.load_chapter(ch_idx).map(|paras| {
                        let imgs = Self::load_images_for_layout(
                            &s.book,
                            &paras,
                            self.width,
                            self.height,
                            &self.state.settings,
                        );
                        (paras, imgs)
                    }),
                    _ => return UpdateResult::None,
                };
                if let Ok((paras, imgs)) = loaded {
                    let pages = Self::layout_paragraphs_with_images(
                        self.width,
                        self.height,
                        &self.state.settings,
                        &paras,
                        fonts,
                        &imgs,
                    );
                    let target_page = anchor
                        .as_deref()
                        .and_then(|a| Self::find_anchor_page(&paras, &pages, a))
                        .unwrap_or(0);
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.jump_back = Some(prev_pos);
                        s.chapter_idx = ch_idx;
                        s.paragraphs = paras;
                        s.pages = pages;
                        s.page_idx = target_page;
                        s.chapter_images = imgs;
                        s.menu_state = ReaderMenuState::Closed;
                    }
                    self.error_banner = None;
                    self.record_current_progress();
                    self.turns_since_full_refresh = 0;
                    UpdateResult::Redraw { flashing: false }
                } else {
                    self.error_banner = Some("章节读取失败，无法跳转".to_string());
                    UpdateResult::Redraw { flashing: false }
                }
            }
        }
    }

    fn reader_jump_back_bounds(&self) -> (i32, i32) {
        let (_, (toc_x0, _)) = self.top_bar_button_bounds();
        let x1 = toc_x0 - 20;
        let x0 = x1 - 210;
        (x0, x1)
    }

    fn jump_back_to_saved_position(&mut self, fonts: Option<&FontSet>) -> UpdateResult {
        let saved = match self.screen {
            Screen::Reader(ref mut s) => s.jump_back.take(),
            _ => None,
        };
        let Some((target_ch, target_para)) = saved else {
            return UpdateResult::None;
        };
        let same_chapter = matches!(
            self.screen,
            Screen::Reader(ref s) if s.chapter_idx == target_ch
        );
        if same_chapter {
            if let Screen::Reader(ref mut s) = self.screen {
                s.page_idx = page_for_para(&s.pages, target_para);
                s.menu_state = ReaderMenuState::Closed;
            }
            self.error_banner = None;
            self.record_current_progress();
            self.turns_since_full_refresh = 0;
            return UpdateResult::Redraw { flashing: false };
        }
        let loaded = match self.screen {
            Screen::Reader(ref s) => s.book.load_chapter(target_ch).map(|paras| {
                let imgs = Self::load_images_for_layout(
                    &s.book,
                    &paras,
                    self.width,
                    self.height,
                    &self.state.settings,
                );
                (paras, imgs)
            }),
            _ => return UpdateResult::None,
        };
        if let Ok((paras, imgs)) = loaded {
            let pages = Self::layout_paragraphs_with_images(
                self.width,
                self.height,
                &self.state.settings,
                &paras,
                fonts,
                &imgs,
            );
            let target_page = page_for_para(&pages, target_para);
            if let Screen::Reader(ref mut s) = self.screen {
                s.chapter_idx = target_ch;
                s.paragraphs = paras;
                s.pages = pages;
                s.page_idx = target_page;
                s.chapter_images = imgs;
                s.menu_state = ReaderMenuState::Closed;
            }
            self.error_banner = None;
            self.record_current_progress();
            self.turns_since_full_refresh = 0;
            UpdateResult::Redraw { flashing: false }
        } else {
            self.error_banner = Some("章节读取失败，无法返回原位".to_string());
            UpdateResult::Redraw { flashing: false }
        }
    }

    fn battery_percent_cached(&mut self) -> Option<u8> {
        let now = std::time::Instant::now();
        if let Some((pct, at)) = self.cached_battery {
            if now.duration_since(at) < std::time::Duration::from_secs(60) {
                return pct;
            }
        }
        let pct = device::read_battery_percent();
        self.cached_battery = Some((pct, now));
        pct
    }

    fn reflow_current_chapter(&mut self, fonts: Option<&FontSet>) {
        let width = self.width;
        let height = self.height;
        let settings = self.state.settings.clone();
        if let Screen::Reader(ref mut s) = self.screen {
            let (old_para, old_byte_offset) = s
                .pages
                .get(s.page_idx)
                .map(|p| {
                    p.lines
                        .first()
                        .map(|l| (l.para_idx, l.para_byte_start))
                        .unwrap_or((p.first_para_idx, 0))
                })
                .unwrap_or((0, 0));
            let new_imgs =
                Self::load_images_for_layout(&s.book, &s.paragraphs, width, height, &settings);
            let new_pages = Self::layout_paragraphs_with_images(
                width,
                height,
                &settings,
                &s.paragraphs,
                fonts,
                &new_imgs,
            );
            let new_page_idx = page_for_para_offset(&new_pages, old_para, old_byte_offset);
            s.chapter_images = new_imgs;
            s.pages = new_pages;
            s.page_idx = new_page_idx;
            s.book_page_counts = None;
            s.book_toc_offsets = None;
        } else {
            return;
        }
        if self.state.progress_mode != ProgressMode::ChapterPage {
            self.ensure_book_page_counts(fonts);
        }
    }

    fn next_turn_flashing(&mut self) -> bool {
        self.turns_since_full_refresh += 1;
        if self.turns_since_full_refresh >= FULL_REFRESH_EVERY_TURNS {
            self.turns_since_full_refresh = 0;
            true
        } else {
            false
        }
    }

    fn reader_prev_page(&mut self, fonts: Option<&FontSet>) -> UpdateResult {
        let need_prev_chapter = match self.screen {
            Screen::Reader(ref mut s) => {
                if s.page_idx > 0 {
                    s.page_idx -= 1;
                    None
                } else if s.chapter_idx > 0 {
                    Some(s.chapter_idx - 1)
                } else {
                    return UpdateResult::None;
                }
            }
            _ => return UpdateResult::None,
        };

        if let Some(target_ch) = need_prev_chapter {
            let loaded = match self.screen {
                Screen::Reader(ref s) => s.book.load_chapter(target_ch).map(|paras| {
                    let imgs = Self::load_images_for_layout(
                        &s.book,
                        &paras,
                        self.width,
                        self.height,
                        &self.state.settings,
                    );
                    (paras, imgs)
                }),
                _ => return UpdateResult::None,
            };
            match loaded {
                Ok((paras, imgs)) => {
                    let pages = Self::layout_paragraphs_with_images(
                        self.width,
                        self.height,
                        &self.state.settings,
                        &paras,
                        fonts,
                        &imgs,
                    );
                    let last = pages.len().saturating_sub(1);
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.chapter_idx = target_ch;
                        s.paragraphs = paras;
                        s.pages = pages;
                        s.page_idx = last;
                        s.chapter_images = imgs;
                    }
                    self.error_banner = None;
                    self.record_current_progress();
                    if self.next_turn_flashing() {
                        UpdateResult::RedrawMode {
                            mode: RefreshMode::Gc16Partial,
                        }
                    } else {
                        UpdateResult::Redraw { flashing: false }
                    }
                }
                Err(err) => {
                    eprintln!("[easydu] prev chapter load failed: {err}");
                    self.error_banner = Some("上一章读取失败".to_string());
                    UpdateResult::Redraw { flashing: false }
                }
            }
        } else {
            self.error_banner = None;
            self.record_current_progress();
            if self.next_turn_flashing() {
                UpdateResult::RedrawMode {
                    mode: RefreshMode::Gc16Partial,
                }
            } else {
                UpdateResult::Redraw { flashing: false }
            }
        }
    }

    fn reader_next_page(&mut self, fonts: Option<&FontSet>) -> UpdateResult {
        let need_next_chapter = match self.screen {
            Screen::Reader(ref mut s) => {
                if s.page_idx + 1 < s.pages.len() {
                    s.page_idx += 1;
                    None
                } else if s.chapter_idx + 1 < s.book.chapter_count() {
                    Some(s.chapter_idx + 1)
                } else {
                    return UpdateResult::None;
                }
            }
            _ => return UpdateResult::None,
        };

        if let Some(target_ch) = need_next_chapter {
            let loaded = match self.screen {
                Screen::Reader(ref s) => s.book.load_chapter(target_ch).map(|paras| {
                    let imgs = Self::load_images_for_layout(
                        &s.book,
                        &paras,
                        self.width,
                        self.height,
                        &self.state.settings,
                    );
                    (paras, imgs)
                }),
                _ => return UpdateResult::None,
            };
            match loaded {
                Ok((paras, imgs)) => {
                    let pages = Self::layout_paragraphs_with_images(
                        self.width,
                        self.height,
                        &self.state.settings,
                        &paras,
                        fonts,
                        &imgs,
                    );
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.chapter_idx = target_ch;
                        s.paragraphs = paras;
                        s.pages = pages;
                        s.page_idx = 0;
                        s.chapter_images = imgs;
                    }
                    self.error_banner = None;
                    self.record_current_progress();
                    if self.next_turn_flashing() {
                        UpdateResult::RedrawMode {
                            mode: RefreshMode::Gc16Partial,
                        }
                    } else {
                        UpdateResult::Redraw { flashing: false }
                    }
                }
                Err(err) => {
                    eprintln!("[easydu] next chapter load failed: {err}");
                    self.error_banner = Some("下一章读取失败".to_string());
                    UpdateResult::Redraw { flashing: false }
                }
            }
        } else {
            self.error_banner = None;
            self.record_current_progress();
            if self.next_turn_flashing() {
                UpdateResult::RedrawMode {
                    mode: RefreshMode::Gc16Partial,
                }
            } else {
                UpdateResult::Redraw { flashing: false }
            }
        }
    }

    pub fn render(&mut self, canvas: &mut Canvas, fonts: &FontSet) {
        canvas.clear(COLOR_WHITE);
        match self.screen {
            Screen::Library { page_idx } => self.render_library(canvas, fonts, page_idx),
            Screen::Reader(_) => self.render_reader(canvas, fonts),
        }
        if matches!(self.screen, Screen::Library { .. }) {
            match self.library_menu {
                LibraryMenuState::Closed => {}
                LibraryMenuState::Quick => self.render_library_quick_menu(canvas, fonts),
                LibraryMenuState::Settings => self.render_library_settings(canvas, fonts),
                LibraryMenuState::DisplaySettings => self.render_display_settings(canvas, fonts),
                LibraryMenuState::CityPicker { province_idx, city_idx, page, .. } => {
                    self.render_city_picker(canvas, fonts, province_idx, city_idx, page)
                }
            }
        }
        if self.ssh_password_entry.is_some() {
            self.render_ssh_password_entry(canvas, fonts);
        }
        if matches!(self.screen, Screen::Reader(_)) {
            if let Some(ref err) = self.error_banner {
                let strip_h = 72;
                let strip_y = self.height - READER_FOOTER_H - strip_h - 12;
                canvas.fill_rect(0, strip_y, self.width, strip_h, COLOR_WHITE);
                canvas.draw_hline(0, strip_y, self.width, 2, COLOR_BLACK);
                canvas.draw_hline(0, strip_y + strip_h - 2, self.width, 2, COLOR_BLACK);
                let txt = fonts.truncate_text(
                    err,
                    28.0,
                    (self.width - MENU_SIDE_MARGIN * 2) as f32,
                );
                canvas.draw_text_line(fonts, MENU_SIDE_MARGIN, strip_y + 20, &txt, 28.0, COLOR_BLACK);
            }
        }
        if self.state.night_mode {
            canvas.invert_rows(0, self.height);
        }
    }

    fn render_library(&mut self, canvas: &mut Canvas, fonts: &FontSet, page_idx: usize) {
        // Left title (书架 / current layer) is always shown so the user
        // knows where they are; grid layout below never moves.
        {
            // In a sub-layer the left side is a back button naming the
            // layer above; the current layer title follows it.
            let mut title_x = GRID_MARGIN_X;
            if let Some(label) = self.library_back_label() {
                let bw = back_button_width(label);
                let btn_y = (TOP_BAR_H - MENU_BTN_H) / 2;
                canvas.draw_rect_border(MENU_SIDE_MARGIN, btn_y, bw, MENU_BTN_H, 3, COLOR_BLACK);
                canvas.draw_text_centered(fonts, MENU_SIDE_MARGIN, btn_y, bw, MENU_BTN_H, label, 30.0, COLOR_BLACK);
                title_x = MENU_SIDE_MARGIN + bw + 28;
            }
            canvas.draw_text_line_bold(fonts, title_x, 46, self.library_current_layer_title(), 42.0, COLOR_BLACK);
            if self.library_menu != LibraryMenuState::Closed {
                canvas.draw_hline(0, TOP_BAR_H - 3, self.width, 3, COLOR_BLACK);
            }
        }

        if let Some(ref err) = self.error_banner {
            let max_info_w = (self.width - GRID_MARGIN_X * 2) as f32;
            let err_txt = fonts.truncate_text(err, 22.0, max_info_w);
            canvas.draw_text_line(
                fonts,
                GRID_MARGIN_X,
                TOP_BAR_H + 6,
                &err_txt,
                22.0,
                COLOR_BLACK,
            );
        }

        let inner_w = self.width - GRID_MARGIN_X * 2;
        if self.books.is_empty() {
            canvas.draw_text_centered(
                fonts,
                GRID_MARGIN_X,
                520,
                inner_w,
                220,
                "未找到 EPUB 图书（请放入 /mnt/us/documents/books）",
                30.0,
                COLOR_GRAY,
            );
        } else {
            let start = page_idx * BOOKS_PER_PAGE;
            let end = (start + BOOKS_PER_PAGE).min(self.books.len());
            for (slot, idx) in (start..end).enumerate() {
                let (cx, cy) = Self::grid_cell_rect(slot);
                let book = self.books[idx].clone();
                let progress = self.state.get_progress(&book.key).cloned();

                let cover_pixels = if self.defer_cover_decode {
                    self.cover_cache.get_cached(&book)
                } else {
                    self.cover_cache.get_or_load(&book)
                };
                if let Some(pixels) = cover_pixels {
                    canvas.blit_y8(cx, cy, pixels, GRID_CELL_W, GRID_COVER_H);
                    canvas.draw_rect_border(cx, cy, GRID_CELL_W, GRID_COVER_H, 2, COLOR_BLACK);
                } else {
                    // Clean typographic fallback cover
                    canvas.fill_rect(cx, cy, GRID_CELL_W, GRID_COVER_H, COLOR_SOFT_BG);
                    canvas.draw_rect_border(cx, cy, GRID_CELL_W, GRID_COVER_H, 2, COLOR_BLACK);
                    canvas.draw_rect_border(
                        cx + 16,
                        cy + 16,
                        GRID_CELL_W - 32,
                        GRID_COVER_H - 32,
                        1,
                        COLOR_LIGHT_GRAY,
                    );
                    let title_lines = wrap_paragraph_lines(
                        |s| fonts.measure_text_styled(s, 28.0, true),
                        &book.title,
                        (GRID_CELL_W - 60) as f32,
                    );
                    let shown_lines: Vec<String> = title_lines.into_iter().take(4).collect();
                    let block_h = shown_lines.len() as i32 * 40;
                    let mut ty = cy + (GRID_COVER_H - block_h) / 2 - 20;
                    for line in &shown_lines {
                        let lw = fonts.measure_text_styled(line, 28.0, true).round() as i32;
                        canvas.draw_text_line_bold(
                            fonts,
                            cx + (GRID_CELL_W - lw) / 2,
                            ty,
                            line,
                            28.0,
                            COLOR_BLACK,
                        );
                        ty += 40;
                    }
                    if !book.author.trim().is_empty() {
                        let author =
                            fonts.truncate_text(&book.author, 22.0, (GRID_CELL_W - 60) as f32);
                        let aw = fonts.measure_text(&author, 22.0).round() as i32;
                        canvas.draw_text_line(
                            fonts,
                            cx + (GRID_CELL_W - aw) / 2,
                            cy + GRID_COVER_H - 58,
                            &author,
                            22.0,
                            COLOR_GRAY,
                        );
                    }
                }

                // Bottom-right progress pill inside cover
                if let Some(p) = progress {
                    if p.percent > 0 {
                        let pill_txt = if p.percent >= 100 {
                            "已读".to_string()
                        } else {
                            format!("{}%", p.percent)
                        };
                        let pw = (fonts.measure_text(&pill_txt, 22.0).round() as i32 + 24).max(66);
                        let ph = 36;
                        let px = cx + GRID_CELL_W - pw - 10;
                        let py = cy + GRID_COVER_H - ph - 10;
                        canvas.fill_rect(px, py, pw, ph, COLOR_BLACK);
                        canvas.draw_text_centered(
                            fonts,
                            px,
                            py,
                            pw,
                            ph,
                            &pill_txt,
                            22.0,
                            COLOR_WHITE,
                        );
                    }
                }

                // Book title below cover (up to 2 lines)
                let title_lines = wrap_paragraph_lines(
                    |s| fonts.measure_text(s, 24.0),
                    &book.title,
                    GRID_CELL_W as f32,
                );
                for (li, line) in title_lines.iter().take(2).enumerate() {
                    let display = if li == 1 && title_lines.len() > 2 {
                        fonts.truncate_text(&format!("{line}…"), 24.0, GRID_CELL_W as f32)
                    } else {
                        line.clone()
                    };
                    canvas.draw_text_line(
                        fonts,
                        cx,
                        cy + GRID_COVER_H + 14 + li as i32 * 34,
                        &display,
                        24.0,
                        COLOR_BLACK,
                    );
                }
            }
        }

        let footer_y = self.height - LIB_FOOTER_H;
        canvas.draw_hline(GRID_MARGIN_X, footer_y, inner_w, 2, COLOR_LIGHT_GRAY);
        let total_pages = self.library_page_count();
        let left_text = format!(
            "第 {} / {} 页 · 共 {} 本书",
            page_idx + 1,
            total_pages,
            self.books.len()
        );
        canvas.draw_text_line(
            fonts,
            GRID_MARGIN_X,
            footer_y + 30,
            &left_text,
            26.0,
            COLOR_DARK,
        );
        let hint = "点击封面阅读 · 翻页键切页";
        let hint_w = fonts.measure_text(hint, 24.0).round() as i32;
        canvas.draw_text_line(
            fonts,
            self.width - GRID_MARGIN_X - hint_w,
            footer_y + 32,
            hint,
            24.0,
            COLOR_GRAY,
        );
    }

    /// Full-width dropdown shell under the top bar: white panel, row dividers,
    /// thick bottom edge. Rows are OVERLAY_ROW_H tall for finger taps.
    fn render_dropdown_shell(&self, canvas: &mut Canvas, rows: i32) {
        let h = rows * OVERLAY_ROW_H;
        canvas.fill_rect(0, TOP_BAR_H, self.width, h, COLOR_WHITE);
        for row in 1..rows {
            canvas.draw_hline(
                MENU_SIDE_MARGIN,
                TOP_BAR_H + row * OVERLAY_ROW_H,
                self.width - MENU_SIDE_MARGIN * 2,
                1,
                COLOR_LIGHT_GRAY,
            );
        }
        canvas.draw_hline(0, TOP_BAR_H + h - 4, self.width, 4, COLOR_BLACK);
    }

    fn render_brightness_row(&self, canvas: &mut Canvas, fonts: &FontSet, ry: i32) {
        let (bar_x0, bar_x1) = self.brightness_bar_bounds();
        let minus_x = BRIGHTNESS_MINUS_X;
        let plus_x = self.width - MENU_SIDE_MARGIN - OVERLAY_BTN_W;
        let btn_y = ry + (OVERLAY_ROW_H - OVERLAY_BTN_H) / 2;
        canvas.draw_text_line(fonts, MENU_SIDE_MARGIN, ry + 68, "亮度", 38.0, COLOR_BLACK);
        for (bx, label) in [(minus_x, "−"), (plus_x, "+")] {
            canvas.draw_rect_border(bx, btn_y, OVERLAY_BTN_W, OVERLAY_BTN_H, 2, COLOR_BLACK);
            canvas.draw_text_centered(fonts, bx, btn_y, OVERLAY_BTN_W, OVERLAY_BTN_H, label, 42.0, COLOR_BLACK);
        }
        let bar_w = bar_x1 - bar_x0;
        let step = self.active_brightness_step();
        render_brightness_bar(canvas, bar_x0, ry + 44, bar_w, 20, step, 1);
        canvas.draw_text_line(fonts, MENU_SIDE_MARGIN + 104, ry + 66, &format!("{step}/{BRIGHTNESS_STEPS}"), 32.0, COLOR_GRAY);
    }

    fn render_wifi_row(&self, canvas: &mut Canvas, fonts: &FontSet, ry: i32) {
        let switch_w = 210;
        let switch_x = self.width - MENU_SIDE_MARGIN - switch_w;
        let btn_y = ry + (OVERLAY_ROW_H - OVERLAY_BTN_H) / 2;
        canvas.draw_text_line(fonts, MENU_SIDE_MARGIN, ry + 68, "Wi-Fi", 38.0, COLOR_BLACK);
        canvas.draw_rect_border(switch_x, btn_y, switch_w, OVERLAY_BTN_H, 2, COLOR_BLACK);
        canvas.draw_text_centered(
            fonts,
            switch_x,
            btn_y,
            switch_w,
            OVERLAY_BTN_H,
            if self.wifi_enabled.unwrap_or(false) { "● 开启" } else { "○ 关闭" },
            34.0,
            COLOR_BLACK,
        );
    }

    fn render_night_row(&self, canvas: &mut Canvas, fonts: &FontSet, ry: i32) {
        let switch_w = 210;
        let switch_x = self.width - MENU_SIDE_MARGIN - switch_w;
        let btn_y = ry + (OVERLAY_ROW_H - OVERLAY_BTN_H) / 2;
        canvas.draw_text_line(fonts, MENU_SIDE_MARGIN, ry + 68, "夜间模式", 38.0, COLOR_BLACK);
        canvas.draw_rect_border(switch_x, btn_y, switch_w, OVERLAY_BTN_H, 2, COLOR_BLACK);
        canvas.draw_text_centered(
            fonts,
            switch_x,
            btn_y,
            switch_w,
            OVERLAY_BTN_H,
            if self.state.night_mode { "● 开启" } else { "○ 关闭" },
            34.0,
            COLOR_BLACK,
        );
    }

    /// Label left, optional current value + chevron right-aligned.
    fn render_menu_link_row(&self, canvas: &mut Canvas, fonts: &FontSet, ry: i32, label: &str, value: Option<&str>) {
        canvas.draw_text_line(fonts, MENU_SIDE_MARGIN, ry + 68, label, 38.0, COLOR_BLACK);
        let right = match value {
            Some(v) => format!("{v}  ›"),
            None => "›".to_string(),
        };
        let w = fonts.measure_text(&right, 34.0).round() as i32;
        canvas.draw_text_line(fonts, self.width - MENU_SIDE_MARGIN - w, ry + 66, &right, 34.0, COLOR_DARK);
    }

    fn render_library_quick_menu(&self, canvas: &mut Canvas, fonts: &FontSet) {
        self.render_dropdown_shell(canvas, 7);
        let switch_w = 210;
        let switch_x = self.width - MENU_SIDE_MARGIN - switch_w;
        for row in 0..7 {
            let ry = quick_menu_row_y(row);
            match row {
                QUICK_MENU_WIFI_ROW => self.render_wifi_row(canvas, fonts, ry),
                QUICK_MENU_NIGHT_ROW => self.render_night_row(canvas, fonts, ry),
                QUICK_MENU_BRIGHTNESS_ROW => self.render_brightness_row(canvas, fonts, ry),
                3 => {
                    let value = match self.state.library_sort {
                        LibrarySortMode::Recent => "最近阅读",
                        LibrarySortMode::Title => "书名",
                    };
                    self.render_menu_link_row(canvas, fonts, ry, "排序方式", Some(value));
                }
                4 => {
                    let btn_y = ry + (OVERLAY_ROW_H - OVERLAY_BTN_H) / 2;
                    canvas.draw_text_line(fonts, MENU_SIDE_MARGIN, ry + 68, "SSH 服务", 38.0, COLOR_BLACK);
                    let status_x = MENU_SIDE_MARGIN + 220;
                    let status = fonts.truncate_text(
                        &self.ssh_message,
                        30.0,
                        (switch_x - status_x - 20).max(40) as f32,
                    );
                    canvas.draw_text_line(
                        fonts,
                        status_x,
                        ry + 66,
                        &status,
                        30.0,
                        if self.ssh_running { COLOR_DARK } else { COLOR_GRAY },
                    );
                    canvas.draw_rect_border(switch_x, btn_y, switch_w, OVERLAY_BTN_H, 2, COLOR_BLACK);
                    canvas.draw_text_centered(
                        fonts,
                        switch_x,
                        btn_y,
                        switch_w,
                        OVERLAY_BTN_H,
                        if self.ssh_enabled_requested { "关闭" } else { "开启" },
                        34.0,
                        COLOR_BLACK,
                    );
                }
                5 => self.render_menu_link_row(canvas, fonts, ry, "设置", None),
                6 => {
                    canvas.draw_text_line(fonts, MENU_SIDE_MARGIN, ry + 68, "退出 EasyDu", 38.0, COLOR_BLACK);
                }
                _ => {}
            }
        }
    }

    fn render_library_settings(&self, canvas: &mut Canvas, fonts: &FontSet) {
        let y = TOP_BAR_H;
        let h = 660;
        canvas.fill_rect(0, y, self.width, h, COLOR_WHITE);
        canvas.draw_text_line_bold(
            fonts,
            MENU_SIDE_MARGIN,
            y + 62,
            "设备设置",
            42.0,
            COLOR_BLACK,
        );
        let left = MENU_SIDE_MARGIN;
        let (minus_x0, minus_x1, val_x0, _, plus_x0, plus_x1) = self.settings_row_control_bounds();
        let sleep = if self.state.sleep_timeout_mins == 0 {
            "从不".to_string()
        } else {
            format!("{} 分钟", self.state.sleep_timeout_mins)
        };
        let rows = [
            ("休眠时间", sleep),
            (
                "SSH 服务",
                if self.ssh_running {
                    self.ssh_message.clone()
                } else {
                    "已关闭".to_string()
                },
            ),
            (
                "独立密码",
                if self.ssh_settings.has_password() {
                    "已设置".to_string()
                } else {
                    "未设置".to_string()
                },
            ),
            (
                "免密码登录",
                if self.ssh_settings.allow_passwordless {
                    "本次临时开启".to_string()
                } else {
                    "关闭".to_string()
                },
            ),
            ("屏保地点", self.screensaver_city.clone()),
        ];
        for (idx, (label, value)) in rows.iter().enumerate() {
            let ry = y + 104 + idx as i32 * OVERLAY_ROW_H;
            let btn_y = ry + (OVERLAY_ROW_H - OVERLAY_BTN_H) / 2;
            canvas.draw_hline(left, ry, self.width - left * 2, 1, COLOR_LIGHT_GRAY);
            canvas.draw_text_line(fonts, left, ry + 54, label, 36.0, COLOR_BLACK);
            if idx == 0 {
                for (bx, text) in [(minus_x0, "−"), (plus_x0, "+")] {
                    canvas.fill_rect(bx, btn_y, OVERLAY_BTN_W, OVERLAY_BTN_H, COLOR_SOFT_BG);
                    canvas.draw_rect_border(
                        bx,
                        btn_y,
                        OVERLAY_BTN_W,
                        OVERLAY_BTN_H,
                        2,
                        COLOR_BLACK,
                    );
                    canvas.draw_text_centered(
                        fonts,
                        bx,
                        btn_y,
                        OVERLAY_BTN_W,
                        OVERLAY_BTN_H,
                        text,
                        42.0,
                        COLOR_BLACK,
                    );
                }
                canvas.draw_text_centered(
                    fonts,
                    val_x0,
                    btn_y,
                    OVERLAY_VAL_W,
                    OVERLAY_BTN_H,
                    value,
                    33.0,
                    COLOR_DARK,
                );
            } else {
                let value_w = (plus_x0 - minus_x1 - 12).max(80);
                canvas.draw_text_centered(
                    fonts,
                    minus_x1,
                    btn_y,
                    value_w,
                    OVERLAY_BTN_H,
                    value,
                    28.0,
                    COLOR_DARK,
                );
                canvas.fill_rect(
                    plus_x0,
                    btn_y,
                    plus_x1 - plus_x0,
                    OVERLAY_BTN_H,
                    COLOR_SOFT_BG,
                );
                canvas.draw_rect_border(
                    plus_x0,
                    btn_y,
                    plus_x1 - plus_x0,
                    OVERLAY_BTN_H,
                    2,
                    COLOR_BLACK,
                );
                let action = match idx {
                    1 => {
                        if self.ssh_enabled_requested {
                            "关闭"
                        } else {
                            "开启"
                        }
                    }
                    2 => "设置",
                    3 => {
                        if self.ssh_settings.allow_passwordless {
                            "关闭"
                        } else {
                            "开启"
                        }
                    }
                    _ => "选择",
                };
                canvas.draw_text_centered(
                    fonts,
                    plus_x0,
                    btn_y,
                    plus_x1 - plus_x0,
                    OVERLAY_BTN_H,
                    action,
                    32.0,
                    COLOR_BLACK,
                );
            }
        }
    }

    fn draw_justified_line(
        canvas: &mut Canvas,
        fonts: &FontSet,
        line: &crate::reader::RenderedLine,
        margin: i32,
        body_w: i32,
        sel_range: Option<(TextPos, TextPos, usize, usize)>,
    ) {
        let boxes = line_word_boxes(line, margin, body_w, fonts);
        if let Some((sel_a, sel_b, page_idx, line_idx)) = sel_range {
            let mut span_x0: Option<i32> = None;
            let mut span_x1: i32 = 0;
            for b in &boxes {
                let pos = TextPos {
                    page_idx,
                    line_idx,
                    word_idx: b.word_idx,
                };
                if pos >= sel_a && pos <= sel_b {
                    span_x0 = Some(span_x0.map_or(b.x0, |m| m.min(b.x0)));
                    span_x1 = span_x1.max(b.x1);
                }
            }
            if let Some(x0) = span_x0 {
                let hl_h = (line.font_size.round() as i32 + 6).min(line.line_height);
                canvas.fill_rect(
                    x0 - 4,
                    line.y + 1,
                    (span_x1 - x0) + 8,
                    hl_h,
                    COLOR_WORD_HL,
                );
            }
        }
        for b in boxes {
            let word = &line.text[b.byte_start..b.byte_end];
            if line.is_heading {
                canvas.draw_text_line_bold(fonts, b.x0, line.y, word, line.font_size, COLOR_BLACK);
            } else {
                canvas.draw_text_line(fonts, b.x0, line.y, word, line.font_size, COLOR_BLACK);
            }
        }
        if line.heading_level == 1 && line.is_last_in_para {
            canvas.draw_hline(margin, line.y + line.line_height + 2, 96, 3, COLOR_DARK);
        }
    }

    pub fn render_reader_band(
        &mut self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        top_y: i32,
        reg_h: i32,
    ) {
        let y0 = top_y.clamp(0, self.height);
        let y1 = (top_y + reg_h).clamp(y0, self.height);
        if y1 <= y0 {
            return;
        }
        let margin = self.state.settings.side_margin;
        let body_w = self.width - margin * 2;
        canvas.fill_rect(0, y0, self.width, y1 - y0, COLOR_WHITE);

        if let Screen::Reader(ref s) = self.screen {
            if let ReaderMenuState::Toc { scroll_px } = s.menu_state {
                self.render_toc_panel(canvas, fonts, s, scroll_px);
                if self.state.night_mode {
                    canvas.invert_rows(y0, y1);
                }
                return;
            }
            if let Some(ref sel) = s.selection {
                let (sel_a, sel_b) = if sel.anchor <= sel.end {
                    (sel.anchor, sel.end)
                } else {
                    (sel.end, sel.anchor)
                };
                let (visible, _) = self.visible_lines_for_session(s, sel.scroll_y_px);
                let mut prev_page: Option<usize> = None;
                for vl in &visible {
                    let line_top = vl.line.y - 4;
                    let line_bot = vl.line.y + vl.line.line_height + 4;
                    let seam = prev_page.is_some_and(|pp| pp != vl.page_idx);
                    prev_page = Some(vl.page_idx);
                    if line_bot < y0 || line_top > y1 {
                        continue;
                    }
                    if seam && vl.line.y - 7 >= y0 && vl.line.y - 7 < y1 {
                        canvas.draw_hline(margin, vl.line.y - 7, body_w, 1, COLOR_LIGHT_GRAY);
                    }
                    if let Some(ref img) = vl.line.image {
                        if let Some(decoded) = s.chapter_images.get(&img.path) {
                            let ix = margin + ((body_w - decoded.width) / 2).max(0);
                            canvas.blit_y8(
                                ix,
                                vl.line.y,
                                &decoded.pixels,
                                decoded.width,
                                decoded.height,
                            );
                        }
                    } else {
                        Self::draw_justified_line(
                            canvas,
                            fonts,
                            &vl.line,
                            margin,
                            body_w,
                            Some((sel_a, sel_b, vl.page_idx, vl.line_idx)),
                        );
                    }
                }
            }
        }
        if self.state.night_mode {
            canvas.invert_rows(y0, y1);
        }
    }

    fn render_reader(&mut self, canvas: &mut Canvas, fonts: &FontSet) {
        let margin = self.state.settings.side_margin;
        let body_w = self.width - margin * 2;

        let footer_status_prefix = if self.state.show_footer_status {
            let time_str = device::format_hhmm(self.state.utc_offset_minutes);
            match self.battery_percent_cached() {
                Some(pct) => Some(format!("{time_str} · {pct}%")),
                None => Some(time_str),
            }
        } else {
            None
        };

        if let Screen::Reader(ref s) = self.screen {
            if let Some(ref card) = s.word_card {
                let hl_h =
                    (self.state.settings.font_size.round() as i32 + 6).min(card.hit.line_height);
                canvas.fill_rect(
                    card.hit.x0 - 4,
                    card.hit.line_y + 1,
                    (card.hit.x1 - card.hit.x0) + 8,
                    hl_h,
                    COLOR_WORD_HL,
                );
            }

            if let Some(ref sel) = s.selection {
                let (sel_a, sel_b) = if sel.anchor <= sel.end {
                    (sel.anchor, sel.end)
                } else {
                    (sel.end, sel.anchor)
                };
                let (visible, _) = self.visible_lines_for_session(s, sel.scroll_y_px);
                let mut prev_page: Option<usize> = None;
                for vl in &visible {
                    if let Some(pp) = prev_page {
                        if pp != vl.page_idx {
                            canvas.draw_hline(margin, vl.line.y - 7, body_w, 1, COLOR_LIGHT_GRAY);
                        }
                    }
                    prev_page = Some(vl.page_idx);
                    if let Some(ref img) = vl.line.image {
                        if let Some(decoded) = s.chapter_images.get(&img.path) {
                            let ix = margin + ((body_w - decoded.width) / 2).max(0);
                            canvas.blit_y8(
                                ix,
                                vl.line.y,
                                &decoded.pixels,
                                decoded.width,
                                decoded.height,
                            );
                        }
                    } else {
                        Self::draw_justified_line(
                            canvas,
                            fonts,
                            &vl.line,
                            margin,
                            body_w,
                            Some((sel_a, sel_b, vl.page_idx, vl.line_idx)),
                        );
                    }
                }
            } else if let Some(page) = s.pages.get(s.page_idx) {
                for line in &page.lines {
                    if let Some(ref img) = line.image {
                        if let Some(decoded) = s.chapter_images.get(&img.path) {
                            let ix = margin + ((body_w - decoded.width) / 2).max(0);
                            canvas.blit_y8(
                                ix,
                                line.y,
                                &decoded.pixels,
                                decoded.width,
                                decoded.height,
                            );
                            canvas.draw_rect_border(
                                ix,
                                line.y,
                                decoded.width,
                                decoded.height,
                                1,
                                COLOR_LIGHT_GRAY,
                            );
                        }
                    } else {
                        Self::draw_justified_line(canvas, fonts, line, margin, body_w, None);
                    }
                }
            }

            let footer_y = self.height - READER_FOOTER_H;
            canvas.draw_hline(margin, footer_y, body_w, 1, COLOR_LIGHT_GRAY);
            let progress_label = match self.state.progress_mode {
                ProgressMode::ChapterPage => {
                    format!("本章 {}/{}", s.page_idx + 1, s.pages.len().max(1))
                }
                ProgressMode::BookPage => {
                    if let Some((cur, total)) = Self::book_page_position(s) {
                        format!("全书 {cur}/{total}")
                    } else {
                        format!("本章 {}/{}", s.page_idx + 1, s.pages.len().max(1))
                    }
                }
                ProgressMode::BookPercent => {
                    let pct = if let Some((cur, total)) = Self::book_page_position(s) {
                        ((cur as f32 / total as f32) * 100.0)
                            .round()
                            .clamp(1.0, 100.0) as u8
                    } else {
                        Self::compute_percent(
                            s.chapter_idx,
                            s.book.chapter_count(),
                            s.page_idx,
                            s.pages.len(),
                        )
                    };
                    format!("{pct}%")
                }
            };
            let right_label = match footer_status_prefix {
                Some(ref prefix) => format!("{prefix}   {progress_label}"),
                None => progress_label,
            };
            let right_font_sz = 28.0;
            let right_w = fonts.measure_text(&right_label, right_font_sz).round() as i32;
            canvas.draw_text_line(
                fonts,
                self.width - margin - right_w,
                footer_y + 28,
                &right_label,
                right_font_sz,
                COLOR_DARK,
            );
            let title_font_sz = 26.0;
            let title_max_w = (body_w - right_w - 30).max(80) as f32;
            let short_title = fonts.truncate_text(&s.book.title, title_font_sz, title_max_w);
            canvas.draw_text_line(
                fonts,
                margin,
                footer_y + 29,
                &short_title,
                title_font_sz,
                COLOR_GRAY,
            );

            if s.menu_state != ReaderMenuState::Closed {
                self.render_reader_overlay(canvas, fonts, s);
            }
        }

        let card_opt = match self.screen {
            Screen::Reader(ref s) => s.word_card.clone(),
            _ => None,
        };
        if let Some(mut card) = card_opt {
            let rect = self.card_rect(&card);
            match card.mode {
                CardMode::LocalDict => self.render_local_dict_card(canvas, fonts, &rect, &mut card),
                CardMode::AiLoading => self.render_ai_loading_card(canvas, fonts, &rect, &card),
                CardMode::AiExplain => self.render_ai_explain_card(canvas, fonts, &rect, &mut card),
            }
            if let Screen::Reader(ref mut s) = self.screen {
                if let Some(ref mut live) = s.word_card {
                    live.local_scroll = card.local_scroll;
                    live.local_max_scroll = card.local_max_scroll;
                    live.ai_scroll = card.ai_scroll;
                    live.ai_max_scroll = card.ai_max_scroll;
                    live.ai_body_top = card.ai_body_top;
                    live.ai_body_h = card.ai_body_h;
                }
            }
        }

        let sel_snapshot = match self.screen {
            Screen::Reader(ref s) => s.selection.clone(),
            _ => None,
        };
        if let Some(mut sel) = sel_snapshot {
            match sel.phase {
                SelectionPhase::Dragging => {}
                SelectionPhase::ActionBar => {
                    let bar = self.action_bar_rect();
                    self.render_selection_action_bar(canvas, fonts, &bar);
                }
                SelectionPhase::Loading(kind) => {
                    let rect = self.full_card_rect();
                    let (title, sub) = match kind {
                        PassageAiKind::Translate => ("段落翻译", "正在请求 DeepSeek 翻译…"),
                        PassageAiKind::Explain => ("AI 解释", "正在结合本书语境分析…"),
                    };
                    self.draw_card_frame(canvas, fonts, &rect, title, Some(sub));
                    let div_y = rect.y + 132;
                    canvas.draw_hline(rect.x + 24, div_y, rect.w - 48, 2, COLOR_LIGHT_GRAY);
                    canvas.draw_text_centered(
                        fonts,
                        rect.x + CARD_PAD_X,
                        div_y + 40,
                        rect.w - CARD_PAD_X * 2,
                        rect.h - 320,
                        "请稍候…",
                        34.0,
                        COLOR_GRAY,
                    );
                    self.draw_card_footer(canvas, fonts, &rect, "请求中…", true);
                }
                SelectionPhase::ResultCard(kind) => {
                    let rect = self.full_card_rect();
                    self.render_passage_result_card(canvas, fonts, &rect, &mut sel, kind);
                    if let Screen::Reader(ref mut s) = self.screen {
                        if let Some(ref mut live) = s.selection {
                            live.scroll = sel.scroll;
                            live.max_scroll = sel.max_scroll;
                            live.body_top = sel.body_top;
                            live.body_h = sel.body_h;
                        }
                    }
                }
            }
        }
    }

    fn render_selection_action_bar(&self, canvas: &mut Canvas, fonts: &FontSet, bar: &CardRect) {
        canvas.fill_rect(bar.x + 5, bar.y + 5, bar.w, bar.h, COLOR_LIGHT_GRAY);
        canvas.fill_rect(bar.x, bar.y, bar.w, bar.h, COLOR_WHITE);
        canvas.draw_rect_border(bar.x, bar.y, bar.w, bar.h, 3, COLOR_BLACK);

        let btns = action_bar_buttons(bar);
        let btn_y = bar.y + (bar.h - ACTION_BAR_BTN_H) / 2;
        let labels = ["AI 解释", "翻译"];
        for (idx, (x0, x1)) in btns.iter().enumerate() {
            let w = x1 - x0;
            canvas.fill_rect(*x0, btn_y, w, ACTION_BAR_BTN_H, COLOR_WHITE);
            canvas.draw_rect_border(*x0, btn_y, w, ACTION_BAR_BTN_H, 2, COLOR_BLACK);
            canvas.draw_text_centered_bold(
                fonts,
                *x0,
                btn_y,
                w,
                ACTION_BAR_BTN_H,
                labels[idx],
                30.0,
                COLOR_BLACK,
            );
        }
    }

    fn render_passage_result_card(
        &self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        rect: &CardRect,
        sel: &mut TextSelection,
        kind: PassageAiKind,
    ) {
        let (title, cached, text_opt, err_opt, left_label) = match kind {
            PassageAiKind::Translate => (
                "段落翻译",
                sel.translate_cached,
                sel.translate_text.as_deref(),
                sel.translate_error.as_deref(),
                "AI 解释",
            ),
            PassageAiKind::Explain => (
                "AI 解释",
                sel.explain_cached,
                sel.explain_text.as_deref(),
                sel.explain_error.as_deref(),
                "查看翻译",
            ),
        };
        let subtitle = if cached {
            Some("已缓存 · 结合本书语境")
        } else {
            Some("结合本书语境")
        };
        self.draw_card_frame(canvas, fonts, rect, title, subtitle);

        let box_x = rect.x + CARD_PAD_X;
        let box_w = rect.w - CARD_PAD_X * 2 - CARD_SCROLLBAR_RESERVE;
        let box_y = rect.y + 136;

        let flat_orig = sel.selected_text.replace('\n', " ");
        let excerpt_size = 50.0;
        let excerpt_line_h = 52;
        let max_excerpt_lines = 10;
        let excerpt_lines = wrap_paragraph_lines(
            |s| fonts.measure_text(s, excerpt_size),
            &flat_orig,
            (box_w - 40) as f32,
        );
        let show_lines = excerpt_lines.len().min(max_excerpt_lines);
        let box_h = 34 + show_lines as i32 * excerpt_line_h;
        canvas.fill_rect(box_x, box_y, box_w, box_h, COLOR_SOFT_BG);
        canvas.draw_rect_border(box_x, box_y, box_w, box_h, 1, COLOR_LIGHT_GRAY);
        for (i, line) in excerpt_lines.iter().take(max_excerpt_lines).enumerate() {
            let text = if i == max_excerpt_lines - 1 && excerpt_lines.len() > max_excerpt_lines {
                fonts.truncate_text(&format!("{line}…"), excerpt_size, (box_w - 40) as f32)
            } else {
                line.clone()
            };
            canvas.draw_text_line(
                fonts,
                box_x + 20,
                box_y + 18 + i as i32 * excerpt_line_h,
                &text,
                excerpt_size,
                COLOR_BLACK,
            );
        }

        let body_top = box_y + box_h + 26;
        let body_bottom = rect.y + rect.h - CARD_FOOTER_H - 16;
        let body_h = (body_bottom - body_top).max(160);
        sel.body_top = body_top;
        sel.body_h = body_h;
        let body_w = box_w as f32;

        if let Some(err_msg) = err_opt {
            canvas.set_clip_y(body_top, body_bottom);
            let lines = wrap_paragraph_lines(|s| fonts.measure_text(s, 36.0), err_msg, body_w);
            let mut cy = body_top + 40;
            canvas.draw_text_line_bold(fonts, box_x, cy, "暂不可用", 40.0, COLOR_BLACK);
            cy += 58;
            for line in lines {
                canvas.draw_text_line(fonts, box_x, cy, &line, 36.0, COLOR_BLACK);
                cy += 52;
            }
            canvas.clear_clip_y();
            sel.max_scroll = 0;
            sel.scroll = 0;
        } else if let Some(md) = text_opt {
            let blocks = parse_ai_markdown(md, COLOR_BLACK, COLOR_BLACK);
            enum VisualRow {
                Heading(String),
                BulletLine { first: bool, spans: Vec<TextSpan> },
                TextLine(Vec<TextSpan>),
                Spacer,
            }
            let mut rows: Vec<(VisualRow, i32)> = Vec::new();
            let text_size = 40.0;
            let head_size = 44.0;

            for block in blocks {
                match block {
                    AiBlock::Heading(h) => {
                        if !rows.is_empty() {
                            rows.push((VisualRow::Spacer, 18));
                        }
                        for hl in wrap_paragraph_lines(
                            |s| fonts.measure_text_styled(s, head_size, true),
                            &h,
                            body_w,
                        ) {
                            rows.push((VisualRow::Heading(hl), 58));
                        }
                    }
                    AiBlock::Bullet(spans) => {
                        let wrapped = wrap_rich_spans(fonts, &spans, text_size, body_w - 36.0);
                        for (idx, line_spans) in wrapped.into_iter().enumerate() {
                            rows.push((
                                VisualRow::BulletLine {
                                    first: idx == 0,
                                    spans: line_spans,
                                },
                                52,
                            ));
                        }
                        rows.push((VisualRow::Spacer, 10));
                    }
                    AiBlock::Paragraph(spans) => {
                        let wrapped = wrap_rich_spans(fonts, &spans, text_size, body_w);
                        for line_spans in wrapped {
                            rows.push((VisualRow::TextLine(line_spans), 52));
                        }
                        rows.push((VisualRow::Spacer, 10));
                    }
                }
            }

            let total_h: i32 = rows.iter().map(|(_, h)| *h).sum();
            sel.max_scroll = (total_h - body_h).max(0);
            sel.scroll = sel.scroll.clamp(0, sel.max_scroll);

            let mut cy = body_top - sel.scroll;
            canvas.set_clip_y(body_top, body_bottom);
            for (row, rh) in &rows {
                if cy + *rh > body_top && cy < body_bottom {
                    match row {
                        VisualRow::Heading(h) => {
                            canvas.draw_text_line_bold(fonts, box_x, cy, h, head_size, COLOR_BLACK);
                        }
                        VisualRow::BulletLine { first, spans } => {
                            if *first {
                                canvas.draw_text_line_bold(
                                    fonts,
                                    box_x + 4,
                                    cy,
                                    "•",
                                    text_size,
                                    COLOR_BLACK,
                                );
                            }
                            canvas.draw_rich_line(fonts, box_x + 36, cy, spans, text_size);
                        }
                        VisualRow::TextLine(spans) => {
                            canvas.draw_rich_line(fonts, box_x, cy, spans, text_size);
                        }
                        VisualRow::Spacer => {}
                    }
                }
                cy += *rh;
            }
            canvas.clear_clip_y();

            self.draw_scrollbar(canvas, rect, body_top, body_bottom, sel.scroll, total_h);
        }

        self.draw_card_footer(canvas, fonts, rect, left_label, false);
    }

    fn draw_card_frame(
        &self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        rect: &CardRect,
        title: &str,
        subtitle: Option<&str>,
    ) {
        canvas.fill_rect(rect.x + 6, rect.y + 6, rect.w, rect.h, COLOR_LIGHT_GRAY);
        canvas.fill_rect(rect.x, rect.y, rect.w, rect.h, COLOR_WHITE);
        canvas.draw_rect_border(rect.x, rect.y, rect.w, rect.h, 3, COLOR_BLACK);

        let head_max_w = (rect.w - CARD_PAD_X * 2 - 90) as f32;
        let head_text = fonts.truncate_text_styled(title, 42.0, true, head_max_w);
        canvas.draw_text_line_bold(
            fonts,
            rect.x + CARD_PAD_X,
            rect.y + 30,
            &head_text,
            42.0,
            COLOR_BLACK,
        );

        canvas.draw_text_centered(
            fonts,
            rect.x + rect.w - 116,
            rect.y + 18,
            84,
            72,
            "×",
            44.0,
            COLOR_GRAY,
        );

        if let Some(sub) = subtitle {
            let sub_text = fonts.truncate_text(sub, 28.0, (rect.w - CARD_PAD_X * 2) as f32);
            canvas.draw_text_line(
                fonts,
                rect.x + CARD_PAD_X,
                rect.y + 88,
                &sub_text,
                28.0,
                COLOR_GRAY,
            );
        }
    }

    fn draw_scrollbar(
        &self,
        canvas: &mut Canvas,
        rect: &CardRect,
        track_top: i32,
        track_bottom: i32,
        scroll_y: i32,
        total_h: i32,
    ) {
        let track_h = (track_bottom - track_top).max(40);
        if total_h <= track_h {
            return;
        }
        let max_scroll = (total_h - track_h).max(1);
        let track_w = 10;
        let track_x = rect.x + rect.w - 26;

        // Track
        canvas.fill_rect(track_x, track_top, track_w, track_h, COLOR_LIGHT_GRAY);

        // Proportional thumb (guard min <= max when track_h < 56)
        let min_thumb = 56.min(track_h);
        let thumb_h = ((track_h as f32 * (track_h as f32 / total_h as f32)).round() as i32)
            .clamp(min_thumb, track_h);
        let frac = (scroll_y as f32 / max_scroll as f32).clamp(0.0, 1.0);
        let thumb_y = track_top + ((track_h - thumb_h) as f32 * frac).round() as i32;
        canvas.fill_rect(track_x - 1, thumb_y, track_w + 2, thumb_h, COLOR_DARK);
    }

    fn draw_card_footer(
        &self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        rect: &CardRect,
        left_label: &str,
        disable_left: bool,
    ) {
        let footer_y = rect.y + rect.h - CARD_FOOTER_H;
        canvas.draw_hline(rect.x + 24, footer_y, rect.w - 48, 2, COLOR_LIGHT_GRAY);
        let btn_y = footer_y + (CARD_FOOTER_H - CARD_BTN_H) / 2;
        let (left_x, _left_x1, close_x, _close_x1) = card_footer_button_bounds(rect);

        canvas.fill_rect(
            left_x,
            btn_y,
            CARD_AI_BTN_W,
            CARD_BTN_H,
            if disable_left {
                COLOR_SOFT_BG
            } else {
                COLOR_WHITE
            },
        );
        canvas.draw_rect_border(
            left_x,
            btn_y,
            CARD_AI_BTN_W,
            CARD_BTN_H,
            2,
            if disable_left {
                COLOR_LIGHT_GRAY
            } else {
                COLOR_BLACK
            },
        );
        canvas.draw_text_centered_bold(
            fonts,
            left_x,
            btn_y,
            CARD_AI_BTN_W,
            CARD_BTN_H,
            left_label,
            33.0,
            if disable_left {
                COLOR_GRAY
            } else {
                COLOR_BLACK
            },
        );

        canvas.fill_rect(close_x, btn_y, CARD_CLOSE_BTN_W, CARD_BTN_H, COLOR_WHITE);
        canvas.draw_rect_border(close_x, btn_y, CARD_CLOSE_BTN_W, CARD_BTN_H, 2, COLOR_BLACK);
        canvas.draw_text_centered(
            fonts,
            close_x,
            btn_y,
            CARD_CLOSE_BTN_W,
            CARD_BTN_H,
            "关闭",
            33.0,
            COLOR_BLACK,
        );
    }

    fn render_local_dict_card(
        &self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        rect: &CardRect,
        card: &mut WordCard,
    ) {
        let header_word = if !card.dict.query.eq_ignore_ascii_case(&card.dict.headword)
            && card.dict.relation_label.is_some()
        {
            format!("{} → {}", card.dict.query, card.dict.headword)
        } else {
            card.dict.query.clone()
        };

        let mut sub_parts = Vec::new();
        if let Some(ref ph) = card.dict.phonetic {
            sub_parts.push(ph.clone());
        }
        if let Some(ref rel) = card.dict.relation_label {
            if card.dict.root_word.is_none() {
                sub_parts.push(rel.clone());
            }
        }
        sub_parts.push(card.dict.source_name.clone());
        let subtitle = sub_parts.join("  ·  ");

        self.draw_card_frame(canvas, fonts, rect, &header_word, Some(&subtitle));
        let div_y = rect.y + 132;
        canvas.draw_hline(rect.x + 24, div_y, rect.w - 48, 2, COLOR_LIGHT_GRAY);

        let body_x = rect.x + CARD_PAD_X;
        let body_w = (rect.w - CARD_PAD_X * 2 - CARD_SCROLLBAR_RESERVE) as f32;
        let body_top = div_y + 20;
        let body_bottom = rect.y + rect.h - CARD_FOOTER_H - 16;
        let body_h = (body_bottom - body_top).max(120);

        enum DictRow {
            Text {
                text: String,
                size: f32,
                bold: bool,
                color: u8,
            },
            RootBanner {
                text: String,
            },
            Spacer,
        }

        let mut rows: Vec<(DictRow, i32)> = Vec::new();

        // 1. Current word's full Chinese definitions FIRST
        let size = 35.0;
        let step = 46;
        for raw in &card.dict.lines {
            let is_pos = is_pos_header(raw);
            let wrapped =
                wrap_paragraph_lines(|s| fonts.measure_text_styled(s, size, is_pos), raw, body_w);
            for line in wrapped {
                rows.push((
                    DictRow::Text {
                        text: line,
                        size,
                        bold: is_pos,
                        color: COLOR_BLACK,
                    },
                    step,
                ));
            }
        }

        // 2. Prominent UN-COLLAPSED, UN-TRUNCATED root word section below
        if let Some(ref rw) = card.dict.root_word {
            if !card.dict.root_lines.is_empty() {
                let pos = card
                    .dict
                    .root_pos
                    .as_deref()
                    .map(|p| format!(" ({p})"))
                    .unwrap_or_default();
                rows.push((DictRow::Spacer, 24));
                rows.push((
                    DictRow::RootBanner {
                        text: format!("原型：{rw}{pos}"),
                    },
                    68,
                ));
                rows.push((DictRow::Spacer, 12));

                let rsize = 35.0;
                let rstep = 46;
                for raw in &card.dict.root_lines {
                    let is_pos = is_pos_header(raw);
                    let wrapped = wrap_paragraph_lines(
                        |s| fonts.measure_text_styled(s, rsize, is_pos),
                        raw,
                        body_w,
                    );
                    for line in wrapped {
                        rows.push((
                            DictRow::Text {
                                text: line,
                                size: rsize,
                                bold: is_pos,
                                color: COLOR_BLACK,
                            },
                            rstep,
                        ));
                    }
                }
            }
        }

        let total_h: i32 = rows.iter().map(|(_, h)| *h).sum();
        card.local_max_scroll = (total_h - body_h).max(0);
        card.local_scroll = card.local_scroll.clamp(0, card.local_max_scroll);

        let mut cy = body_top - card.local_scroll;
        canvas.set_clip_y(body_top, body_bottom);
        for (row, rh) in &rows {
            if cy + *rh > body_top && cy < body_bottom {
                match row {
                    DictRow::Text {
                        text,
                        size,
                        bold,
                        color,
                    } => {
                        if *bold {
                            canvas.draw_text_line_bold(fonts, body_x, cy, text, *size, *color);
                        } else {
                            canvas.draw_text_line(fonts, body_x, cy, text, *size, *color);
                        }
                    }
                    DictRow::RootBanner { text } => {
                        let bw = body_w.round() as i32;
                        canvas.fill_rect(body_x, cy, bw, 60, COLOR_SOFT_BG);
                        canvas.fill_rect(body_x, cy, 8, 60, COLOR_BLACK);
                        let banner_text =
                            fonts.truncate_text_styled(text, 36.0, true, (body_w - 32.0).max(40.0));
                        canvas.draw_text_line_bold(
                            fonts,
                            body_x + 22,
                            cy + 10,
                            &banner_text,
                            36.0,
                            COLOR_BLACK,
                        );
                    }
                    DictRow::Spacer => {}
                }
            }
            cy += *rh;
        }
        canvas.clear_clip_y();

        self.draw_scrollbar(
            canvas,
            rect,
            body_top,
            body_bottom,
            card.local_scroll,
            total_h,
        );
        self.draw_card_footer(canvas, fonts, rect, "AI 解释", false);
    }

    fn render_ai_loading_card(
        &self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        rect: &CardRect,
        card: &WordCard,
    ) {
        self.draw_card_frame(
            canvas,
            fonts,
            rect,
            &card.hit.word,
            Some("正在请求 DeepSeek AI 解释…"),
        );
        let div_y = rect.y + 132;
        canvas.draw_hline(rect.x + 24, div_y, rect.w - 48, 2, COLOR_LIGHT_GRAY);
        canvas.draw_text_centered(
            fonts,
            rect.x + CARD_PAD_X,
            div_y + 40,
            rect.w - CARD_PAD_X * 2,
            rect.h - 320,
            "正在结合本书语境分析，请稍候…",
            32.0,
            COLOR_GRAY,
        );
        self.draw_card_footer(canvas, fonts, rect, "请求中…", true);
    }

    fn render_ai_explain_card(
        &self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        rect: &CardRect,
        card: &mut WordCard,
    ) {
        let subtitle = if card.ai_cached {
            Some("AI 语境解释 · 已缓存")
        } else {
            Some("AI 语境解释")
        };
        self.draw_card_frame(canvas, fonts, rect, &card.hit.word, subtitle);

        let box_x = rect.x + CARD_PAD_X;
        let box_w = rect.w - CARD_PAD_X * 2 - CARD_SCROLLBAR_RESERVE;
        let box_y = rect.y + 136;

        let mut excerpt_spans = Vec::new();
        if !card.hit.excerpt_before.is_empty() {
            excerpt_spans.push(TextSpan::plain(
                format!("… {} ", card.hit.excerpt_before),
                COLOR_BLACK,
            ));
        }
        excerpt_spans.push(TextSpan::bold(card.hit.word.clone(), COLOR_BLACK));
        if !card.hit.excerpt_after.is_empty() {
            excerpt_spans.push(TextSpan::plain(
                format!(" {} …", card.hit.excerpt_after),
                COLOR_BLACK,
            ));
        }

        let excerpt_size = 50.0;
        let excerpt_line_h = 52;
        let max_excerpt_lines = 10;
        let excerpt_lines =
            wrap_rich_spans(fonts, &excerpt_spans, excerpt_size, (box_w - 40) as f32);
        let show_excerpt_lines = excerpt_lines.len().min(max_excerpt_lines);
        let box_h = 34 + show_excerpt_lines as i32 * excerpt_line_h;
        canvas.fill_rect(box_x, box_y, box_w, box_h, COLOR_SOFT_BG);
        canvas.draw_rect_border(box_x, box_y, box_w, box_h, 1, COLOR_LIGHT_GRAY);
        for (i, line_spans) in excerpt_lines.iter().take(max_excerpt_lines).enumerate() {
            canvas.draw_rich_line(
                fonts,
                box_x + 20,
                box_y + 18 + i as i32 * excerpt_line_h,
                line_spans,
                excerpt_size,
            );
        }

        let body_top = box_y + box_h + 26;
        let body_bottom = rect.y + rect.h - CARD_FOOTER_H - 16;
        let body_h = (body_bottom - body_top).max(160);
        card.ai_body_top = body_top;
        card.ai_body_h = body_h;
        let body_w = box_w as f32;

        if let Some(ref err_msg) = card.ai_error {
            canvas.set_clip_y(body_top, body_bottom);
            let lines = wrap_paragraph_lines(|s| fonts.measure_text(s, 36.0), err_msg, body_w);
            let mut cy = body_top + 40;
            canvas.draw_text_line_bold(fonts, box_x, cy, "AI 解释暂不可用", 40.0, COLOR_BLACK);
            cy += 58;
            for line in lines {
                canvas.draw_text_line(fonts, box_x, cy, &line, 36.0, COLOR_BLACK);
                cy += 52;
            }
            canvas.clear_clip_y();
            card.ai_max_scroll = 0;
            card.ai_scroll = 0;
        } else if let Some(ref md) = card.ai_text {
            let blocks = parse_ai_markdown(md, COLOR_BLACK, COLOR_BLACK);
            enum VisualRow {
                Heading(String),
                BulletLine { first: bool, spans: Vec<TextSpan> },
                TextLine(Vec<TextSpan>),
                Spacer,
            }
            let mut rows: Vec<(VisualRow, i32)> = Vec::new();
            let text_size = 35.0;
            let head_size = 39.0;

            for block in blocks {
                match block {
                    AiBlock::Heading(h) => {
                        if !rows.is_empty() {
                            rows.push((VisualRow::Spacer, 18));
                        }
                        for hl in wrap_paragraph_lines(
                            |s| fonts.measure_text_styled(s, head_size, true),
                            &h,
                            body_w,
                        ) {
                            rows.push((VisualRow::Heading(hl), 52));
                        }
                    }
                    AiBlock::Bullet(spans) => {
                        let wrapped = wrap_rich_spans(fonts, &spans, text_size, body_w - 34.0);
                        for (idx, line_spans) in wrapped.into_iter().enumerate() {
                            rows.push((
                                VisualRow::BulletLine {
                                    first: idx == 0,
                                    spans: line_spans,
                                },
                                46,
                            ));
                        }
                        rows.push((VisualRow::Spacer, 10));
                    }
                    AiBlock::Paragraph(spans) => {
                        let wrapped = wrap_rich_spans(fonts, &spans, text_size, body_w);
                        for line_spans in wrapped {
                            rows.push((VisualRow::TextLine(line_spans), 46));
                        }
                        rows.push((VisualRow::Spacer, 10));
                    }
                }
            }

            let total_h: i32 = rows.iter().map(|(_, h)| *h).sum();
            card.ai_max_scroll = (total_h - body_h).max(0);
            card.ai_scroll = card.ai_scroll.clamp(0, card.ai_max_scroll);

            let mut cy = body_top - card.ai_scroll;
            canvas.set_clip_y(body_top, body_bottom);
            for (row, rh) in &rows {
                if cy + *rh > body_top && cy < body_bottom {
                    match row {
                        VisualRow::Heading(h) => {
                            canvas.draw_text_line_bold(fonts, box_x, cy, h, head_size, COLOR_BLACK);
                        }
                        VisualRow::BulletLine { first, spans } => {
                            if *first {
                                canvas.draw_text_line_bold(
                                    fonts,
                                    box_x + 4,
                                    cy,
                                    "•",
                                    text_size,
                                    COLOR_BLACK,
                                );
                            }
                            canvas.draw_rich_line(fonts, box_x + 34, cy, spans, text_size);
                        }
                        VisualRow::TextLine(spans) => {
                            canvas.draw_rich_line(fonts, box_x, cy, spans, text_size);
                        }
                        VisualRow::Spacer => {}
                    }
                }
                cy += *rh;
            }
            canvas.clear_clip_y();

            self.draw_scrollbar(canvas, rect, body_top, body_bottom, card.ai_scroll, total_h);
        }

        self.draw_card_footer(canvas, fonts, rect, "返回词条", false);
    }

    fn render_reader_overlay(&self, canvas: &mut Canvas, fonts: &FontSet, s: &ReaderSession) {
        canvas.fill_rect(0, 0, self.width, TOP_BAR_H, COLOR_WHITE);
        let btn_y = (TOP_BAR_H - MENU_BTN_H) / 2;
        let ((back_x0, back_x1), (toc_x0, _toc_x1)) = self.top_bar_button_bounds();

        let back_label = self.reader_back_label();
        let back_w = back_x1 - back_x0;
        canvas.draw_rect_border(back_x0, btn_y, back_w, MENU_BTN_H, 3, COLOR_BLACK);
        canvas.draw_text_centered(
            fonts,
            back_x0,
            btn_y,
            back_w,
            MENU_BTN_H,
            back_label,
            30.0,
            COLOR_BLACK,
        );

        let toc_active = matches!(s.menu_state, ReaderMenuState::Toc { .. });
        if toc_active {
            canvas.fill_rect(toc_x0, btn_y, MENU_TAB_W, MENU_BTN_H, COLOR_BLACK);
            canvas.draw_text_centered(
                fonts,
                toc_x0,
                btn_y,
                MENU_TAB_W,
                MENU_BTN_H,
                "目录",
                30.0,
                COLOR_WHITE,
            );
        } else {
            canvas.draw_rect_border(toc_x0, btn_y, MENU_TAB_W, MENU_BTN_H, 3, COLOR_BLACK);
            canvas.draw_text_centered(
                fonts,
                toc_x0,
                btn_y,
                MENU_TAB_W,
                MENU_BTN_H,
                "目录",
                30.0,
                COLOR_BLACK,
            );
        }

        let time_str = device::format_hhmm(self.state.utc_offset_minutes);
        let time_x = back_x1 + 16;
        let time_right = if s.jump_back.is_some() {
            let (jump_x0, jump_x1) = self.reader_jump_back_bounds();
            let jw = jump_x1 - jump_x0;
            canvas.fill_rect(jump_x0, btn_y, jw, MENU_BTN_H, COLOR_SOFT_BG);
            canvas.draw_rect_border(jump_x0, btn_y, jw, MENU_BTN_H, 2, COLOR_BLACK);
            canvas.draw_text_centered(
                fonts,
                jump_x0,
                btn_y,
                jw,
                MENU_BTN_H,
                "‹ 返回原位",
                28.0,
                COLOR_BLACK,
            );
            jump_x0
        } else {
            toc_x0
        };
        let time_w = (time_right - 16 - time_x).max(80);
        canvas.draw_text_centered_bold(
            fonts,
            time_x,
            btn_y,
            time_w,
            MENU_BTN_H,
            &time_str,
            38.0,
            COLOR_BLACK,
        );
        canvas.draw_hline(0, TOP_BAR_H - 3, self.width, 3, COLOR_BLACK);

        match s.menu_state {
            ReaderMenuState::Closed => {}
            ReaderMenuState::TopBar => self.render_reader_quick_menu(canvas, fonts),
            ReaderMenuState::Settings => self.render_reader_settings(canvas, fonts),
            ReaderMenuState::DisplaySettings => self.render_display_settings(canvas, fonts),
            ReaderMenuState::Toc { scroll_px } => {
                self.render_toc_panel(canvas, fonts, s, scroll_px)
            }
            ReaderMenuState::CityPicker { province_idx, city_idx, page } => {
                self.render_city_picker(canvas, fonts, province_idx, city_idx, page)
            }
        }
    }

    fn render_reader_quick_menu(&self, canvas: &mut Canvas, fonts: &FontSet) {
        self.render_dropdown_shell(canvas, 7);
        for row in 0..7 {
            let ry = quick_menu_row_y(row);
            match row {
                QUICK_MENU_WIFI_ROW => self.render_wifi_row(canvas, fonts, ry),
                QUICK_MENU_NIGHT_ROW => self.render_night_row(canvas, fonts, ry),
                QUICK_MENU_BRIGHTNESS_ROW => self.render_brightness_row(canvas, fonts, ry),
                3 => self.render_menu_link_row(canvas, fonts, ry, "字号与版式", Some("A")),
                4 => self.render_menu_link_row(canvas, fonts, ry, "目录", None),
                5 => self.render_menu_link_row(canvas, fonts, ry, "设置", None),
                6 => {
                    canvas.draw_text_line(fonts, MENU_SIDE_MARGIN, ry + 68, "退出 EasyDu", 38.0, COLOR_BLACK);
                }
                _ => {}
            }
        }
    }

    fn city_picker_cell_rect(&self, idx_on_page: usize) -> CardRect {
        let grid_top = TOP_BAR_H + CITY_PICKER_HEADER_H + 14;
        let inner_w = self.width - MENU_SIDE_MARGIN * 2;
        let cell_w =
            (inner_w - CITY_PICKER_GAP * (CITY_PICKER_COLS as i32 - 1)) / CITY_PICKER_COLS as i32;
        let col = (idx_on_page % CITY_PICKER_COLS) as i32;
        let row = (idx_on_page / CITY_PICKER_COLS) as i32;
        CardRect {
            x: MENU_SIDE_MARGIN + col * (cell_w + CITY_PICKER_GAP),
            y: grid_top + row * (CITY_PICKER_BTN_H + CITY_PICKER_GAP),
            w: cell_w,
            h: CITY_PICKER_BTN_H,
        }
    }

    fn handle_city_picker_tap(
        &mut self,
        x: i32,
        y: i32,
        province_idx: Option<usize>,
        city_idx: Option<usize>,
        page: usize,
    ) -> UpdateResult {
        use crate::screensaver::cities::PROVINCES;

        let panel_bottom = TOP_BAR_H + CITY_PICKER_H;
        if y >= panel_bottom {
            if let Screen::Reader(ref mut s) = self.screen {
                s.menu_state = ReaderMenuState::Settings;
            }
            return UpdateResult::Redraw { flashing: false };
        }

        let header_bottom = TOP_BAR_H + CITY_PICKER_HEADER_H;
        if y < header_bottom {
            let back_set_x0 = self.width - MENU_SIDE_MARGIN - 280;
            if x >= back_set_x0 {
                if let Screen::Reader(ref mut s) = self.screen {
                    s.menu_state = ReaderMenuState::Settings;
                }
                return UpdateResult::Redraw { flashing: false };
            }
            if province_idx.is_some() && x <= MENU_SIDE_MARGIN + 280 {
                let (next_p, next_c) = match (province_idx, city_idx) {
                    (Some(p), Some(_)) if PROVINCES.get(p).is_some_and(|pr| pr.cities.len() > 1) => {
                        (Some(p), None)
                    }
                    _ => (None, None),
                };
                if let Screen::Reader(ref mut s) = self.screen {
                    s.menu_state = ReaderMenuState::CityPicker {
                        province_idx: next_p,
                        city_idx: next_c,
                        page: 0,
                    };
                }
                return UpdateResult::Redraw { flashing: false };
            }
            return UpdateResult::None;
        }

        let total = match (province_idx, city_idx) {
            (None, _) => PROVINCES.len(),
            (Some(p), None) => PROVINCES.get(p).map(|pr| pr.cities.len()).unwrap_or(0),
            (Some(p), Some(c)) => PROVINCES
                .get(p)
                .and_then(|pr| pr.cities.get(c))
                .map(|ct| ct.counties.len())
                .unwrap_or(0),
        };
        let total_pages = (total + CITY_PICKER_PER_PAGE - 1) / CITY_PICKER_PER_PAGE;
        let cur_page = page.min(total_pages.saturating_sub(1));

        let footer_top = panel_bottom - CITY_PICKER_FOOTER_H;
        if y >= footer_top {
            if total_pages <= 1 {
                return UpdateResult::None;
            }
            let prev_x1 = MENU_SIDE_MARGIN + 200;
            let next_x0 = self.width - MENU_SIDE_MARGIN - 200;
            if x <= prev_x1 && cur_page > 0 {
                if let Screen::Reader(ref mut s) = self.screen {
                    s.menu_state = ReaderMenuState::CityPicker {
                        province_idx,
                        city_idx,
                        page: cur_page - 1,
                    };
                }
                return UpdateResult::Redraw { flashing: false };
            }
            if x >= next_x0 && cur_page + 1 < total_pages {
                if let Screen::Reader(ref mut s) = self.screen {
                    s.menu_state = ReaderMenuState::CityPicker {
                        province_idx,
                        city_idx,
                        page: cur_page + 1,
                    };
                }
                return UpdateResult::Redraw { flashing: false };
            }
            return UpdateResult::None;
        }

        let start = cur_page * CITY_PICKER_PER_PAGE;
        let end = (start + CITY_PICKER_PER_PAGE).min(total);
        for local_idx in 0..(end - start) {
            let rect = self.city_picker_cell_rect(local_idx);
            if rect.contains(x, y) {
                let abs_idx = start + local_idx;
                match (province_idx, city_idx) {
                    (None, _) => {
                        if let Some(pr) = PROVINCES.get(abs_idx) {
                            let next_c = if pr.cities.len() == 1 { Some(0) } else { None };
                            if let Screen::Reader(ref mut s) = self.screen {
                                s.menu_state = ReaderMenuState::CityPicker {
                                    province_idx: Some(abs_idx),
                                    city_idx: next_c,
                                    page: 0,
                                };
                            }
                            return UpdateResult::Redraw { flashing: false };
                        }
                    }
                    (Some(p), None) => {
                        if let Some(city) = PROVINCES.get(p).and_then(|pr| pr.cities.get(abs_idx)) {
                            if city.counties.len() == 1 {
                                let k = &city.counties[0];
                                self.screensaver_city = k.name.to_string();
                                self.screensaver_lat = k.lat;
                                self.screensaver_lon = k.lon;
                                self.pending_screensaver_city =
                                    Some((k.name.to_string(), k.lat, k.lon));
                                if let Screen::Reader(ref mut s) = self.screen {
                                    s.menu_state = ReaderMenuState::Settings;
                                }
                                return UpdateResult::SetScreensaverCity;
                            }
                            if let Screen::Reader(ref mut s) = self.screen {
                                s.menu_state = ReaderMenuState::CityPicker {
                                    province_idx: Some(p),
                                    city_idx: Some(abs_idx),
                                    page: 0,
                                };
                            }
                            return UpdateResult::Redraw { flashing: false };
                        }
                    }
                    (Some(p), Some(c)) => {
                        if let Some(county) = PROVINCES
                            .get(p)
                            .and_then(|pr| pr.cities.get(c))
                            .and_then(|ct| ct.counties.get(abs_idx))
                        {
                            self.screensaver_city = county.name.to_string();
                            self.screensaver_lat = county.lat;
                            self.screensaver_lon = county.lon;
                            self.pending_screensaver_city =
                                Some((county.name.to_string(), county.lat, county.lon));
                            if let Screen::Reader(ref mut s) = self.screen {
                                s.menu_state = ReaderMenuState::Settings;
                            }
                            return UpdateResult::SetScreensaverCity;
                        }
                    }
                }
                break;
            }
        }
        UpdateResult::None
    }

    fn render_city_picker(
        &self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        province_idx: Option<usize>,
        city_idx: Option<usize>,
        page: usize,
    ) {
        use crate::screensaver::cities::{find_location_path_near, PROVINCES};

        let panel_y = TOP_BAR_H;
        canvas.fill_rect(0, panel_y, self.width, CITY_PICKER_H, COLOR_WHITE);
        canvas.draw_hline(0, panel_y + CITY_PICKER_H - 4, self.width, 4, COLOR_BLACK);

        // Header bar
        let back_set_label = match self.screen {
            Screen::Reader(_) => "‹ 设置",
            Screen::Library { .. } => match self.library_menu {
                LibraryMenuState::CityPicker { return_to_settings: true, .. } => "‹ 设备设置",
                _ => "‹ 菜单",
            },
        };
        let back_set_w = back_button_width(back_set_label);
        let back_set_x = self.width - MENU_SIDE_MARGIN - back_set_w;

        let header_btn_y = panel_y + (CITY_PICKER_HEADER_H - 58) / 2;
        match (province_idx, city_idx) {
            (None, _) => {
                canvas.draw_text_line_bold(
                    fonts,
                    MENU_SIDE_MARGIN,
                    panel_y + 26,
                    "选择省份",
                    34.0,
                    COLOR_BLACK,
                );
            }
            (Some(p), None) => {
                let back_w = back_button_width("‹ 选择省份");
                canvas.fill_rect(MENU_SIDE_MARGIN, header_btn_y, back_w, 58, COLOR_SOFT_BG);
                canvas.draw_rect_border(MENU_SIDE_MARGIN, header_btn_y, back_w, 58, 2, COLOR_BLACK);
                canvas.draw_text_centered(
                    fonts,
                    MENU_SIDE_MARGIN,
                    header_btn_y,
                    back_w,
                    58,
                    "‹ 选择省份",
                    28.0,
                    COLOR_BLACK,
                );
                let pname = PROVINCES.get(p).map(|pr| pr.name).unwrap_or("");
                let title_x = MENU_SIDE_MARGIN + back_w + 28;
                let max_title_w = (back_set_x - title_x - 16).max(60) as f32;
                let title = fonts.truncate_text(pname, 34.0, max_title_w);
                canvas.draw_text_line_bold(fonts, title_x, panel_y + 26, &title, 34.0, COLOR_BLACK);
            }
            (Some(p), Some(c)) => {
                let single_city = PROVINCES.get(p).is_some_and(|pr| pr.cities.len() == 1);
                let back_label = if single_city { "‹ 选择省份" } else { "‹ 选择城市" };
                let back_w = back_button_width(back_label);
                canvas.fill_rect(MENU_SIDE_MARGIN, header_btn_y, back_w, 58, COLOR_SOFT_BG);
                canvas.draw_rect_border(MENU_SIDE_MARGIN, header_btn_y, back_w, 58, 2, COLOR_BLACK);
                canvas.draw_text_centered(
                    fonts,
                    MENU_SIDE_MARGIN,
                    header_btn_y,
                    back_w,
                    58,
                    back_label,
                    28.0,
                    COLOR_BLACK,
                );
                let pname = PROVINCES.get(p).map(|pr| pr.name).unwrap_or("");
                let cname = PROVINCES
                    .get(p)
                    .and_then(|pr| pr.cities.get(c))
                    .map(|ct| ct.name)
                    .unwrap_or("");
                let raw_title = if pname == cname || cname.is_empty() {
                    pname.to_string()
                } else {
                    format!("{pname} · {cname}")
                };
                let title_x = MENU_SIDE_MARGIN + back_w + 28;
                let max_title_w = (back_set_x - title_x - 16).max(60) as f32;
                let title = fonts.truncate_text(&raw_title, 34.0, max_title_w);
                canvas.draw_text_line_bold(fonts, title_x, panel_y + 26, &title, 34.0, COLOR_BLACK);
            }
        }
        canvas.fill_rect(back_set_x, header_btn_y, back_set_w, 58, COLOR_SOFT_BG);
        canvas.draw_rect_border(back_set_x, header_btn_y, back_set_w, 58, 2, COLOR_BLACK);
        canvas.draw_text_centered(
            fonts,
            back_set_x,
            header_btn_y,
            back_set_w,
            58,
            back_set_label,
            28.0,
            COLOR_BLACK,
        );
        canvas.draw_hline(
            MENU_SIDE_MARGIN,
            panel_y + CITY_PICKER_HEADER_H,
            self.width - MENU_SIDE_MARGIN * 2,
            1,
            COLOR_LIGHT_GRAY,
        );

        let cur_path =
            find_location_path_near(&self.screensaver_city, self.screensaver_lat, self.screensaver_lon);
        let total = match (province_idx, city_idx) {
            (None, _) => PROVINCES.len(),
            (Some(p), None) => PROVINCES.get(p).map(|pr| pr.cities.len()).unwrap_or(0),
            (Some(p), Some(c)) => PROVINCES
                .get(p)
                .and_then(|pr| pr.cities.get(c))
                .map(|ct| ct.counties.len())
                .unwrap_or(0),
        };
        let total_pages = (total + CITY_PICKER_PER_PAGE - 1) / CITY_PICKER_PER_PAGE;
        let cur_page = page.min(total_pages.saturating_sub(1));
        let start = cur_page * CITY_PICKER_PER_PAGE;
        let end = (start + CITY_PICKER_PER_PAGE).min(total);

        for local_idx in 0..(end - start) {
            let abs_idx = start + local_idx;
            let rect = self.city_picker_cell_rect(local_idx);
            let (raw_label, selected) = match (province_idx, city_idx) {
                (None, _) => (
                    PROVINCES[abs_idx].name,
                    cur_path.map(|(pi, _)| pi) == Some(abs_idx),
                ),
                (Some(p), None) => (
                    PROVINCES[p].cities[abs_idx].name,
                    cur_path == Some((p, abs_idx)),
                ),
                (Some(p), Some(c)) => {
                    let k = &PROVINCES[p].cities[c].counties[abs_idx];
                    (k.name, k.name == self.screensaver_city)
                }
            };
            let label = fonts.truncate_text(raw_label, 30.0, (rect.w - 20).max(40) as f32);
            if selected {
                canvas.fill_rect(rect.x, rect.y, rect.w, rect.h, COLOR_BLACK);
                canvas.draw_text_centered_bold(
                    fonts,
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    &label,
                    30.0,
                    COLOR_WHITE,
                );
            } else {
                canvas.fill_rect(rect.x, rect.y, rect.w, rect.h, COLOR_SOFT_BG);
                canvas.draw_rect_border(rect.x, rect.y, rect.w, rect.h, 2, COLOR_BLACK);
                canvas.draw_text_centered(
                    fonts,
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    &label,
                    30.0,
                    COLOR_BLACK,
                );
            }
        }

        // Footer pagination bar
        let footer_top = panel_y + CITY_PICKER_H - CITY_PICKER_FOOTER_H;
        canvas.draw_hline(
            MENU_SIDE_MARGIN,
            footer_top,
            self.width - MENU_SIDE_MARGIN * 2,
            1,
            COLOR_LIGHT_GRAY,
        );
        let p_btn_w = 170;
        let p_btn_h = 58;
        let p_btn_y = footer_top + (CITY_PICKER_FOOTER_H - p_btn_h) / 2;

        if cur_page > 0 {
            canvas.fill_rect(MENU_SIDE_MARGIN, p_btn_y, p_btn_w, p_btn_h, COLOR_SOFT_BG);
            canvas.draw_rect_border(MENU_SIDE_MARGIN, p_btn_y, p_btn_w, p_btn_h, 2, COLOR_BLACK);
            canvas.draw_text_centered(
                fonts,
                MENU_SIDE_MARGIN,
                p_btn_y,
                p_btn_w,
                p_btn_h,
                "上一页",
                28.0,
                COLOR_BLACK,
            );
        } else {
            canvas.draw_rect_border(
                MENU_SIDE_MARGIN,
                p_btn_y,
                p_btn_w,
                p_btn_h,
                1,
                COLOR_LIGHT_GRAY,
            );
            canvas.draw_text_centered(
                fonts,
                MENU_SIDE_MARGIN,
                p_btn_y,
                p_btn_w,
                p_btn_h,
                "上一页",
                28.0,
                COLOR_LIGHT_GRAY,
            );
        }

        let page_txt = format!("第 {} / {} 页", cur_page + 1, total_pages.max(1));
        canvas.draw_text_centered(
            fonts,
            MENU_SIDE_MARGIN + p_btn_w,
            p_btn_y,
            self.width - (MENU_SIDE_MARGIN + p_btn_w) * 2,
            p_btn_h,
            &page_txt,
            28.0,
            COLOR_GRAY,
        );

        let next_x = self.width - MENU_SIDE_MARGIN - p_btn_w;
        if cur_page + 1 < total_pages {
            canvas.fill_rect(next_x, p_btn_y, p_btn_w, p_btn_h, COLOR_SOFT_BG);
            canvas.draw_rect_border(next_x, p_btn_y, p_btn_w, p_btn_h, 2, COLOR_BLACK);
            canvas.draw_text_centered(
                fonts,
                next_x,
                p_btn_y,
                p_btn_w,
                p_btn_h,
                "下一页",
                28.0,
                COLOR_BLACK,
            );
        } else {
            canvas.draw_rect_border(next_x, p_btn_y, p_btn_w, p_btn_h, 1, COLOR_LIGHT_GRAY);
            canvas.draw_text_centered(
                fonts,
                next_x,
                p_btn_y,
                p_btn_w,
                p_btn_h,
                "下一页",
                28.0,
                COLOR_LIGHT_GRAY,
            );
        }
    }

    fn render_reader_settings(&self, canvas: &mut Canvas, fonts: &FontSet) {
        let y = TOP_BAR_H;
        canvas.fill_rect(0, y, self.width, 560 + 2 * OVERLAY_ROW_H, COLOR_WHITE);
        canvas.draw_text_line_bold(
            fonts,
            MENU_SIDE_MARGIN,
            y + 62,
            "阅读设置",
            42.0,
            COLOR_BLACK,
        );
        let (minus_x0, _, val_x0, _, plus_x0, _) = self.settings_row_control_bounds();
        let rows = [
            ("亮度与夜间模式", "打开 ›".to_string()),
            (
                "字号",
                format!("{}", self.state.settings.font_size.round() as i32),
            ),
            ("行距", format!("{:.2}", self.state.settings.line_height)),
            ("页边距", format!("{}", self.state.settings.side_margin)),
            (
                "翻页键对调",
                if self.state.swap_page_keys {
                    "开启".to_string()
                } else {
                    "关闭".to_string()
                },
            ),
            (
                "底栏时间电量",
                if self.state.show_footer_status {
                    "开启".to_string()
                } else {
                    "关闭".to_string()
                },
            ),
        ];
        for (idx, (label, value)) in rows.iter().enumerate() {
            let ry = y + 104 + idx as i32 * OVERLAY_ROW_H;
            let btn_y = ry + (OVERLAY_ROW_H - OVERLAY_BTN_H) / 2;
            canvas.draw_hline(
                MENU_SIDE_MARGIN,
                ry,
                self.width - MENU_SIDE_MARGIN * 2,
                1,
                COLOR_LIGHT_GRAY,
            );
            canvas.draw_text_line(fonts, MENU_SIDE_MARGIN, ry + 54, label, 36.0, COLOR_BLACK);
            if idx == 0 {
                canvas.draw_text_centered(
                    fonts,
                    self.width - MENU_SIDE_MARGIN - 210,
                    btn_y,
                    210,
                    OVERLAY_BTN_H,
                    value,
                    32.0,
                    COLOR_DARK,
                );
            } else if idx == 4 || idx == 5 {
                let on = if idx == 4 {
                    self.state.swap_page_keys
                } else {
                    self.state.show_footer_status
                };
                let bw = 180;
                let bx = self.width - MENU_SIDE_MARGIN - bw;
                let bg = if on { COLOR_BLACK } else { COLOR_SOFT_BG };
                let fg = if on { COLOR_WHITE } else { COLOR_BLACK };
                canvas.fill_rect(bx, btn_y, bw, OVERLAY_BTN_H, bg);
                canvas.draw_rect_border(bx, btn_y, bw, OVERLAY_BTN_H, 2, COLOR_BLACK);
                canvas.draw_text_centered(fonts, bx, btn_y, bw, OVERLAY_BTN_H, value, 32.0, fg);
            } else {
                for (bx, label) in [(minus_x0, "−"), (plus_x0, "+")] {
                    canvas.fill_rect(bx, btn_y, OVERLAY_BTN_W, OVERLAY_BTN_H, COLOR_SOFT_BG);
                    canvas.draw_rect_border(
                        bx,
                        btn_y,
                        OVERLAY_BTN_W,
                        OVERLAY_BTN_H,
                        2,
                        COLOR_BLACK,
                    );
                    canvas.draw_text_centered(
                        fonts,
                        bx,
                        btn_y,
                        OVERLAY_BTN_W,
                        OVERLAY_BTN_H,
                        label,
                        42.0,
                        COLOR_BLACK,
                    );
                }
                canvas.draw_text_centered(
                    fonts,
                    val_x0,
                    btn_y,
                    OVERLAY_VAL_W,
                    OVERLAY_BTN_H,
                    value,
                    33.0,
                    COLOR_DARK,
                );
            }
        }
    }

    fn render_display_settings(&self, canvas: &mut Canvas, fonts: &FontSet) {
        let y = TOP_BAR_H;
        let h = 640;
        canvas.fill_rect(0, y, self.width, h, COLOR_WHITE);
        canvas.draw_text_line_bold(
            fonts,
            MENU_SIDE_MARGIN,
            y + 60,
            "亮度与夜间模式",
            42.0,
            COLOR_BLACK,
        );
        let (bar_x0, bar_x1) = self.brightness_bar_bounds();
        let (minus_x0, _minus_x1) = (BRIGHTNESS_MINUS_X, BRIGHTNESS_MINUS_X + OVERLAY_BTN_W);
        let plus_x0 = self.width - MENU_SIDE_MARGIN - OVERLAY_BTN_W;
        let value_y = y + 132;
        let btn_y = value_y - 18;
        canvas.draw_text_line(
            fonts,
            MENU_SIDE_MARGIN,
            value_y + 34,
            "屏幕亮度",
            36.0,
            COLOR_BLACK,
        );
        let step = self.active_brightness_step();
        canvas.draw_text_line(
            fonts,
            self.width - MENU_SIDE_MARGIN - 150,
            brightness_step_label_y(btn_y),
            &format!("{step}/{BRIGHTNESS_STEPS} 格"),
            32.0,
            COLOR_DARK,
        );
        for (bx, label) in [(minus_x0, "−"), (plus_x0, "+")] {
            canvas.fill_rect(bx, btn_y, OVERLAY_BTN_W, OVERLAY_BTN_H, COLOR_SOFT_BG);
            canvas.draw_rect_border(bx, btn_y, OVERLAY_BTN_W, OVERLAY_BTN_H, 2, COLOR_BLACK);
            canvas.draw_text_centered(
                fonts,
                bx,
                btn_y,
                OVERLAY_BTN_W,
                OVERLAY_BTN_H,
                label,
                42.0,
                COLOR_BLACK,
            );
        }
        let bar_y = btn_y + 20;
        let bar_w = (bar_x1 - bar_x0).max(60);
        render_brightness_bar(canvas, bar_x0, bar_y, bar_w, BRIGHTNESS_BAR_H, step, 2);
        let toggle_y = y + 290;
        canvas.draw_hline(
            MENU_SIDE_MARGIN,
            toggle_y - 18,
            self.width - MENU_SIDE_MARGIN * 2,
            1,
            COLOR_LIGHT_GRAY,
        );
        canvas.draw_text_line(
            fonts,
            MENU_SIDE_MARGIN,
            toggle_y + 28,
            "夜间模式",
            38.0,
            COLOR_BLACK,
        );
        let toggle_x = self.width - MENU_SIDE_MARGIN - DISPLAY_NIGHT_TOGGLE_W;
        canvas.fill_rect(toggle_x, toggle_y - 20, DISPLAY_NIGHT_TOGGLE_W, 76, COLOR_SOFT_BG);
        canvas.draw_rect_border(toggle_x, toggle_y - 20, DISPLAY_NIGHT_TOGGLE_W, 76, 2, COLOR_BLACK);
        canvas.draw_text_centered(
            fonts,
            toggle_x,
            toggle_y - 20,
            DISPLAY_NIGHT_TOGGLE_W,
            76,
            if self.state.night_mode {
                "● 开启"
            } else {
                "○ 关闭"
            },
            34.0,
            COLOR_BLACK,
        );
        if self.state.night_mode {
            let night_label_y = y + 408;
            canvas.draw_text_line(
                fonts,
                MENU_SIDE_MARGIN,
                night_label_y,
                "夜间亮度",
                36.0,
                COLOR_BLACK,
            );
            let night_step = brightness_step(self.state.night_brightness);
            canvas.draw_text_line(
                fonts,
                self.width - MENU_SIDE_MARGIN - 150,
                brightness_step_label_y(y + 414),
                &format!("{night_step}/{BRIGHTNESS_STEPS} 格"),
                32.0,
                COLOR_DARK,
            );
            let night_btn_y = y + 414;
            for (bx, label) in [(minus_x0, "−"), (plus_x0, "+")] {
                canvas.fill_rect(bx, night_btn_y, OVERLAY_BTN_W, OVERLAY_BTN_H, COLOR_SOFT_BG);
                canvas.draw_rect_border(
                    bx,
                    night_btn_y,
                    OVERLAY_BTN_W,
                    OVERLAY_BTN_H,
                    2,
                    COLOR_BLACK,
                );
                canvas.draw_text_centered(
                    fonts,
                    bx,
                    night_btn_y,
                    OVERLAY_BTN_W,
                    OVERLAY_BTN_H,
                    label,
                    42.0,
                    COLOR_BLACK,
                );
            }
            let night_bar_y = y + 436;
            render_brightness_bar(
                canvas,
                bar_x0,
                night_bar_y,
                bar_w,
                BRIGHTNESS_BAR_H,
                night_step,
                2,
            );
        }
        canvas.draw_text_centered(
            fonts,
            self.width / 2 - 160,
            y + 540,
            320,
            70,
            "完成",
            36.0,
            COLOR_DARK,
        );
    }

    fn render_toc_panel(
        &self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        s: &ReaderSession,
        scroll_px: i32,
    ) {
        let panel_y = TOP_BAR_H;
        let panel_h = self.toc_panel_height();
        let panel_bottom = panel_y + panel_h;
        canvas.fill_rect(0, panel_y, self.width, panel_h, COLOR_WHITE);

        let visible = Self::toc_visible_indices(&s.book.toc, &s.toc_expanded);
        let total = visible.len();
        let list_start = panel_y + 12;
        let list_bottom = panel_bottom - 12;
        let viewport_h = (list_bottom - list_start).max(TOC_ROW_H);
        let max_px = self.toc_max_scroll_px(total);
        let scroll_px = scroll_px.clamp(0, max_px);
        let active_idx = Self::active_toc_index(s);

        let right_edge =
            self.width - MENU_SIDE_MARGIN - if max_px > 0 { TOC_SCROLLBAR_W } else { 0 };
        let has_tree = s
            .book
            .toc
            .iter()
            .enumerate()
            .any(|(i, _)| Self::toc_has_children(&s.book.toc, i));

        let first_row = (scroll_px / TOC_ROW_H).max(0) as usize;
        let last_row = (((scroll_px + viewport_h) / TOC_ROW_H) as usize + 1).min(total);

        canvas.set_clip_y(list_start, list_bottom);
        for (vis_idx, &toc_idx) in visible[first_row..last_row].iter().enumerate() {
            let abs_idx = first_row + vis_idx;
            let item = &s.book.toc[toc_idx];
            let ry = list_start + (abs_idx as i32) * TOC_ROW_H - scroll_px;
            let is_active = toc_idx == active_idx;
            if is_active {
                let hl_x = MENU_SIDE_MARGIN - 12;
                canvas.fill_rect(hl_x, ry + 4, 8, TOC_ROW_H - 8, COLOR_BLACK);
            }

            let indent = (item.level.min(3) as i32) * TOC_INDENT_STEP;
            let tri_x0 = MENU_SIDE_MARGIN + indent;
            let tx = tri_x0 + if has_tree { TOC_TRIANGLE_COL_W } else { 12 };

            if Self::toc_has_children(&s.book.toc, toc_idx) {
                let tri_cx = tri_x0 + TOC_TRIANGLE_COL_W / 2 - 6;
                let tri_cy = ry + TOC_ROW_H / 2;
                let tri_color = if is_active { COLOR_BLACK } else { COLOR_DARK };
                if s.toc_expanded.contains(&toc_idx) {
                    canvas.fill_triangle_down(tri_cx, tri_cy, TOC_TRIANGLE_SIZE, tri_color);
                } else {
                    canvas.fill_triangle_right(tri_cx, tri_cy, TOC_TRIANGLE_SIZE, tri_color);
                }
            }

            let num_str = Self::toc_item_book_page(s, toc_idx, item).to_string();
            let num_sz = 38.0;
            let num_w = fonts.measure_text(&num_str, num_sz);
            let num_x = right_edge as f32 - num_w;
            let num_y = ry + ((TOC_ROW_H as f32 - num_sz * 1.15) / 2.0).round() as i32;
            canvas.draw_text_line(
                fonts,
                num_x.round() as i32,
                num_y,
                &num_str,
                num_sz,
                if is_active { COLOR_BLACK } else { COLOR_GRAY },
            );

            let (font_sz, color) = match item.level {
                0 => (48.0, COLOR_BLACK),
                1 => (44.0, if is_active { COLOR_BLACK } else { COLOR_DARK }),
                _ => (40.0, if is_active { COLOR_BLACK } else { COLOR_DARK }),
            };
            let use_bold = is_active;
            let avail_w = (num_x - 24.0 - tx as f32).max(120.0);
            let title = fonts.truncate_text_styled(&item.title, font_sz, use_bold, avail_w);
            let ty = ry + ((TOC_ROW_H as f32 - font_sz * 1.15) / 2.0).round() as i32;
            if use_bold {
                canvas.draw_text_line_bold(fonts, tx, ty, &title, font_sz, color);
            } else {
                canvas.draw_text_line(fonts, tx, ty, &title, font_sz, color);
            }

            let (div_thick, div_color) = if has_tree && item.level == 0 {
                (2, COLOR_GRAY)
            } else {
                (1, COLOR_LIGHT_GRAY)
            };
            let div_x = if has_tree && item.level > 0 {
                tx
            } else {
                MENU_SIDE_MARGIN
            };
            canvas.draw_hline(
                div_x,
                ry + TOC_ROW_H - div_thick,
                (right_edge - div_x).max(0),
                div_thick,
                div_color,
            );
        }
        canvas.clear_clip_y();

        canvas.draw_hline(0, panel_bottom - 4, self.width, 4, COLOR_BLACK);

        if max_px > 0 {
            let track_top = list_start + 4;
            let track_bottom = panel_bottom - 16;
            let track_h = (track_bottom - track_top).max(40);
            let track_w = 10;
            let track_x = self.width - 26;
            canvas.fill_rect(track_x, track_top, track_w, track_h, COLOR_LIGHT_GRAY);

            let total_h = (total as i32 * TOC_ROW_H).max(viewport_h) as f32;
            let min_thumb = 56.min(track_h);
            let thumb_h = ((track_h as f32 * (viewport_h as f32 / total_h)).round() as i32)
                .clamp(min_thumb, track_h);
            let frac = (scroll_px as f32 / max_px.max(1) as f32).clamp(0.0, 1.0);
            let thumb_y = track_top + ((track_h - thumb_h) as f32 * frac).round() as i32;
            canvas.fill_rect(track_x - 1, thumb_y, track_w + 2, thumb_h, COLOR_DARK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    fn gc16_full() -> UpdateResult {
        UpdateResult::RedrawMode {
            mode: RefreshMode::Gc16Partial,
        }
    }

    fn mock_app(books: Vec<BookEntry>) -> App {
        let dict = DictEngine::open_default();
        App::new(
            1264,
            1680,
            books,
            AppState::default(),
            None,
            dict,
            AiConfig::default(),
            AiCache::default(),
            None,
        )
    }

    fn mock_session() -> ReaderSession {
        let book = EpubBook {
            key: "test.epub".to_string(),
            path: PathBuf::from("test.epub"),
            title: "Mock".to_string(),
            author: "Author".to_string(),
            spine: vec!["ch1.xhtml".to_string()],
            toc: vec![crate::epub::TocItem {
                title: "Chapter 1".to_string(),
                chapter_idx: 0,
                level: 0,
                anchor: None,
            }],
        };
        let paragraphs: Vec<Paragraph> = (0..18)
            .map(|i| Paragraph {
                text: format!(
                    "Line {i}: Reading on Kindle Oasis should feel effortless and crisp."
                ),
                is_heading: i == 0,
                heading_level: if i == 0 { 1 } else { 0 },
                anchors: Vec::new(),
                image_path: None,
            })
            .collect();
        let settings = LayoutSettings::default();
        let pages = paginate_chapter_with_measure(
            &paragraphs,
            READER_TOP_PAD,
            1680 - READER_TOP_PAD - READER_FOOTER_H - READER_BOTTOM_PAD,
            1264 - settings.side_margin * 2,
            &settings,
            |s, sz| s.chars().count() as f32 * sz * 0.55,
        );
        ReaderSession {
            book,
            chapter_idx: 0,
            paragraphs,
            pages,
            page_idx: 0,
            menu_state: ReaderMenuState::Closed,
            toc_expanded: HashSet::new(),
            toc_pending_scroll_px: None,
            book_page_counts: None,
            book_toc_offsets: None,
            jump_back: None,
            word_card: None,
            selection: None,
            chapter_images: HashMap::new(),
        }
    }

    /// Minimal pure-Rust grayscale PNG writer using uncompressed zlib stored blocks.
    fn write_gray_png(path: &std::path::Path, w: usize, h: usize, gray: &[u8]) {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc: u32 = 0xFFFF_FFFF;
            for &b in data {
                crc ^= b as u32;
                for _ in 0..8 {
                    crc = if (crc & 1) != 0 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        fn adler32(data: &[u8]) -> u32 {
            let mut a: u32 = 1;
            let mut b: u32 = 0;
            for &byte in data {
                a = (a + byte as u32) % 65521;
                b = (b + a) % 65521;
            }
            (b << 16) | a
        }
        fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(ty);
            out.extend_from_slice(data);
            let mut crc_in = Vec::with_capacity(4 + data.len());
            crc_in.extend_from_slice(ty);
            crc_in.extend_from_slice(data);
            out.extend_from_slice(&crc32(&crc_in).to_be_bytes());
        }

        let mut raw = Vec::with_capacity((w + 1) * h);
        for y in 0..h {
            raw.push(0u8);
            raw.extend_from_slice(&gray[y * w..(y + 1) * w]);
        }
        let mut zlib = Vec::with_capacity(raw.len() + 64);
        zlib.push(0x78);
        zlib.push(0x01);
        let mut pos = 0;
        while pos < raw.len() {
            let n = (raw.len() - pos).min(65535);
            let last = pos + n == raw.len();
            zlib.push(if last { 1 } else { 0 });
            zlib.extend_from_slice(&(n as u16).to_le_bytes());
            zlib.extend_from_slice(&(!(n as u16)).to_le_bytes());
            zlib.extend_from_slice(&raw[pos..pos + n]);
            pos += n;
        }
        zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

        let mut png = Vec::new();
        png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&(w as u32).to_be_bytes());
        ihdr.extend_from_slice(&(h as u32).to_be_bytes());
        ihdr.push(8); // bit depth
        ihdr.push(0); // grayscale
        ihdr.push(0);
        ihdr.push(0);
        ihdr.push(0);
        chunk(&mut png, b"IHDR", &ihdr);
        chunk(&mut png, b"IDAT", &zlib);
        chunk(&mut png, b"IEND", &[]);
        let mut f = fs::File::create(path).unwrap();
        f.write_all(&png).unwrap();
    }

    #[test]
    fn library_top_bar_hidden_until_center_tap() {
        let books: Vec<BookEntry> = (0..6)
            .map(|i| BookEntry {
                path: PathBuf::from(format!("b{i}.epub")),
                key: format!("b{i}.epub"),
                title: format!("Book {i}"),
                author: "Author".to_string(),
            })
            .collect();
        let mut app = mock_app(books);
        // Tapping the top edge opens the dropdown directly using Auto refresh.
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 1100, y: 60 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(app.library_menu, LibraryMenuState::Quick);
        // Close the menu by tapping below the dropdown.
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 600, y: 1500 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(app.library_menu, LibraryMenuState::Closed);
        // Center gap taps no longer toggle a top divider line.
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 632, y: 840 }, None),
            UpdateResult::None
        );
        assert_eq!(
            app.handle_event(InputEvent::LongPress { x: 632, y: 840 }, None),
            UpdateResult::None
        );
        assert!(matches!(app.screen, Screen::Library { .. }));
        // Cover tap still tries to open the book (mock path missing -> error banner).
        let (cx, cy) = App::grid_cell_rect(0);
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: cx + 40, y: cy + 40 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert!(app.error_banner.is_some());
    }

    #[test]
    fn library_exit_and_pagination() {
        let books: Vec<BookEntry> = (0..8)
            .map(|i| BookEntry {
                path: PathBuf::from(format!("b{i}.epub")),
                key: format!("b{i}.epub"),
                title: format!("Book {i}"),
                author: "Author".to_string(),
            })
            .collect();
        let mut app = mock_app(books);

        assert_eq!(
            app.handle_event(InputEvent::KeyNextPage, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert!(matches!(app.screen, Screen::Library { page_idx: 1 }));
        assert_eq!(
            app.handle_event(InputEvent::KeyPrevPage, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert!(matches!(app.screen, Screen::Library { page_idx: 0 }));
        // Tapping the top edge opens the dropdown directly.
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 1100, y: 60 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(app.library_menu, LibraryMenuState::Quick);
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: 600,
                    y: TOP_BAR_H + 6 * OVERLAY_ROW_H + 50
                },
                None
            ),
            UpdateResult::Exit
        );
    }

    #[test]
    fn library_recent_first_sort_and_grid_cells() {
        let books = vec![
            BookEntry {
                path: PathBuf::from("z.epub"),
                key: "z".to_string(),
                title: "Zebra".to_string(),
                author: "A".to_string(),
            },
            BookEntry {
                path: PathBuf::from("a.epub"),
                key: "a".to_string(),
                title: "Alpha".to_string(),
                author: "B".to_string(),
            },
            BookEntry {
                path: PathBuf::from("m.epub"),
                key: "m".to_string(),
                title: "Middle".to_string(),
                author: "C".to_string(),
            },
        ];
        let mut state = AppState::default();
        state.set_progress(
            "m".to_string(),
            BookProgress {
                chapter_idx: 0,
                para_idx: 0,
                para_byte_offset: 0,
                percent: 25,
                last_read_ts: 200,
            },
        );
        state.set_progress(
            "z".to_string(),
            BookProgress {
                chapter_idx: 0,
                para_idx: 0,
                para_byte_offset: 0,
                percent: 10,
                last_read_ts: 100,
            },
        );
        let dict = DictEngine::open_default();
        let app = App::new(
            1264,
            1680,
            books,
            state,
            None,
            dict,
            AiConfig::default(),
            AiCache::default(),
            None,
        );
        let keys: Vec<&str> = app.books.iter().map(|b| b.key.as_str()).collect();
        assert_eq!(keys, vec!["m", "z", "a"]);

        // Verify exact grid symmetry on 1264px width
        let (x0, y0) = App::grid_cell_rect(0);
        let (x2, y0b) = App::grid_cell_rect(2);
        let (x3, y1) = App::grid_cell_rect(3);
        assert_eq!(x0, GRID_MARGIN_X);
        assert_eq!(x2 + GRID_CELL_W, 1264 - GRID_MARGIN_X);
        assert_eq!(y0, y0b);
        assert_eq!(x3, x0);
        assert!(y1 > y0 + GRID_COVER_H);
    }

    #[test]
    fn reader_zones_and_overlay_controls() {
        let mut app = mock_app(Vec::new());
        app.screen = Screen::Reader(mock_session());

        // Tapping left/right thirds does not turn pages; SwipeLeft turns page forward
        let initial_page = match app.screen {
            Screen::Reader(ref s) => s.page_idx,
            _ => panic!("expected Reader screen"),
        };
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 1050, y: 900 }, None),
            UpdateResult::None
        );
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 150, y: 900 }, None),
            UpdateResult::None
        );
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.page_idx, initial_page);
        }
        assert_eq!(
            app.handle_event(InputEvent::SwipeLeft, None),
            UpdateResult::Redraw { flashing: false }
        );
        // Screen center no longer calls up the menu.
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 632, y: 900 }, None),
            UpdateResult::None
        );
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::Closed,
                ..
            })
        ));
        // Top-middle strip opens it.
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 632, y: 60 }, None),
            gc16_full()
        );
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::TopBar,
                ..
            })
        ));

        // Tapping the top-bar middle strip closes the open dropdown
        // and reopens it when closed.
        let ((_, back_x1), (toc_x0, toc_x1)) = app.top_bar_button_bounds();
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: (back_x1 + toc_x0) / 2,
                    y: 60
                },
                None
            ),
            gc16_full()
        );
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::Closed,
                ..
            })
        ));
        // With the menu closed, tapping anywhere along the top
        // strip (y < TOP_BAR_H) reopens the dropdown.
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: (back_x1 + toc_x0) / 2,
                    y: 60
                },
                None
            ),
            gc16_full()
        );
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::TopBar,
                ..
            })
        ));

        // Tap brightness bar midpoint (dropdown second row): cell
        // 11 of 20 (floor(frac*20)+1) -> level 13, band refresh only.
        let (bar_x0, bar_x1) = app.brightness_bar_bounds();
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: (bar_x0 + bar_x1) / 2,
                    y: quick_menu_brightness_row_y() + 50,
                },
                None
            ),
            UpdateResult::RedrawRegion {
                top_y: quick_menu_brightness_row_y(),
                height: OVERLAY_ROW_H,
                mode: RefreshMode::Gc16Partial,
            }
        );
        assert_eq!(app.frontlight, 13);

        // Tap 字号与版式 (dropdown row 3) -> reading Settings
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: 600,
                    y: TOP_BAR_H + 3 * OVERLAY_ROW_H + 50,
                },
                None
            ),
            gc16_full()
        );
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::Settings,
                ..
            })
        ));

        // Tap font size '+' (settings row 1)
        let (_, _, _, _, plus_x0, plus_x1) = app.settings_row_control_bounds();
        let old_size = app.state.settings.font_size;
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: (plus_x0 + plus_x1) / 2,
                    y: TOP_BAR_H + 104 + OVERLAY_ROW_H + 50,
                },
                None
            ),
            UpdateResult::Redraw { flashing: false }
        );
        assert!(app.state.settings.font_size > old_size);

        // Tap [ 目录 ] tab -> opens TOC panel
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: (toc_x0 + toc_x1) / 2,
                    y: 60
                },
                None
            ),
            gc16_full()
        );
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::Toc { .. },
                ..
            })
        ));

        // Tap below TOC panel -> closes menu
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 600, y: 1620 }, None),
            gc16_full()
        );
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::Closed,
                ..
            })
        ));

        // Re-open TopBar (top-middle) and tap [ ‹ 书架 ]
        app.handle_event(InputEvent::Tap { x: 632, y: 60 }, None);
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 160, y: 60 }, None),
            gc16_full()
        );
        assert!(matches!(app.screen, Screen::Library { page_idx: 0 }));
    }

    #[test]
    fn dropdown_menus_map_rows_and_close_outside() {
        // Library dropdown: rows toggle sort / open settings / exit; outside closes.
        let mut app = mock_app(Vec::new());
        app.library_menu = LibraryMenuState::Quick;
        let sort_before = app.state.library_sort;
        app.handle_event(
            InputEvent::Tap { x: 600, y: TOP_BAR_H + 3 * OVERLAY_ROW_H + 50 },
            None,
        );
        assert_ne!(app.state.library_sort, sort_before);
        app.handle_event(
            InputEvent::Tap { x: 600, y: TOP_BAR_H + 5 * OVERLAY_ROW_H + 50 },
            None,
        );
        assert_eq!(app.library_menu, LibraryMenuState::Settings);
        app.library_menu = LibraryMenuState::Quick;
        assert_eq!(
            app.handle_event(
                InputEvent::Tap { x: 600, y: TOP_BAR_H + 6 * OVERLAY_ROW_H + 50 },
                None
            ),
            UpdateResult::Exit
        );
        app.library_menu = LibraryMenuState::Quick;
        app.handle_event(InputEvent::Tap { x: 600, y: 1500 }, None);
        assert_eq!(app.library_menu, LibraryMenuState::Closed);

        // Reader dropdown: 目录 row opens TOC, outside closes, 退出 row exits.
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        sess.menu_state = ReaderMenuState::TopBar;
        app.screen = Screen::Reader(sess);
        app.handle_event(
            InputEvent::Tap { x: 600, y: TOP_BAR_H + 4 * OVERLAY_ROW_H + 50 },
            None,
        );
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::Toc { .. },
                ..
            })
        ));
        if let Screen::Reader(ref mut s) = app.screen {
            s.menu_state = ReaderMenuState::TopBar;
        }
        app.handle_event(InputEvent::Tap { x: 600, y: 1500 }, None);
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::Closed,
                ..
            })
        ));
        if let Screen::Reader(ref mut s) = app.screen {
            s.menu_state = ReaderMenuState::TopBar;
        }
        assert_eq!(
            app.handle_event(
                InputEvent::Tap { x: 600, y: TOP_BAR_H + 6 * OVERLAY_ROW_H + 50 },
                None
            ),
            UpdateResult::Exit
        );
    }

    #[test]
    fn footer_progress_cycles_and_does_not_turn_page() {
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        sess.book.spine = vec!["ch1.xhtml".to_string(), "ch2.xhtml".to_string()];
        sess.chapter_idx = 1;
        sess.page_idx = 0;
        sess.book_page_counts = Some(vec![5, 3]);
        app.screen = Screen::Reader(sess);
        assert_eq!(app.state.progress_mode, ProgressMode::ChapterPage);

        // Verify book page position summation
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(App::book_page_position(s), Some((6, 8)));
        }

        // Cycle ChapterPage -> BookPage -> BookPercent -> ChapterPage
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 1000, y: 1640 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(app.state.progress_mode, ProgressMode::BookPage);
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.page_idx, 0, "tapping footer must not turn page");
        }

        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 1000, y: 1640 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(app.state.progress_mode, ProgressMode::BookPercent);

        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 1000, y: 1640 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(app.state.progress_mode, ProgressMode::ChapterPage);

        // Reflow invalidates cached book_page_counts
        app.reflow_current_chapter(None);
        if let Screen::Reader(ref s) = app.screen {
            assert!(s.book_page_counts.is_none());
        }
    }

    #[test]
    fn word_card_scroll_and_ai_cache() {
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        let hit = WordHit {
            word: "since".to_string(),
            line_y: 200,
            line_height: 58,
            x0: 100,
            x1: 200,
            sentence: "It is not scalable, since...".to_string(),
            context_before: String::new(),
            context_after: String::new(),
            excerpt_before: "It is not scalable,".to_string(),
            excerpt_after: "the older we get".to_string(),
        };
        let key = word_ai_cache_key(&sess.book.key, &hit.word, &hit.sentence);
        app.ai_cache
            .insert(key, "# 含义与用法\n- **字面义**：因为".to_string());

        sess.word_card = Some(WordCard {
            hit,
            dict: LookupResult {
                query: "since".to_string(),
                headword: "since".to_string(),
                source_name: "牛津9".to_string(),
                relation_label: None,
                root_word: None,
                root_pos: None,
                root_lines: Vec::new(),
                phonetic: Some("/sɪns/".to_string()),
                lines: vec!["conj.".to_string(), "1. 因为；既然".to_string()],
                found: true,
            },
            mode: CardMode::LocalDict,
            local_scroll: 0,
            local_max_scroll: 500,
            ai_text: None,
            ai_error: None,
            ai_cached: false,
            ai_scroll: 0,
            ai_max_scroll: 0,
            ai_body_top: 0,
            ai_body_h: 0,
            drag_state: None,
        });
        app.screen = Screen::Reader(sess);

        // Vertical swipe scrolls card down and back up
        assert_eq!(
            app.handle_event(InputEvent::SwipeUp, None),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            assert!(s.word_card.as_ref().unwrap().local_scroll > 0);
        }
        assert_eq!(
            app.handle_event(InputEvent::SwipeDown, None),
            UpdateResult::Redraw { flashing: false }
        );

        // Tap [ AI 解释 ] -> hits cache immediately
        let rect = match app.screen {
            Screen::Reader(ref s) => app.card_rect(s.word_card.as_ref().unwrap()),
            _ => unreachable!(),
        };
        let (left_x0, left_x1, _close_x0, _close_x1) = card_footer_button_bounds(&rect);
        let res = app.handle_event(
            InputEvent::Tap {
                x: (left_x0 + left_x1) / 2,
                y: rect.y + rect.h - CARD_FOOTER_H / 2,
            },
            None,
        );
        assert_eq!(res, UpdateResult::Redraw { flashing: false });
        if let Screen::Reader(ref s) = app.screen {
            let c = s.word_card.as_ref().unwrap();
            assert_eq!(c.mode, CardMode::AiExplain);
            assert!(c.ai_cached);
        }

        // Tap outside closes card
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 10, y: 10 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            assert!(s.word_card.is_none());
        }
    }

    #[test]
    fn render_four_word_card_screenshots() {
        let latin = &[
            "/System/Library/Fonts/Supplemental/Georgia.ttf",
            "/System/Library/Fonts/Supplemental/Times New Roman.ttf",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
        ];
        let latin_b = &[
            "/System/Library/Fonts/Supplemental/Georgia Bold.ttf",
            "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        ];
        let cjk = &[
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Medium.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
        ];
        let cjk_b = &[
            "/System/Library/Fonts/STHeiti Medium.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
        ];
        let Ok(fonts) = FontSet::from_system_paths_with_bold(latin, cjk, latin_b, cjk_b) else {
            return;
        };

        let (mut engine, dir) = crate::dict::tests::make_real_sample_engine("shots");
        if std::env::var_os("EASYDU_WRITE_PREVIEW").is_none() {
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        let out_dir = std::env::temp_dir().join("easydu-word-cards");
        let _ = fs::create_dir_all(&out_dir);

        for word in ["gratification", "randomness", "principally", "aesthetic"] {
            let lookup = engine.lookup(word);
            let mut app = App::new(
                1264,
                1680,
                Vec::new(),
                AppState::default(),
                None,
                DictEngine::open_default(),
                AiConfig::default(),
                AiCache::default(),
                None,
            );
            let mut sess = mock_session();
            sess.word_card = Some(WordCard {
                hit: WordHit {
                    word: word.to_string(),
                    line_y: 260,
                    line_height: 58,
                    x0: 140,
                    x1: 360,
                    sentence: format!("Example sentence containing {word} for visual review."),
                    context_before: String::new(),
                    context_after: String::new(),
                    excerpt_before: "Example sentence containing".to_string(),
                    excerpt_after: "for visual review.".to_string(),
                },
                dict: lookup,
                mode: CardMode::LocalDict,
                local_scroll: 0,
                local_max_scroll: 0,
                ai_text: None,
                ai_error: None,
                ai_cached: false,
                ai_scroll: 0,
                ai_max_scroll: 0,
                ai_body_top: 0,
                ai_body_h: 0,
                drag_state: None,
            });
            app.screen = Screen::Reader(sess);
            let mut canvas = Canvas::new(1264, 1680);
            app.render(&mut canvas, &fonts);
            let out_path = out_dir.join(format!("card_{word}.png"));
            write_gray_png(&out_path, 1264, 1680, &canvas.pixels);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hold_drag_selection_action_bar_and_passage_cards() {
        let mut app = mock_app(Vec::new());
        let sess = mock_session();
        // Start below the top-bar band and left of the center zone:
        // LongPress there still starts selection (top/center opens menu).
        let line0_y = sess.pages[0].lines[2].y + 10;
        let line1_y = sess.pages[0].lines[3].y + 10;
        let book_key = sess.book.key.clone();
        app.screen = Screen::Reader(sess);

        // 1. Hold -> Drag -> Release shows ActionBar with extracted multi-word passage
        assert!(matches!(
            app.handle_event(InputEvent::LongPress { x: 180, y: line0_y }, None),
            UpdateResult::RedrawRegion { .. }
        ));
        assert!(matches!(
            app.handle_event(InputEvent::HoldMove { x: 650, y: line1_y }, None),
            UpdateResult::RedrawRegion { .. }
        ));
        // Entering bottom-right corner scrolls forward ONCE by 1/3 height, then locks
        assert_eq!(
            app.handle_event(InputEvent::HoldMove { x: 1200, y: 1600 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        let first_scroll = match app.screen {
            Screen::Reader(ref s) => s.selection.as_ref().unwrap().scroll_y_px,
            _ => unreachable!(),
        };
        assert!(first_scroll > 0);
        // Staying in bottom-right corner MUST NOT scroll again!
        assert_eq!(
            app.handle_event(InputEvent::HoldMove { x: 1210, y: 1610 }, None),
            UpdateResult::None
        );
        assert_eq!(
            match app.screen {
                Screen::Reader(ref s) => s.selection.as_ref().unwrap().scroll_y_px,
                _ => unreachable!(),
            },
            first_scroll
        );
        // Moving back out to top-left resets lock cleanly, then HoldEnd shows ActionBar
        assert!(matches!(
            app.handle_event(InputEvent::HoldMove { x: 400, y: line1_y }, None),
            UpdateResult::RedrawRegion { .. }
        ));
        assert_eq!(
            app.handle_event(InputEvent::HoldEnd { x: 650, y: line1_y }, None),
            UpdateResult::Redraw { flashing: false }
        );

        let (selected, bar) = match app.screen {
            Screen::Reader(ref s) => {
                let sel = s.selection.as_ref().expect("selection active");
                assert_eq!(sel.phase, SelectionPhase::ActionBar);
                assert!(sel.selected_text.contains("Reading"));
                (sel.selected_text.clone(), app.action_bar_rect())
            }
            _ => unreachable!(),
        };

        // Pre-populate translation & explain caches
        let t_key = AiCache::make_key(&book_key, PASSAGE_TRANSLATE_CACHE_TAG, &selected);
        let e_key = AiCache::make_key(&book_key, PASSAGE_EXPLAIN_CACHE_TAG, &selected);
        app.ai_cache
            .insert(t_key, "在 Kindle Oasis 上阅读应当轻松而清晰。".to_string());
        app.ai_cache.insert(
            e_key,
            "# 真正想表达什么\n作者借墨水屏强调阅读应当毫无干扰。\n# 背后的逻辑与隐含前提\n- **隐含前提**：工具越少，阅读越专注。\n# 在全书里的位置\n奠定本书极简设计的总基调。".to_string(),
        );

        // 2. Tap right button [ 翻译 ] opens cached ResultCard(Translate)
        let btns = action_bar_buttons(&bar);
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: (btns[1].0 + btns[1].1) / 2,
                    y: bar.y + bar.h / 2,
                },
                None
            ),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            let sel = s.selection.as_ref().unwrap();
            assert_eq!(
                sel.phase,
                SelectionPhase::ResultCard(PassageAiKind::Translate)
            );
            assert!(sel.translate_cached);
        }

        // 3. Tap footer [ AI 解释 ] switches to ResultCard(Explain)
        let rect = app.full_card_rect();
        let (lx0, lx1, cx0, cx1) = card_footer_button_bounds(&rect);
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: (lx0 + lx1) / 2,
                    y: rect.y + rect.h - CARD_FOOTER_H / 2,
                },
                None
            ),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            let sel = s.selection.as_ref().unwrap();
            assert_eq!(
                sel.phase,
                SelectionPhase::ResultCard(PassageAiKind::Explain)
            );
            assert!(sel.explain_cached);
        }

        // 4. Tap footer [ 关闭 ] clears selection and restores normal reading
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: (cx0 + cx1) / 2,
                    y: rect.y + rect.h - CARD_FOOTER_H / 2,
                },
                None
            ),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            assert!(s.selection.is_none());
        }

        // 4b. Tapping outside ActionBar dismisses selection directly (no Cancel button needed)
        assert!(matches!(
            app.handle_event(InputEvent::LongPress { x: 180, y: line0_y }, None),
            UpdateResult::RedrawRegion { .. }
        ));
        assert!(matches!(
            app.handle_event(InputEvent::HoldMove { x: 650, y: line1_y }, None),
            UpdateResult::RedrawRegion { .. }
        ));
        assert_eq!(
            app.handle_event(InputEvent::HoldEnd { x: 650, y: line1_y }, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 50, y: 1500 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            assert!(s.selection.is_none());
        }

        // 5. Render action bar and explain card PNGs for visual inspection (when macOS fonts exist)
        let latin = &["/System/Library/Fonts/Supplemental/Georgia.ttf"];
        let latin_b = &["/System/Library/Fonts/Supplemental/Georgia Bold.ttf"];
        let cjk = &[
            "/System/Library/Fonts/STHeiti Medium.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
        ];
        let cjk_b = &["/System/Library/Fonts/STHeiti Medium.ttc"];
        if let Ok(fonts) = FontSet::from_system_paths_with_bold(latin, cjk, latin_b, cjk_b) {
            if std::env::var_os("EASYDU_WRITE_PREVIEW").is_none() {
                return;
            }
            let out_dir = std::env::temp_dir().join("easydu-passage-cards");
            let _ = fs::create_dir_all(&out_dir);
            let mut s = mock_session();
            s.selection = Some(TextSelection {
                anchor: TextPos { page_idx: 0, line_idx: 0, word_idx: 1 },
                end: TextPos { page_idx: 0, line_idx: 2, word_idx: 3 },
                anchor_xy: (180, line0_y),
                scroll_y_px: 0,
                allow_corner_scroll: true,
                was_in_corner: false,
                phase: SelectionPhase::ActionBar,
                selected_text: "Reading on Kindle Oasis should feel effortless and crisp.".to_string(),
                context: String::new(),
                before_context: String::new(),
                after_context: String::new(),
                translate_text: None,
                translate_error: None,
                translate_cached: false,
                explain_text: Some(
                    "# 翻译\n在 Kindle Oasis 上阅读应当轻松而清晰。\n# 真正想表达什么\n作者借**轻松清晰**的阅读感，暗指传统屏幕和冗余功能打断了沉浸思考。\n# 背后的逻辑与隐含前提\n- **论证推进**：先给直观体感标准，再以此否定臃肿界面。\n- **隐含前提**：阅读器的价值在于“消失”，让读者只剩下书。\n# 在全书里的位置\n奠定全书“极简专注”的总基调，语气克制而坚定。".to_string(),
                ),
                explain_error: None,
                explain_cached: true,
                scroll: 0,
                max_scroll: 0,
                body_top: 0,
                body_h: 0,
                drag_state: None,
            });
            app.screen = Screen::Reader(s);
            let mut canvas = Canvas::new(1264, 1680);
            app.render(&mut canvas, &fonts);
            write_gray_png(
                &out_dir.join("step3_action_bar.png"),
                1264,
                1680,
                &canvas.pixels,
            );

            if let Screen::Reader(ref mut s) = app.screen {
                s.selection.as_mut().unwrap().phase =
                    SelectionPhase::ResultCard(PassageAiKind::Explain);
            }
            app.render(&mut canvas, &fonts);
            write_gray_png(
                &out_dir.join("step3_passage_explain.png"),
                1264,
                1680,
                &canvas.pixels,
            );
        }
    }

    #[test]
    fn tree_toc_collapse_expand_split_hit_zones_and_anchor_jump() {
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        sess.book.spine = vec!["ch0.xhtml".to_string()];
        sess.book.toc = vec![
            TocItem {
                title: "Cover".to_string(),
                chapter_idx: 0,
                level: 0,
                anchor: Some("a0".to_string()),
            },
            TocItem {
                title: "Part 1".to_string(),
                chapter_idx: 0,
                level: 0,
                anchor: Some("p1".to_string()),
            },
            TocItem {
                title: "Section 1.1".to_string(),
                chapter_idx: 0,
                level: 1,
                anchor: Some("s11".to_string()),
            },
            TocItem {
                title: "Section 1.2".to_string(),
                chapter_idx: 0,
                level: 1,
                anchor: Some("s12".to_string()),
            },
            TocItem {
                title: "Epilogue".to_string(),
                chapter_idx: 0,
                level: 0,
                anchor: Some("epi".to_string()),
            },
        ];
        // Attach anchors to distinct paragraphs spanning multiple pages.
        assert!(
            sess.pages.len() >= 2,
            "mock session should span at least 2 pages"
        );
        let p1_idx = sess.pages[1].first_para_idx;
        let last_idx = sess.paragraphs.len() - 1;
        sess.paragraphs[0].anchors = vec!["a0".to_string()];
        sess.paragraphs[p1_idx].anchors = vec!["p1".to_string(), "s11".to_string()];
        sess.paragraphs[last_idx].anchors = vec!["s12".to_string()];
        sess.book_page_counts = Some(vec![sess.pages.len()]);
        // Place reader on the last page so "Section 1.2" (child of "Part 1") is active.
        sess.page_idx = sess.pages.len() - 1;
        sess.menu_state = ReaderMenuState::TopBar;
        app.screen = Screen::Reader(sess);

        // Open TOC -> auto-expands "Part 1" (idx 1) and highlights "Section 1.2" (idx 3).
        let (_, (toc_x0, toc_x1)) = app.top_bar_button_bounds();
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: (toc_x0 + toc_x1) / 2,
                    y: 60
                },
                None
            ),
            gc16_full()
        );
        if let Screen::Reader(ref s) = app.screen {
            assert!(matches!(
                s.menu_state,
                ReaderMenuState::Toc { scroll_px: 0 }
            ));
            assert_eq!(App::active_toc_index(s), 3);
            assert!(s.toc_expanded.contains(&1));
            assert!(!App::toc_has_children(&s.book.toc, 0));
            assert!(App::toc_has_children(&s.book.toc, 1));
            assert!(!App::toc_has_children(&s.book.toc, 4));
            assert_eq!(
                App::toc_visible_indices(&s.book.toc, &s.toc_expanded),
                vec![0, 1, 2, 3, 4]
            );
        } else {
            panic!("expected reader screen");
        }

        // Tap triangle of "Part 1" (row 1, left of title tx) -> collapses without jumping!
        let row1_y = TOP_BAR_H + 12 + TOC_ROW_H + TOC_ROW_H / 2;
        assert!(matches!(
            app.handle_event(
                InputEvent::Tap {
                    x: MENU_SIDE_MARGIN + 30,
                    y: row1_y
                },
                None
            ),
            UpdateResult::RedrawRegion { .. }
        ));
        if let Screen::Reader(ref s) = app.screen {
            assert!(matches!(s.menu_state, ReaderMenuState::Toc { .. }));
            assert!(!s.toc_expanded.contains(&1));
            assert_eq!(
                App::toc_visible_indices(&s.book.toc, &s.toc_expanded),
                vec![0, 1, 4]
            );
        } else {
            panic!("expected reader screen");
        }

        // Tap triangle of "Part 1" again -> expands again without jumping!
        assert!(matches!(
            app.handle_event(
                InputEvent::Tap {
                    x: MENU_SIDE_MARGIN + 30,
                    y: row1_y
                },
                None
            ),
            UpdateResult::RedrawRegion { .. }
        ));
        if let Screen::Reader(ref s) = app.screen {
            assert!(matches!(s.menu_state, ReaderMenuState::Toc { .. }));
            assert!(s.toc_expanded.contains(&1));
        }

        // Tap title text of "Cover" (row 0, right of triangle column) -> jumps to anchor page 0 & closes TOC.
        let row0_y = TOP_BAR_H + 12 + TOC_ROW_H / 2;
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: MENU_SIDE_MARGIN + 220,
                    y: row0_y
                },
                None
            ),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.menu_state, ReaderMenuState::Closed);
            assert_eq!(s.page_idx, 0);
        }

        // Verify collapsed default on open when reading a top-level item ("Cover").
        if let Screen::Reader(ref mut s) = app.screen {
            s.menu_state = ReaderMenuState::TopBar;
        }
        app.handle_event(
            InputEvent::Tap {
                x: (toc_x0 + toc_x1) / 2,
                y: 60,
            },
            None,
        );
        if let Screen::Reader(ref s) = app.screen {
            assert!(s.toc_expanded.is_empty());
            assert_eq!(
                App::toc_visible_indices(&s.book.toc, &s.toc_expanded),
                vec![0, 1, 4]
            );
        }
    }

    #[test]
    fn tree_toc_vertical_swipe_and_scrollbar_jump() {
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        let mut toc = Vec::new();
        // 1 parent with 10 children + 15 top-level items => 26 total, 16 visible initially
        toc.push(TocItem {
            title: "Part 1".to_string(),
            chapter_idx: 0,
            level: 0,
            anchor: None,
        });
        for c in 0..10 {
            toc.push(TocItem {
                title: format!("Sub {c}"),
                chapter_idx: 0,
                level: 1,
                anchor: None,
            });
        }
        for k in 0..20 {
            toc.push(TocItem {
                title: format!("Chapter {}", k + 2),
                chapter_idx: 0,
                level: 0,
                anchor: None,
            });
        }
        sess.book.toc = toc;
        sess.book_page_counts = Some(vec![100]);
        sess.menu_state = ReaderMenuState::Toc { scroll_px: 0 };
        app.screen = Screen::Reader(sess);

        let step_px = (app.toc_viewport_height() / 2).max(TOC_ROW_H);
        let expected_max = app.toc_max_scroll_px(21);
        assert!(expected_max > 0);

        // SwipeUp scrolls down by half viewport (crisp region refresh)
        assert!(matches!(
            app.handle_event(InputEvent::SwipeUp, None),
            UpdateResult::RedrawRegion { .. }
        ));
        let after_up = match app.screen {
            Screen::Reader(ref s) => match s.menu_state {
                ReaderMenuState::Toc { scroll_px } => scroll_px,
                other => panic!("unexpected menu state: {other:?}"),
            },
            _ => panic!("expected reader"),
        };
        assert_eq!(after_up, step_px.min(expected_max));

        // SwipeDown scrolls back up to 0
        assert!(matches!(
            app.handle_event(InputEvent::SwipeDown, None),
            UpdateResult::RedrawRegion { .. }
        ));
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::Toc { scroll_px: 0 },
                ..
            })
        ));

        // Plan A: accumulate VerticalDrag silently (zero mid-drag refreshes) and commit once on VerticalDragEnd.
        assert_eq!(
            app.handle_event(
                InputEvent::VerticalDrag {
                    start_x: 400,
                    x: 400,
                    y: 700,
                    dy: -60,
                },
                None
            ),
            UpdateResult::None
        );
        assert_eq!(
            app.handle_event(
                InputEvent::VerticalDrag {
                    start_x: 400,
                    x: 400,
                    y: 620,
                    dy: -80,
                },
                None
            ),
            UpdateResult::None
        );
        // Release commits exact accumulated 140px with 1 crisp RedrawRegion pass.
        assert!(matches!(
            app.handle_event(InputEvent::VerticalDragEnd, None),
            UpdateResult::RedrawRegion { .. }
        ));
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::Toc { scroll_px: 140 },
                toc_pending_scroll_px: None,
                ..
            })
        ));

        // Dragging on right scrollbar track also commits once on release proportionally.
        let panel_bottom = TOP_BAR_H + app.toc_panel_height();
        let list_start = TOP_BAR_H + 12;
        let list_bottom = panel_bottom - 12;
        assert_eq!(
            app.handle_event(
                InputEvent::VerticalDrag {
                    start_x: app.width - 20,
                    x: app.width - 20,
                    y: (list_start + list_bottom) / 2,
                    dy: 50,
                },
                None
            ),
            UpdateResult::None
        );
        assert!(matches!(
            app.handle_event(InputEvent::VerticalDragEnd, None),
            UpdateResult::RedrawRegion { .. }
        ));
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::Toc { scroll_px },
                ..
            }) if scroll_px > 140 && scroll_px < expected_max
        ));

        // Tap bottom of right scrollbar track jumps to max_px without closing TOC
        assert!(matches!(
            app.handle_event(
                InputEvent::Tap {
                    x: app.width - 20,
                    y: list_bottom,
                },
                None
            ),
            UpdateResult::RedrawRegion { .. }
        ));
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::Toc { scroll_px },
                ..
            }) if scroll_px == expected_max
        ));

        // Collapsing Part 1 clamps scroll_px safely
        if let Screen::Reader(ref mut s) = app.screen {
            s.toc_expanded.insert(0);
            s.menu_state = ReaderMenuState::Toc { scroll_px: 0 };
        }
        let row0_y = TOP_BAR_H + 12 + TOC_ROW_H / 2;
        assert!(matches!(
            app.handle_event(
                InputEvent::Tap {
                    x: MENU_SIDE_MARGIN + 30,
                    y: row0_y,
                },
                None
            ),
            UpdateResult::RedrawRegion { .. }
        ));
        if let Screen::Reader(ref s) = app.screen {
            assert!(!s.toc_expanded.contains(&0));
            assert!(matches!(
                s.menu_state,
                ReaderMenuState::Toc { scroll_px: 0 }
            ));
        }
    }

    #[test]
    fn passage_card_vertical_drag_pages_and_scrollbar_jumps() {
        let mut app = App::new(
            1264,
            1680,
            Vec::new(),
            AppState::default(),
            None,
            DictEngine::open_default(),
            AiConfig::default(),
            AiCache::default(),
            None,
        );
        let mut sess = mock_session();
        sess.selection = Some(TextSelection {
            anchor: TextPos {
                page_idx: 0,
                line_idx: 0,
                word_idx: 0,
            },
            end: TextPos {
                page_idx: 0,
                line_idx: 1,
                word_idx: 0,
            },
            anchor_xy: (100, 200),
            scroll_y_px: 0,
            allow_corner_scroll: false,
            was_in_corner: false,
            phase: SelectionPhase::ResultCard(PassageAiKind::Translate),
            selected_text: "Sample passage".to_string(),
            context: String::new(),
            before_context: String::new(),
            after_context: String::new(),
            translate_text: Some("译文".to_string()),
            translate_error: None,
            translate_cached: false,
            explain_text: None,
            explain_error: None,
            explain_cached: false,
            scroll: 0,
            max_scroll: 2000,
            body_top: 300,
            body_h: 1000,
            drag_state: None,
        });
        app.screen = Screen::Reader(sess);
        let rect = app.full_card_rect();
        let expected_step = (1000 - 52).max(52);

        // Mid-drag emits no refresh; swipe up across two VerticalDrag events pages forward once on release
        assert_eq!(
            app.handle_event(
                InputEvent::VerticalDrag {
                    start_x: rect.x + 200,
                    x: rect.x + 200,
                    y: 700,
                    dy: -30,
                },
                None
            ),
            UpdateResult::None
        );
        assert_eq!(
            app.handle_event(
                InputEvent::VerticalDrag {
                    start_x: rect.x + 200,
                    x: rect.x + 200,
                    y: 660,
                    dy: -40,
                },
                None
            ),
            UpdateResult::None
        );
        assert_eq!(
            app.handle_event(InputEvent::VerticalDragEnd, None),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            let sel = s.selection.as_ref().unwrap();
            assert_eq!(sel.scroll, expected_step);
            assert_eq!(sel.drag_state, None);
        }

        // Swipe down pages back to 0
        assert_eq!(
            app.handle_event(
                InputEvent::VerticalDrag {
                    start_x: rect.x + 200,
                    x: rect.x + 200,
                    y: 740,
                    dy: 40,
                },
                None
            ),
            UpdateResult::None
        );
        assert_eq!(
            app.handle_event(InputEvent::VerticalDragEnd, None),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.selection.as_ref().unwrap().scroll, 0);
        }

        // Tiny drag (< 20px) does not page
        assert_eq!(
            app.handle_event(
                InputEvent::VerticalDrag {
                    start_x: rect.x + 200,
                    x: rect.x + 200,
                    y: 690,
                    dy: -15,
                },
                None
            ),
            UpdateResult::None
        );
        assert_eq!(
            app.handle_event(InputEvent::VerticalDragEnd, None),
            UpdateResult::None
        );
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.selection.as_ref().unwrap().scroll, 0);
        }

        // Dragging on right scrollbar jumps proportionally on release
        assert_eq!(
            app.handle_event(
                InputEvent::VerticalDrag {
                    start_x: rect.x + rect.w - 20,
                    x: rect.x + rect.w - 20,
                    y: 800,
                    dy: 50,
                },
                None
            ),
            UpdateResult::None
        );
        assert_eq!(
            app.handle_event(InputEvent::VerticalDragEnd, None),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.selection.as_ref().unwrap().scroll, 1000);
        }
    }

    #[test]
    fn word_card_vertical_drag_pages_and_scrollbar_jumps() {
        let mut app = App::new(
            1264,
            1680,
            Vec::new(),
            AppState::default(),
            None,
            DictEngine::open_default(),
            AiConfig::default(),
            AiCache::default(),
            None,
        );
        let mut sess = mock_session();
        sess.word_card = Some(WordCard {
            hit: WordHit {
                word: "since".to_string(),
                line_y: 260,
                line_height: 58,
                x0: 140,
                x1: 360,
                sentence: "Since it rained.".to_string(),
                context_before: String::new(),
                context_after: String::new(),
                excerpt_before: "".to_string(),
                excerpt_after: "it rained.".to_string(),
            },
            dict: LookupResult {
                query: "since".to_string(),
                headword: "since".to_string(),
                source_name: "牛津9".to_string(),
                relation_label: None,
                root_word: None,
                root_pos: None,
                root_lines: Vec::new(),
                phonetic: Some("/sɪns/".to_string()),
                lines: vec!["conj.".to_string()],
                found: true,
            },
            mode: CardMode::LocalDict,
            local_scroll: 0,
            local_max_scroll: 2000,
            ai_text: Some("# 释义\n因为".to_string()),
            ai_error: None,
            ai_cached: true,
            ai_scroll: 0,
            ai_max_scroll: 2000,
            ai_body_top: 300,
            ai_body_h: 900,
            drag_state: None,
        });
        let rect = app.card_rect(sess.word_card.as_ref().unwrap());
        let local_body_top = rect.y + 152;
        let local_body_bottom = rect.y + rect.h - CARD_FOOTER_H - 16;
        let local_body_h = (local_body_bottom - local_body_top).max(120);
        let local_step = (local_body_h - 46).max(46);
        app.screen = Screen::Reader(sess);

        // LocalDict: vertical drag up pages down by local_step
        assert_eq!(
            app.handle_event(
                InputEvent::VerticalDrag {
                    start_x: rect.x + 200,
                    x: rect.x + 200,
                    y: local_body_top + 200,
                    dy: -60,
                },
                None
            ),
            UpdateResult::None
        );
        assert_eq!(
            app.handle_event(InputEvent::VerticalDragEnd, None),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            let c = s.word_card.as_ref().unwrap();
            assert_eq!(c.local_scroll, local_step);
            assert_eq!(c.drag_state, None);
        }

        // LocalDict: scrollbar drag jumps to midpoint
        assert_eq!(
            app.handle_event(
                InputEvent::VerticalDrag {
                    start_x: rect.x + rect.w - 20,
                    x: rect.x + rect.w - 20,
                    y: local_body_top + local_body_h / 2,
                    dy: 40,
                },
                None
            ),
            UpdateResult::None
        );
        assert_eq!(
            app.handle_event(InputEvent::VerticalDragEnd, None),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            let c = s.word_card.as_ref().unwrap();
            let expected =
                (((local_body_h / 2) as f32 / local_body_h as f32) * 2000.0).round() as i32;
            assert_eq!(c.local_scroll, expected);
        }

        // Switch to AiExplain and verify vertical drag + scrollbar jump
        if let Screen::Reader(ref mut s) = app.screen {
            let c = s.word_card.as_mut().unwrap();
            c.mode = CardMode::AiExplain;
            c.ai_scroll = 0;
        }
        let ai_step = (900 - 46).max(46);
        assert_eq!(
            app.handle_event(
                InputEvent::VerticalDrag {
                    start_x: rect.x + 200,
                    x: rect.x + 200,
                    y: 500,
                    dy: -50,
                },
                None
            ),
            UpdateResult::None
        );
        assert_eq!(
            app.handle_event(InputEvent::VerticalDragEnd, None),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.word_card.as_ref().unwrap().ai_scroll, ai_step);
        }

        // AiExplain: swipe down pages back to 0
        assert_eq!(
            app.handle_event(
                InputEvent::VerticalDrag {
                    start_x: rect.x + 200,
                    x: rect.x + 200,
                    y: 550,
                    dy: 50,
                },
                None
            ),
            UpdateResult::None
        );
        assert_eq!(
            app.handle_event(InputEvent::VerticalDragEnd, None),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.word_card.as_ref().unwrap().ai_scroll, 0);
        }

        // AiExplain: scrollbar drag to 50% jumps to 1000
        assert_eq!(
            app.handle_event(
                InputEvent::VerticalDrag {
                    start_x: rect.x + rect.w - 20,
                    x: rect.x + rect.w - 20,
                    y: 750,
                    dy: 50,
                },
                None
            ),
            UpdateResult::None
        );
        assert_eq!(
            app.handle_event(InputEvent::VerticalDragEnd, None),
            UpdateResult::Redraw { flashing: false }
        );
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.word_card.as_ref().unwrap().ai_scroll, 1000);
        }
    }

    #[test]
    fn action_bar_pinned_near_lower_physical_button() {
        let app = mock_app(Vec::new());
        let bar = app.action_bar_rect();
        assert_eq!(bar.x, 1264 - ACTION_BAR_W - 24);
        assert_eq!(bar.y, 1680 / 2 - ACTION_BAR_H / 2);
        assert_eq!(bar.w, ACTION_BAR_W);
        assert_eq!(bar.h, ACTION_BAR_H);
    }

    #[test]
    fn back_button_labels_name_the_layer_above() {
        // Reader layers
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        sess.menu_state = ReaderMenuState::TopBar;
        app.screen = Screen::Reader(sess);
        assert_eq!(app.reader_back_label(), "‹ 书架");
        let set_state = |app: &mut App, st: ReaderMenuState| {
            if let Screen::Reader(ref mut s) = app.screen { s.menu_state = st; }
        };
        set_state(&mut app, ReaderMenuState::Settings);
        assert_eq!(app.reader_back_label(), "‹ 菜单");
        // Back from 阅读设置 goes to the menu layer, not the bookshelf.
        app.handle_event(InputEvent::Tap { x: 160, y: 60 }, None);
        assert!(matches!(app.screen, Screen::Reader(ReaderSession { menu_state: ReaderMenuState::TopBar, .. })));
        set_state(&mut app, ReaderMenuState::DisplaySettings);
        assert_eq!(app.reader_back_label(), "‹ 设置");
        app.handle_event(InputEvent::Tap { x: 160, y: 60 }, None);
        assert!(matches!(app.screen, Screen::Reader(ReaderSession { menu_state: ReaderMenuState::Settings, .. })));
        set_state(&mut app, ReaderMenuState::Toc { scroll_px: 0 });
        assert_eq!(app.reader_back_label(), "‹ 阅读");
        set_state(&mut app, ReaderMenuState::CityPicker { province_idx: None, city_idx: None, page: 0 });
        assert_eq!(app.reader_back_label(), "‹ 设置");
        set_state(&mut app, ReaderMenuState::CityPicker { province_idx: Some(0), city_idx: None, page: 0 });
        assert_eq!(app.reader_back_label(), "‹ 选择省份");
        set_state(&mut app, ReaderMenuState::CityPicker { province_idx: Some(0), city_idx: Some(0), page: 0 });
        assert_eq!(app.reader_back_label(), "‹ 选择城市");
        // Long labels get a wider button than short ones.
        assert!(back_button_width("‹ 设备设置") > back_button_width("‹ 书架"));

        // Library layers
        let mut app = mock_app(Vec::new());
        assert_eq!(app.library_back_label(), None);
        app.library_menu = LibraryMenuState::Quick;
        assert_eq!(app.library_back_label(), Some("‹ 书架"));
        app.library_menu = LibraryMenuState::Settings;
        assert_eq!(app.library_back_label(), Some("‹ 菜单"));
        // Back tap from 设备设置 returns to the menu layer.
        app.handle_event(InputEvent::Tap { x: 160, y: 60 }, None);
        assert_eq!(app.library_menu, LibraryMenuState::Quick);
        app.library_menu = LibraryMenuState::CityPicker { province_idx: None, city_idx: None, page: 0, return_to_settings: true };
        assert_eq!(app.library_back_label(), Some("‹ 设备设置"));
        app.handle_event(InputEvent::Tap { x: 200, y: 60 }, None);
        assert_eq!(app.library_menu, LibraryMenuState::Settings);
        app.library_menu = LibraryMenuState::CityPicker { province_idx: None, city_idx: None, page: 0, return_to_settings: false };
        assert_eq!(app.library_back_label(), Some("‹ 菜单"));
        app.library_menu = LibraryMenuState::CityPicker { province_idx: Some(0), city_idx: None, page: 0, return_to_settings: false };
        assert_eq!(app.library_back_label(), Some("‹ 选择省份"));
        app.library_menu = LibraryMenuState::CityPicker { province_idx: Some(0), city_idx: Some(0), page: 0, return_to_settings: false };
        assert_eq!(app.library_back_label(), Some("‹ 选择城市"));
    }

    #[test]
    fn brightness_bar_lit_cells_equal_step_at_1264() {
        // Pixel-level: count black runs on the bar midline for
        // every step at the real 1264px width / bar bounds.
        let app = mock_app(Vec::new());
        let (bar_x0, bar_x1) = app.brightness_bar_bounds();
        let bar_w = bar_x1 - bar_x0;
        for step in 1..=BRIGHTNESS_STEPS {
            let mut canvas = Canvas::new(1264, 80);
            render_brightness_bar(&mut canvas, bar_x0, 20, bar_w, 20, step, 1);
            let y = 30usize;
            let mut runs = 0;
            let mut in_black = false;
            // Interior only: the 1px black border columns are the
            // frame, not a lit cell.
            for x in (bar_x0 + 1)..(bar_x1 - 1) {
                let black = canvas.pixels[y * 1264 + x as usize] == COLOR_BLACK;
                if black && !in_black {
                    runs += 1;
                }
                in_black = black;
            }
            assert_eq!(runs, step as i32, "step {step} must show {step} lit cells");
            // Border complete on all four sides.
            assert_eq!(canvas.pixels[20 * 1264 + bar_x0 as usize], COLOR_BLACK);
            assert_eq!(canvas.pixels[39 * 1264 + (bar_x1 - 1) as usize], COLOR_BLACK);
            assert_eq!(canvas.pixels[y * 1264 + (bar_x1 - 1) as usize], COLOR_BLACK);
        }
        // Unlit track stays visible: mid-gray ticks beyond the fill.
        let mut canvas = Canvas::new(1264, 80);
        render_brightness_bar(&mut canvas, bar_x0, 20, bar_w, 20, 1, 1);
        let tick_x = brightness_cell_boundary(bar_x0, bar_w, 10);
        assert_eq!(canvas.pixels[30 * 1264 + tick_x as usize], COLOR_GRAY);
        // Display-settings height/border variant, same cell count.
        let mut canvas = Canvas::new(1264, 80);
        render_brightness_bar(&mut canvas, bar_x0, 20, bar_w, BRIGHTNESS_BAR_H, 3, 2);
        let y = 37usize;
        let mut runs = 0;
        let mut in_black = false;
        for x in (bar_x0 + 2)..(bar_x1 - 2) {
            let black = canvas.pixels[y * 1264 + x as usize] == COLOR_BLACK;
            if black && !in_black {
                runs += 1;
            }
            in_black = black;
        }
        assert_eq!(runs, 3);
    }

    #[test]
    fn brightness_tap_frac_maps_to_tapped_cell() {
        assert_eq!(brightness_step_from_frac(0.0), 1);
        assert_eq!(brightness_step_from_frac(0.049), 1);
        assert_eq!(brightness_step_from_frac(0.05), 2);
        assert_eq!(brightness_step_from_frac(0.5), 11);
        assert_eq!(brightness_step_from_frac(0.999), 20);
        assert_eq!(brightness_step_from_frac(1.0), 20);
        assert_eq!(brightness_step_from_frac(-1.0), 1);
    }

    #[test]
    fn menu_transitions_use_full_gc16_partial_and_night_toggle_avoid_full_flash() {
        // Library: open, submenu switch, close use Auto refresh (no flash
        // over dark covers); night toggle still uses Gc16Partial.
        let mut app = mock_app(Vec::new());
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 1100, y: 60 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(
            app.handle_event(
                InputEvent::Tap { x: 600, y: TOP_BAR_H + 5 * OVERLAY_ROW_H + 50 },
                None
            ),
            UpdateResult::Redraw { flashing: false },
            "Quick -> Settings: Auto refresh"
        );
        assert_eq!(app.library_menu, LibraryMenuState::Settings);
        app.library_menu = LibraryMenuState::Quick;
        assert_eq!(
            app.handle_event(
                InputEvent::Tap { x: 600, y: quick_menu_row_y(QUICK_MENU_NIGHT_ROW) + 50 },
                None
            ),
            UpdateResult::RedrawMode {
                mode: RefreshMode::Gc16Partial
            },
            "night toggle: full screen but no black flash"
        );
        assert!(app.state.night_mode);
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 600, y: 1500 }, None),
            UpdateResult::Redraw { flashing: false },
            "closing the menu: Auto refresh"
        );

        // Reader: Tap top strip opens menu; brightness
        // at the limit and dead-zone taps redraw nothing.
        let mut app = mock_app(Vec::new());
        app.screen = Screen::Reader(mock_session());
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 632, y: 60 }, None),
            gc16_full()
        );
        app.set_active_brightness(brightness_level_for_step(20));
        assert_eq!(
            app.handle_event(
                InputEvent::Tap { x: 1150, y: quick_menu_brightness_row_y() + 50 },
                None
            ),
            UpdateResult::None,
            "+ at step 20 is a no-op"
        );
        assert_eq!(
            app.handle_event(
                InputEvent::Tap { x: 100, y: quick_menu_brightness_row_y() + 50 },
                None
            ),
            UpdateResult::None,
            "label dead zone is a no-op"
        );
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: BRIGHTNESS_MINUS_X + OVERLAY_BTN_W / 2,
                    y: quick_menu_brightness_row_y() + 50,
                },
                None
            ),
            UpdateResult::RedrawRegion {
                top_y: quick_menu_brightness_row_y(),
                height: OVERLAY_ROW_H,
                mode: RefreshMode::Gc16Partial,
            },
            "brightness change refreshes only its row band"
        );
        assert_eq!(app.active_brightness_step(), 19);
    }

    #[test]
    fn brightness_steps_clamp_1_to_20() {
        assert_eq!(brightness_step(0), 1);
        assert_eq!(brightness_step(24), 20);
        assert_eq!(brightness_level_for_step(1), 1);
        assert_eq!(brightness_level_for_step(20), 24);
        for step in 1..=20u8 {
            assert_eq!(brightness_step(brightness_level_for_step(step)), step);
        }
        let mut app = mock_app(Vec::new());
        app.set_active_brightness(brightness_level_for_step(1));
        app.adjust_active_brightness_step(-1);
        assert_eq!(app.active_brightness_step(), 1, "1 格不能再减");
        app.adjust_active_brightness_step(1);
        assert_eq!(app.active_brightness_step(), 2);
        app.set_active_brightness(brightness_level_for_step(20));
        app.adjust_active_brightness_step(1);
        assert_eq!(app.active_brightness_step(), 20, "20 格不能再加");
        app.adjust_active_brightness_step(-1);
        assert_eq!(app.active_brightness_step(), 19);
        // Day/night remembered separately, in steps.
        app.state.night_mode = false;
        app.set_active_brightness(brightness_level_for_step(12));
        app.toggle_night_mode();
        app.set_active_brightness(brightness_level_for_step(3));
        app.toggle_night_mode();
        assert_eq!(app.active_brightness_step(), 12);
        app.toggle_night_mode();
        assert_eq!(app.active_brightness_step(), 3);
    }

    #[test]
    fn city_picker_selects_province_and_city() {
        // Screensaver city lives in library (device) settings, row 1.
        let mut app = mock_app(Vec::new());
        app.library_menu = LibraryMenuState::Settings;

        // Tap row 4 ("屏保地点") right side -> opens province picker
        let (_, _, _, _, plus_x0, plus_x1) = app.settings_row_control_bounds();
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: (plus_x0 + plus_x1) / 2,
                    y: TOP_BAR_H + 104 + 4 * OVERLAY_ROW_H + 50,
                },
                None
            ),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(
            app.library_menu,
            LibraryMenuState::CityPicker {
                province_idx: None,
                city_idx: None,
                page: 0,
                return_to_settings: true
            }
        );

        // Tap cell 0 (河北)
        let hebei_rect = app.city_picker_cell_rect(0);
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: hebei_rect.x + hebei_rect.w / 2,
                    y: hebei_rect.y + hebei_rect.h / 2,
                },
                None
            ),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(
            app.library_menu,
            LibraryMenuState::CityPicker {
                province_idx: Some(0),
                city_idx: None,
                page: 0,
                return_to_settings: true
            }
        );

        // Tap cell 0 (石家庄) -> opens county level
        let sjz_rect = app.city_picker_cell_rect(0);
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: sjz_rect.x + sjz_rect.w / 2,
                    y: sjz_rect.y + sjz_rect.h / 2,
                },
                None
            ),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(
            app.library_menu,
            LibraryMenuState::CityPicker {
                province_idx: Some(0),
                city_idx: Some(0),
                page: 0,
                return_to_settings: true
            }
        );

        // Tap cell 0 (石家庄市区) -> selects county
        let county_rect = app.city_picker_cell_rect(0);
        assert_eq!(
            app.handle_event(
                InputEvent::Tap {
                    x: county_rect.x + county_rect.w / 2,
                    y: county_rect.y + county_rect.h / 2,
                },
                None
            ),
            UpdateResult::SetScreensaverCity
        );
        let picked = app.take_pending_screensaver_city().expect("pending city");
        assert_eq!(picked.0, "石家庄");
        assert!((picked.1 - 38.05).abs() < 1e-6);
        assert!((picked.2 - 114.50).abs() < 1e-6);
        assert_eq!(app.screensaver_city, "石家庄");
        assert_eq!(app.library_menu, LibraryMenuState::Settings);

        // Municipality shortcut: 北京 skips level 2 straight to districts,
        // and back goes directly to province list.
        app.library_menu = LibraryMenuState::CityPicker {
            province_idx: None,
            city_idx: None,
            page: 0,
            return_to_settings: true,
        };
        let bj_rect = app.city_picker_cell_rect(1);
        app.handle_event(
            InputEvent::Tap {
                x: bj_rect.x + bj_rect.w / 2,
                y: bj_rect.y + bj_rect.h / 2,
            },
            None,
        );
        assert_eq!(
            app.library_menu,
            LibraryMenuState::CityPicker {
                province_idx: Some(1),
                city_idx: Some(0),
                page: 0,
                return_to_settings: true,
            }
        );
        app.handle_event(InputEvent::Tap { x: 160, y: 60 }, None);
        assert_eq!(
            app.library_menu,
            LibraryMenuState::CityPicker {
                province_idx: None,
                city_idx: None,
                page: 0,
                return_to_settings: true,
            }
        );
    }

    #[test]
    fn top_tap_opens_menus_library_and_reader() {
        // Library: tapping anywhere along the top strip (y < TOP_BAR_H)
        // opens Quick; just below the top bar does not.
        for x in [120, 600, 1100] {
            let mut app = mock_app(Vec::new());
            assert_eq!(
                app.handle_event(InputEvent::Tap { x, y: 60 }, None),
                UpdateResult::Redraw { flashing: false }
            );
            assert_eq!(app.library_menu, LibraryMenuState::Quick);
        }
        let mut app = mock_app(Vec::new());
        assert_eq!(
            app.handle_event(
                InputEvent::Tap { x: 1100, y: TOP_BAR_H + 10 },
                None
            ),
            UpdateResult::None
        );
        assert_eq!(app.library_menu, LibraryMenuState::Closed);
        // Slow top tap (LongPress) opens it too.
        app.handle_event(InputEvent::LongPress { x: 600, y: 60 }, None);
        assert_eq!(app.library_menu, LibraryMenuState::Quick);
        // Back-button area still goes back one layer.
        app.handle_event(InputEvent::Tap { x: 160, y: 60 }, None);
        assert_eq!(app.library_menu, LibraryMenuState::Closed);
        app.handle_event(InputEvent::Tap { x: 1100, y: 60 }, None);
        assert_eq!(app.library_menu, LibraryMenuState::Quick);

        // Reader body: tapping anywhere along the top strip
        // (y < TOP_BAR_H) opens TopBar. Below the strip and the
        // screen center stay inert.
        let mut app = mock_app(Vec::new());
        app.screen = Screen::Reader(mock_session());
        for (x, y) in [(632, TOP_BAR_H + 10), (632, 900)] {
            assert_eq!(
                app.handle_event(InputEvent::Tap { x, y }, None),
                UpdateResult::None,
                "tap ({x},{y}) must not open the reader menu"
            );
            assert!(matches!(
                app.screen,
                Screen::Reader(ReaderSession { menu_state: ReaderMenuState::Closed, .. })
            ));
        }
        for x in [150, 632, 1100] {
            let mut app = mock_app(Vec::new());
            app.screen = Screen::Reader(mock_session());
            app.handle_event(InputEvent::Tap { x, y: 60 }, None);
            assert!(matches!(
                app.screen,
                Screen::Reader(ReaderSession { menu_state: ReaderMenuState::TopBar, .. })
            ));
        }
        let mut app = mock_app(Vec::new());
        app.screen = Screen::Reader(mock_session());
        app.handle_event(InputEvent::Tap { x: 632, y: 60 }, None);
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession { menu_state: ReaderMenuState::TopBar, .. })
        ));
        // Top-middle again closes it.
        app.handle_event(InputEvent::Tap { x: 632, y: 60 }, None);
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession { menu_state: ReaderMenuState::Closed, .. })
        ));
    }

    #[test]
    fn menu_open_first_frame_brightness_step_not_full() {
        // Regression: opening the dropdown flashed the brightness
        // bar full for a frame. Menu open now refreshes only the
        // panel band with GC16 partial (no full-screen flash), and
        // the first frame's step must be the real one, not 20.
        let mut app = mock_app(Vec::new());
        app.set_active_brightness(brightness_level_for_step(5));
        assert_eq!(app.active_brightness_step(), 5);
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 600, y: 60 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(app.library_menu, LibraryMenuState::Quick);
        assert_eq!(app.active_brightness_step(), 5);

        let mut app = mock_app(Vec::new());
        app.set_active_brightness(brightness_level_for_step(5));
        app.screen = Screen::Reader(mock_session());
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 632, y: 60 }, None),
            gc16_full()
        );
        assert_eq!(app.active_brightness_step(), 5);
    }

    #[test]
    fn reader_center_tap_inert_top_middle_opens_brightness_second_row() {
        // Brightness row sits one full row below the title bar.
        assert_eq!(QUICK_MENU_BRIGHTNESS_ROW, 2);
        assert!(quick_menu_brightness_row_y() - TOP_BAR_H >= 100);

        let mut app = mock_app(Vec::new());
        app.set_active_brightness(brightness_level_for_step(10));
        app.screen = Screen::Reader(mock_session());

        // 1) Screen center (middle half x, 35%..65% y): no reaction.
        for (x, y) in [(632, 840), (400, 700), (900, 1000)] {
            assert_eq!(
                app.handle_event(InputEvent::Tap { x, y }, None),
                UpdateResult::None
            );
        }
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession { menu_state: ReaderMenuState::Closed, .. })
        ));
        assert_eq!(app.active_brightness_step(), 10);

        // 2) Top-middle opens the menu; that same touch (x over the
        // brightness bar) must not adjust brightness.
        let (bar_x0, bar_x1) = app.brightness_bar_bounds();
        app.handle_event(
            InputEvent::Tap { x: (bar_x0 + bar_x1) / 2, y: 60 },
            None,
        );
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession { menu_state: ReaderMenuState::TopBar, .. })
        ));
        assert_eq!(app.active_brightness_step(), 10);

        // 3) Brightness row (second row): −, +, and the bar itself.
        let by = quick_menu_brightness_row_y() + 50;
        app.handle_event(
            InputEvent::Tap {
                x: BRIGHTNESS_MINUS_X + OVERLAY_BTN_W / 2,
                y: by,
            },
            None,
        );
        assert_eq!(app.active_brightness_step(), 9, "minus button");
        let plus_x = app.width - MENU_SIDE_MARGIN - OVERLAY_BTN_W / 2;
        app.handle_event(InputEvent::Tap { x: plus_x, y: by }, None);
        assert_eq!(app.active_brightness_step(), 10, "plus button");
        app.handle_event(
            InputEvent::Tap { x: (bar_x0 + bar_x1) / 2, y: by },
            None,
        );
        assert_eq!(app.active_brightness_step(), 11, "bar midpoint cell");

        // First row is night mode now, not brightness: tapping the
        // bar's x there toggles night (preset to the same step, so
        // the active step stays 11) instead of adjusting brightness.
        app.state.night_brightness = brightness_level_for_step(11);
        app.handle_event(
            InputEvent::Tap {
                x: (bar_x0 + bar_x1) / 2,
                y: quick_menu_row_y(QUICK_MENU_NIGHT_ROW) + 50,
            },
            None,
        );
        assert_eq!(app.active_brightness_step(), 11);
        assert!(app.state.night_mode);

        // Library dropdown shares the row order.
        let mut app = mock_app(Vec::new());
        app.set_active_brightness(brightness_level_for_step(10));
        app.library_menu = LibraryMenuState::Quick;
        app.handle_event(
            InputEvent::Tap {
                x: BRIGHTNESS_MINUS_X + OVERLAY_BTN_W / 2,
                y: by,
            },
            None,
        );
        assert_eq!(app.active_brightness_step(), 9);
    }

    #[test]
    fn slow_longpress_acts_as_tap_in_menus_overlay_and_ssh_keyboard() {
        // Library menu open: LongPress on a row and on back.
        let mut app = mock_app(Vec::new());
        app.library_menu = LibraryMenuState::Quick;
        let sort_before = app.state.library_sort;
        app.handle_event(
            InputEvent::LongPress { x: 600, y: TOP_BAR_H + 3 * OVERLAY_ROW_H + 50 },
            None,
        );
        assert_ne!(app.state.library_sort, sort_before);
        app.handle_event(InputEvent::LongPress { x: 160, y: 60 }, None);
        assert_eq!(app.library_menu, LibraryMenuState::Closed);

        // Reader overlay: LongPress on a dropdown row, and in TOC.
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        sess.menu_state = ReaderMenuState::TopBar;
        app.screen = Screen::Reader(sess);
        app.handle_event(
            InputEvent::LongPress { x: 600, y: TOP_BAR_H + 3 * OVERLAY_ROW_H + 50 },
            None,
        );
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession { menu_state: ReaderMenuState::Settings, .. })
        ));
        if let Screen::Reader(ref mut s) = app.screen {
            s.menu_state = ReaderMenuState::Toc { scroll_px: 0 };
        }
        app.handle_event(InputEvent::LongPress { x: 160, y: 60 }, None);
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession { menu_state: ReaderMenuState::Closed, .. })
        ));

        // SSH password keyboard: LongPress types and cancels.
        let mut app = mock_app(Vec::new());
        app.ssh_password_entry = Some(SshPasswordEntry {
            first: String::new(),
            current: String::new(),
            confirming: false,
            uppercase: false,
            error: None,
        });
        app.handle_event(InputEvent::LongPress { x: 110, y: 554 }, None);
        assert_eq!(app.ssh_password_entry.as_ref().unwrap().current, "q");
        app.handle_event(InputEvent::LongPress { x: 120, y: 1042 }, None);
        assert!(app.ssh_password_entry.is_none());
    }

    #[test]
    fn brightness_snap_written_back_and_no_change_skips_save() {
        // App::new snaps both stored levels (15 -> 16, 9 -> 10).
        let mut state = AppState::default();
        state.day_brightness = 15;
        state.night_brightness = 9;
        state.night_mode = false;
        let mut app = App::new(
            1264, 1680, Vec::new(), state, None,
            DictEngine::open_default(), AiConfig::default(), AiCache::default(), None,
        );
        assert_eq!(app.state.day_brightness, snap_brightness(15));
        assert_eq!(app.state.night_brightness, snap_brightness(9));
        assert_eq!(app.frontlight, app.state.day_brightness);

        // toggle_night_mode writes snapped values back too.
        app.state.day_brightness = 15;
        app.state.night_brightness = 9;
        app.toggle_night_mode();
        assert!(app.state.night_mode);
        assert_eq!(app.state.day_brightness, snap_brightness(15));
        assert_eq!(app.state.night_brightness, snap_brightness(9));
        assert_eq!(app.frontlight, app.state.night_brightness);

        // Display-settings night switch goes through the same path.
        app.state.day_brightness = 15;
        app.state.night_brightness = 9;
        app.library_menu = LibraryMenuState::DisplaySettings;
        app.handle_event(InputEvent::Tap { x: 1150, y: TOP_BAR_H + 300 }, None);
        assert!(!app.state.night_mode);
        assert_eq!(app.state.day_brightness, snap_brightness(15));
        assert_eq!(app.state.night_brightness, snap_brightness(9));
        assert_eq!(app.frontlight, app.state.day_brightness);

        // Unchanged brightness: no save_state (file not recreated).
        let dir = std::env::temp_dir().join(format!("easydu-bright-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("state.json");
        let mut app = App::new(
            1264, 1680, Vec::new(), AppState::default(), Some(path.clone()),
            DictEngine::open_default(), AiConfig::default(), AiCache::default(), None,
        );
        app.set_active_brightness(brightness_level_for_step(10));
        assert!(path.exists(), "changed brightness saves");
        fs::remove_file(&path).unwrap();
        app.set_active_brightness(brightness_level_for_step(10));
        assert!(!path.exists(), "unchanged brightness must not save");
        app.adjust_active_brightness_step(0);
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn display_step_label_clears_plus_button_and_zero_chapter_guard() {
        // 32px label above the 72px button: no vertical overlap,
        // for both the main (btn_y = TOP+114) and night rows.
        for btn_y in [TOP_BAR_H + 114, TOP_BAR_H + 414] {
            let label_y = brightness_step_label_y(btn_y);
            assert!(label_y + 32 <= btn_y, "label {label_y} overlaps button {btn_y}");
        }
        assert_eq!(clamp_chapter_idx(0, 0), None);
        assert_eq!(clamp_chapter_idx(5, 0), None);
        assert_eq!(clamp_chapter_idx(5, 3), Some(2));
        assert_eq!(clamp_chapter_idx(1, 3), Some(1));
    }

    #[test]
    fn brightness_steps_monotonic_roundtrip_and_restore_snaps() {
        // Every step maps to a distinct, increasing device level
        // and back to the same step (no dead/duplicated cells).
        let mut prev = 0;
        for step in 1..=BRIGHTNESS_STEPS {
            let level = brightness_level_for_step(step);
            assert!(level > prev, "step {step} level {level} not > {prev}");
            assert_eq!(brightness_step(level), step);
            prev = level;
        }
        assert_eq!(brightness_level_for_step(1), 1);
        assert_eq!(brightness_level_for_step(20), device::FRONTLIGHT_MAX);
        assert_eq!(brightness_step(0), 1);
        assert_eq!(brightness_step(255), 20);
        // Tap fraction: cell tapped is the step shown, edges clamp.
        assert_eq!(brightness_step_from_frac(0.0), 1);
        assert_eq!(brightness_step_from_frac(0.049), 1);
        assert_eq!(brightness_step_from_frac(0.05), 2);
        assert_eq!(brightness_step_from_frac(0.999), 20);
        assert_eq!(brightness_step_from_frac(1.0), 20);
        assert_eq!(brightness_step_from_frac(-1.0), 1);
        assert_eq!(brightness_step_from_frac(2.0), 20);
        // Wake restore snaps 0/unsnapped levels onto the grid.
        let mut app = mock_app(Vec::new());
        app.restore_frontlight(0);
        assert_eq!(app.frontlight, 1);
        app.restore_frontlight(7);
        assert_eq!(app.frontlight, snap_brightness(7));
        assert_eq!(brightness_step(app.frontlight), brightness_step(7));
    }

    #[test]
    fn page_cache_key_includes_file_fingerprint() {
        let app = mock_app(Vec::new());
        let dir = std::env::temp_dir().join(format!("easydu-pagekey-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("book.epub");
        fs::write(&path, b"12345").unwrap();
        let k1 = app.page_cache_key("book", &path);
        fs::write(&path, b"123456789").unwrap();
        let k2 = app.page_cache_key("book", &path);
        assert_ne!(k1, k2, "replaced EPUB must invalidate page counts");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn page_counts_not_cached_when_chapter_load_fails() {
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        // Chapter 1 cannot load (mock path does not exist).
        sess.book.spine = vec!["ch1.xhtml".to_string(), "ch2.xhtml".to_string()];
        app.screen = Screen::Reader(sess);
        app.ensure_book_page_counts(None);
        // Cache miss defers the layout (notice first); counts are
        // not computed synchronously inside the event handler.
        assert!(app.page_counts_pending());
        if let Screen::Reader(ref s) = app.screen {
            assert!(s.book_page_counts.is_none());
        }
        app.compute_pending_page_counts(None);
        assert!(!app.page_counts_pending());
        assert!(app.page_cache.is_empty(), "failed load must not write pagecache");
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.book_page_counts.as_ref().map(|c| c.len()), Some(2));
        } else {
            panic!("expected Reader screen");
        }
    }

    #[test]
    fn toc_item_book_page_uses_cached_offsets_for_other_chapters_and_reflow_invalidates() {
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        sess.chapter_idx = 0;
        sess.book.spine = vec!["ch1.xhtml".to_string(), "ch2.xhtml".to_string()];
        let s1 = TocItem {
            title: "Section 1".to_string(),
            chapter_idx: 1,
            anchor: Some("s1".to_string()),
            level: 1,
        };
        let s2 = TocItem {
            title: "Section 2".to_string(),
            chapter_idx: 1,
            anchor: Some("s2".to_string()),
            level: 1,
        };
        sess.book.toc = vec![s1.clone(), s2.clone()];
        sess.book_page_counts = Some(vec![5, 10]);
        sess.book_toc_offsets = Some(vec![2, 7]);
        assert_eq!(App::toc_item_book_page(&sess, 0, &s1), 8);
        assert_eq!(App::toc_item_book_page(&sess, 1, &s2), 13);

        app.screen = Screen::Reader(sess);
        app.reflow_current_chapter(None);
        if let Screen::Reader(ref s) = app.screen {
            assert!(s.book_page_counts.is_none());
            assert!(s.book_toc_offsets.is_none());
        } else {
            panic!("expected Reader screen");
        }
    }

    #[test]
    fn reader_top_longpress_does_not_open_menu_and_card_close_avoids_flash() {
        let mut app = mock_app(Vec::new());
        app.screen = Screen::Reader(mock_session());

        // LongPress at the top line (y < TOP_BAR_H) must NOT open the menu.
        app.handle_event(InputEvent::LongPress { x: 400, y: 70 }, None);
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::Closed,
                selection: Some(_),
                ..
            })
        ));

        // Tap at the same top strip (when not selecting) still opens the dropdown menu.
        let mut app = mock_app(Vec::new());
        app.screen = Screen::Reader(mock_session());
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 400, y: 70 }, None),
            gc16_full()
        );
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession {
                menu_state: ReaderMenuState::TopBar,
                ..
            })
        ));

        // Closing the word card uses non-flashing Gc16Partial.
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        sess.word_card = Some(WordCard {
            hit: WordHit {
                word: "hello".to_string(),
                line_y: 200,
                line_height: 58,
                x0: 100,
                x1: 200,
                sentence: "hello world".to_string(),
                context_before: String::new(),
                context_after: String::new(),
                excerpt_before: String::new(),
                excerpt_after: "world".to_string(),
            },
            dict: LookupResult {
                query: "hello".to_string(),
                headword: "hello".to_string(),
                source_name: String::new(),
                relation_label: None,
                root_word: None,
                root_pos: None,
                root_lines: Vec::new(),
                phonetic: None,
                lines: Vec::new(),
                found: false,
            },
            mode: CardMode::LocalDict,
            local_scroll: 0,
            local_max_scroll: 0,
            ai_text: None,
            ai_error: None,
            ai_cached: false,
            ai_scroll: 0,
            ai_max_scroll: 0,
            ai_body_top: 0,
            ai_body_h: 0,
            drag_state: None,
        });
        app.screen = Screen::Reader(sess);
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 10, y: 10 }, None),
            UpdateResult::Redraw { flashing: false }
        );
    }

    #[test]
    fn review_regression_scrollbar_toggle_city_picker_and_drag_escape() {
        let mut app = mock_app(Vec::new());

        // 1. draw_scrollbar must not panic when track height < 56.
        let mut canvas = Canvas::new(1264, 1680);
        let rect = CardRect {
            x: 100,
            y: 100,
            w: 1000,
            h: 200,
        };
        app.draw_scrollbar(&mut canvas, &rect, 100, 145, 0, 500);

        // 2. City picker row 6 bottom must not overlap footer_top.
        let row6 = app.city_picker_cell_rect(CITY_PICKER_ROWS * CITY_PICKER_COLS - 1);
        let footer_top = TOP_BAR_H + CITY_PICKER_H - CITY_PICKER_FOOTER_H;
        assert!(
            row6.y + row6.h <= footer_top,
            "row6 bottom {} > footer_top {footer_top}",
            row6.y + row6.h
        );

        // 3. Night-mode toggle left edge (x = 990) must toggle night mode.
        let mut sess = mock_session();
        sess.menu_state = ReaderMenuState::DisplaySettings;
        app.screen = Screen::Reader(sess);
        let before_night = app.state.night_mode;
        let _ = app.handle_event(InputEvent::Tap { x: 990, y: TOP_BAR_H + 300 }, None);
        assert_ne!(app.state.night_mode, before_night);

        // 4. SelectionPhase::Dragging escapes on KeyNextPage / Tap.
        let mut sess2 = mock_session();
        sess2.selection = Some(TextSelection {
            anchor: TextPos {
                page_idx: 0,
                line_idx: 0,
                word_idx: 0,
            },
            end: TextPos {
                page_idx: 0,
                line_idx: 0,
                word_idx: 1,
            },
            anchor_xy: (100, 100),
            phase: SelectionPhase::Dragging,
            selected_text: String::new(),
            context: String::new(),
            before_context: String::new(),
            after_context: String::new(),
            scroll_y_px: 0,
            allow_corner_scroll: false,
            was_in_corner: false,
            translate_text: None,
            translate_error: None,
            translate_cached: false,
            explain_text: None,
            explain_error: None,
            explain_cached: false,
            scroll: 0,
            max_scroll: 0,
            body_top: 0,
            body_h: 0,
            drag_state: None,
        });
        app.screen = Screen::Reader(sess2);
        let res = app.handle_event(InputEvent::KeyNextPage, None);
        assert_eq!(res, UpdateResult::Redraw { flashing: false });
        if let Screen::Reader(ref s) = app.screen {
            assert!(s.selection.is_none(), "dragging state must clear on escape");
        } else {
            panic!("expected Reader screen");
        }
    }

    #[test]
    fn async_ai_cancel_and_stale_response_guard() {
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        let pos = TextPos {
            page_idx: 0,
            line_idx: 0,
            word_idx: 0,
        };
        sess.selection = Some(TextSelection {
            anchor: pos,
            end: pos,
            anchor_xy: (100, 100),
            phase: SelectionPhase::Loading(PassageAiKind::Translate),
            selected_text: "hello world".to_string(),
            context: "hello world context".to_string(),
            before_context: String::new(),
            after_context: String::new(),
            scroll_y_px: 0,
            allow_corner_scroll: false,
            was_in_corner: false,
            translate_text: None,
            translate_error: None,
            translate_cached: false,
            explain_text: None,
            explain_error: None,
            explain_cached: false,
            scroll: 0,
            max_scroll: 0,
            body_top: 0,
            body_h: 0,
            drag_state: None,
        });
        app.screen = Screen::Reader(sess);
        let req = app.pending_ai_request().expect("pending request");
        assert!(req.request_id > 0);

        // Cancel via KeyPrevPage while loading.
        let res = app.handle_event(InputEvent::KeyPrevPage, None);
        assert_eq!(res, UpdateResult::Redraw { flashing: false });
        if let Screen::Reader(ref s) = app.screen {
            assert!(s.selection.is_none());
        } else {
            panic!("expected Reader screen");
        }

        // Stale response must NOT reopen UI, but still caches Ok text.
        let applied = app.finish_ai_request(
            req.request_id,
            req.cache_key.clone(),
            Ok("你好世界".into()),
        );
        assert!(!applied, "stale response must not apply to UI");
        assert_eq!(app.ai_cache.get(&req.cache_key), Some("你好世界"));
    }

    #[test]
    fn swap_page_keys_toggles_in_settings_and_swaps_reader_keys_only() {
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        let page0 = sess.pages[0].clone();
        sess.pages = vec![page0.clone(), page0.clone(), page0];
        sess.menu_state = ReaderMenuState::Settings;
        app.screen = Screen::Reader(sess);

        // Toggle row 4 (swap_page_keys) on via right side tap.
        let row4_y = TOP_BAR_H + 104 + 4 * OVERLAY_ROW_H + 40;
        let res = app.handle_event(InputEvent::Tap { x: 1100, y: row4_y }, None);
        assert_eq!(res, UpdateResult::Redraw { flashing: false });
        assert!(app.state.swap_page_keys);

        // Close settings menu.
        if let Screen::Reader(ref mut s) = app.screen {
            s.menu_state = ReaderMenuState::Closed;
            s.page_idx = 1;
        }

        // KeyPrevPage advances page when swapped; KeyNextPage goes back.
        let _ = app.handle_event(InputEvent::KeyPrevPage, None);
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.page_idx, 2);
        }
        let _ = app.handle_event(InputEvent::KeyNextPage, None);
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.page_idx, 1);
        }

        // Swipes stay natural (SwipeLeft -> next, SwipeRight -> prev).
        let _ = app.handle_event(InputEvent::SwipeLeft, None);
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.page_idx, 2);
        }
        let _ = app.handle_event(InputEvent::SwipeRight, None);
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.page_idx, 1);
        }
    }

    #[test]
    fn jump_back_restores_saved_position_and_clears() {
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        let page0 = sess.pages[0].clone();
        sess.pages = vec![page0.clone(), page0.clone(), page0];
        sess.page_idx = 2;
        sess.jump_back = Some((0, 0));
        sess.menu_state = ReaderMenuState::TopBar;
        app.screen = Screen::Reader(sess);

        let (jx0, jx1) = app.reader_jump_back_bounds();
        let res = app.handle_event(
            InputEvent::Tap {
                x: (jx0 + jx1) / 2,
                y: TOP_BAR_H / 2,
            },
            None,
        );
        assert_eq!(res, UpdateResult::Redraw { flashing: false });
        if let Screen::Reader(ref s) = app.screen {
            assert_eq!(s.page_idx, 0);
            assert!(s.jump_back.is_none());
            assert_eq!(s.menu_state, ReaderMenuState::Closed);
        } else {
            panic!("expected Reader screen");
        }
    }

    #[test]
    fn footer_status_toggle_in_reader_settings() {
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        sess.menu_state = ReaderMenuState::Settings;
        app.screen = Screen::Reader(sess);
        assert!(!app.state.show_footer_status);

        let row5_y = TOP_BAR_H + 104 + 5 * OVERLAY_ROW_H + 40;
        let res = app.handle_event(InputEvent::Tap { x: 1100, y: row5_y }, None);
        assert_eq!(res, UpdateResult::Redraw { flashing: false });
        assert!(app.state.show_footer_status);
    }

    #[test]
    fn wifi_toggle_in_reader_and_library_quick_menu() {
        let mut app = mock_app(Vec::new());
        app.wifi_enabled = Some(false);
        app.library_menu = LibraryMenuState::Quick;
        let wifi_y = quick_menu_row_y(QUICK_MENU_WIFI_ROW) + 50;
        let res = app.handle_event(InputEvent::Tap { x: 1100, y: wifi_y }, None);
        assert_eq!(res, UpdateResult::Redraw { flashing: false });
        assert_eq!(app.wifi_enabled, Some(true));

        let mut sess = mock_session();
        sess.menu_state = ReaderMenuState::TopBar;
        app.screen = Screen::Reader(sess);
        let res = app.handle_event(InputEvent::Tap { x: 1100, y: wifi_y }, None);
        assert_eq!(res, UpdateResult::Redraw { flashing: false });
        assert_eq!(app.wifi_enabled, Some(false));
    }

    #[test]
    fn passage_explain_exact_term_hit_is_zero_token_and_increments_hits() {
        let mut app = mock_app(Vec::new());
        let sess = mock_session();
        let book_key = sess.book.key.clone();
        app.term_cache.upsert(TermEntry {
            term: "bite the bullet".to_string(),
            scope: "g".to_string(),
            book_key: None,
            meaning: "硬着头皮扛下去".to_string(),
            hits: 1,
        });
        let pos = TextPos {
            page_idx: 0,
            line_idx: 0,
            word_idx: 0,
        };
        let mut sess = sess;
        sess.selection = Some(TextSelection {
            anchor: pos,
            end: pos,
            anchor_xy: (100, 100),
            phase: SelectionPhase::ActionBar,
            selected_text: "“Bite the bullet!”".to_string(),
            context: String::new(),
            before_context: String::new(),
            after_context: String::new(),
            scroll_y_px: 0,
            allow_corner_scroll: false,
            was_in_corner: false,
            translate_text: None,
            translate_error: None,
            translate_cached: false,
            explain_text: None,
            explain_error: None,
            explain_cached: false,
            scroll: 0,
            max_scroll: 0,
            body_top: 0,
            body_h: 0,
            drag_state: None,
        });
        app.screen = Screen::Reader(sess);

        let res = app.trigger_passage_ai(PassageAiKind::Explain);
        assert_eq!(res, UpdateResult::Redraw { flashing: false });
        assert!(app.pending_ai_request().is_none());

        let (_, entry) = app
            .term_cache
            .get_exact_term(&book_key, "bite the bullet")
            .unwrap();
        assert_eq!(entry.hits, 2);

        if let Screen::Reader(ref s) = app.screen {
            let sel = s.selection.as_ref().unwrap();
            assert_eq!(sel.phase, SelectionPhase::ResultCard(PassageAiKind::Explain));
            assert!(sel.explain_cached);
            assert_eq!(
                sel.explain_text.as_deref(),
                Some("# 特殊词与用语\n- **bite the bullet**：硬着头皮扛下去")
            );
        } else {
            panic!("expected Reader screen");
        }
    }

    #[test]
    fn passage_explain_finish_strips_mem_appends_only_old_terms_and_keeps_translate_cache_clean() {
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        let book_key = sess.book.key.clone();
        app.term_cache.upsert(TermEntry {
            term: "cold shoulder".to_string(),
            scope: "b".to_string(),
            book_key: Some(book_key.clone()),
            meaning: "刻意冷落".to_string(),
            hits: 0,
        });
        let pos = TextPos {
            page_idx: 0,
            line_idx: 0,
            word_idx: 0,
        };
        let selected = "She gave him the cold shoulder and bit the bullet.".to_string();
        sess.selection = Some(TextSelection {
            anchor: pos,
            end: pos,
            anchor_xy: (100, 100),
            phase: SelectionPhase::Loading(PassageAiKind::Explain),
            selected_text: selected.clone(),
            context: "old ctx".to_string(),
            before_context: "Prev text.".to_string(),
            after_context: "Next text.".to_string(),
            scroll_y_px: 0,
            allow_corner_scroll: false,
            was_in_corner: false,
            translate_text: None,
            translate_error: None,
            translate_cached: false,
            explain_text: None,
            explain_error: None,
            explain_cached: false,
            scroll: 0,
            max_scroll: 0,
            body_top: 0,
            body_h: 0,
            drag_state: None,
        });
        app.screen = Screen::Reader(sess);

        let req = app.pending_ai_request().expect("explain request");
        assert_eq!(req.kind, AiRequestKind::PassageExplain);
        assert_eq!(req.before_context, "Prev text.");
        assert_eq!(req.after_context, "Next text.");
        assert_eq!(req.cached_terms, vec!["cold shoulder".to_string()]);

        let raw_reply = "\
# 直译
她给了他冷肩膀并咬了子弹。

# 解读
- **它到底在说什么**：她故意冷落他，但他还是硬着头皮撑了下来。
- **为什么这么说**：两个意象并排，语气利落。
- **前后照应**：为后面两人摊牌做铺垫。
- **特殊词与用语**：**bite the bullet** 硬着头皮扛下去。

MEM: bite the bullet | g | 硬着头皮扛下去";

        assert!(app.finish_ai_request(req.request_id, req.cache_key.clone(), Ok(raw_reply.to_string())));

        // New term saved to term_cache; pre-matched old term hits incremented.
        assert!(app
            .term_cache
            .get_exact_term(&book_key, "bite the bullet")
            .is_some());
        assert_eq!(
            app.term_cache
                .get_exact_term(&book_key, "cold shoulder")
                .unwrap()
                .1
                .hits,
            1
        );

        // Translate cache must NOT be polluted by literal translation.
        let t_key = AiCache::make_key(&book_key, PASSAGE_TRANSLATE_CACHE_TAG, &selected);
        assert!(app.ai_cache.get(&t_key).is_none());
        assert!(app.ai_cache.get(&req.cache_key).is_some());

        if let Screen::Reader(ref s) = app.screen {
            let text = s
                .selection
                .as_ref()
                .unwrap()
                .explain_text
                .as_deref()
                .unwrap();
            assert!(!text.contains("MEM:"));
            assert!(text.contains("# 已记词条\n- **cold shoulder**：刻意冷落"));
            // Newly extracted term must NOT be duplicated in a second section.
            assert_eq!(text.matches("硬着头皮扛下去").count(), 1);
        } else {
            panic!("expected Reader screen");
        }
    }

    #[test]
    fn record_progress_preserves_offset_within_multipage_paragraph() {
        let mut app = mock_app(Vec::new());
        let mut sess = mock_session();
        let long_text = (0..1200)
            .map(|i| format!("token{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        sess.paragraphs = vec![Paragraph {
            text: long_text,
            is_heading: false,
            heading_level: 0,
            anchors: Vec::new(),
            image_path: None,
        }];
        sess.pages = app.layout_paragraphs(&sess.paragraphs, None);
        assert!(
            sess.pages.len() >= 2,
            "expected multi-page paragraph, got {} pages",
            sess.pages.len()
        );
        sess.page_idx = 1;
        let book_key = sess.book.key.clone();
        let pages_snapshot = sess.pages.clone();
        let expected_offset = sess.pages[1].lines[0].para_byte_start;
        assert!(expected_offset > 0);
        app.screen = Screen::Reader(sess);

        app.record_current_progress();

        let saved = app
            .state
            .get_progress(&book_key)
            .expect("progress should be saved");
        assert_eq!(saved.para_idx, 0);
        assert_eq!(saved.para_byte_offset, expected_offset);
        assert_eq!(
            page_for_para_offset(&pages_snapshot, saved.para_idx, saved.para_byte_offset),
            1
        );
    }
}
