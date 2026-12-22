use crate::display::canvas::{Canvas, FontSet};
use crate::epub::{BookEntry, EpubBook, Paragraph};
use crate::input::evdev::InputEvent;
use crate::reader::{page_for_para, paginate_chapter, paginate_chapter_with_measure, Page};
use crate::state::{AppState, BookProgress, LayoutSettings};
use std::path::PathBuf;

const COLOR_WHITE: u8 = 255;
const COLOR_BLACK: u8 = 0;
const COLOR_DARK: u8 = 48;
const COLOR_GRAY: u8 = 120;
const COLOR_LIGHT_GRAY: u8 = 210;
const COLOR_SOFT_BG: u8 = 242;

const TOP_BAR_H: i32 = 136;
const LIB_FOOTER_H: i32 = 96;
const READER_FOOTER_H: i32 = 86;
const READER_TOP_PAD: i32 = 56;
const READER_BOTTOM_PAD: i32 = 24;
const LIB_SIDE_MARGIN: i32 = 76;

const LIB_CARD_START_Y: i32 = 196;
const LIB_CARD_H: i32 = 186;
const LIB_CARD_GAP: i32 = 24;
const BOOKS_PER_PAGE: usize = 6;

const EXIT_BTN_W: i32 = 210;
const BACK_BTN_W: i32 = 210;
const CLOSE_BTN_W: i32 = 190;

const OVERLAY_PANEL_H: i32 = 420;
const OVERLAY_ROW_H: i32 = 110;
const OVERLAY_BTN_W: i32 = 140;
const OVERLAY_BTN_H: i32 = 80;
const OVERLAY_VAL_W: i32 = 180;

const FULL_REFRESH_EVERY_TURNS: u32 = 6;

pub struct ReaderSession {
    pub book: EpubBook,
    pub chapter_idx: usize,
    pub paragraphs: Vec<Paragraph>,
    pub pages: Vec<Page>,
    pub page_idx: usize,
    pub show_menu: bool,
}

pub enum Screen {
    Library { page_idx: usize },
    Reader(ReaderSession),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateResult {
    None,
    Redraw { flashing: bool },
    Exit,
}

pub struct App {
    pub screen: Screen,
    pub width: i32,
    pub height: i32,
    pub books: Vec<BookEntry>,
    pub state: AppState,
    state_path: Option<PathBuf>,
    pub error_banner: Option<String>,
    turns_since_full_refresh: u32,
}

impl App {
    pub fn new(
        width: i32,
        height: i32,
        books: Vec<BookEntry>,
        state: AppState,
        state_path: Option<PathBuf>,
    ) -> Self {
        Self {
            screen: Screen::Library { page_idx: 0 },
            width,
            height,
            books,
            state,
            state_path,
            error_banner: None,
            turns_since_full_refresh: 0,
        }
    }

    pub fn handle_event(&mut self, event: InputEvent, fonts: Option<&FontSet>) -> UpdateResult {
        match self.screen {
            Screen::Library { .. } => self.handle_library(event, fonts),
            Screen::Reader(_) => self.handle_reader(event, fonts),
        }
    }

    fn save_state(&self) {
        if let Some(ref path) = self.state_path {
            if let Err(err) = self.state.save(path) {
                eprintln!("[easydu] warning: failed saving state: {err}");
            }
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
            InputEvent::Tap { x, y } => {
                // Top-right [ 退出 ] button
                if y < TOP_BAR_H && x >= self.width - LIB_SIDE_MARGIN - EXIT_BTN_W {
                    self.save_state();
                    return UpdateResult::Exit;
                }

                // Book cards
                let start = cur_page * BOOKS_PER_PAGE;
                let end = (start + BOOKS_PER_PAGE).min(self.books.len());
                for (slot, idx) in (start..end).enumerate() {
                    let card_y = LIB_CARD_START_Y + slot as i32 * (LIB_CARD_H + LIB_CARD_GAP);
                    if y >= card_y
                        && y <= card_y + LIB_CARD_H
                        && x >= LIB_SIDE_MARGIN
                        && x <= self.width - LIB_SIDE_MARGIN
                    {
                        return self.open_book(idx, fonts);
                    }
                }
                UpdateResult::None
            }
        }
    }

    fn open_book(&mut self, book_idx: usize, fonts: Option<&FontSet>) -> UpdateResult {
        let entry = &self.books[book_idx];
        let book = match EpubBook::open(&entry.path) {
            Ok(b) => b,
            Err(err) => {
                eprintln!("[easydu] open book failed ({}): {err}", entry.path.display());
                self.error_banner = Some(format!("打开失败：{err}"));
                return UpdateResult::Redraw { flashing: false };
            }
        };

        let (chapter_idx, para_idx) = match self.state.get_progress(&book.key) {
            Some(p) => (p.chapter_idx.min(book.chapter_count() - 1), p.para_idx),
            None => (0, 0),
        };

        let paragraphs = match book.load_chapter(chapter_idx) {
            Ok(p) => p,
            Err(err) => {
                eprintln!("[easydu] load chapter failed: {err}");
                self.error_banner = Some(format!("章节读取失败：{err}"));
                return UpdateResult::Redraw { flashing: false };
            }
        };

        let pages = self.layout_paragraphs(&paragraphs, fonts);
        let page_idx = page_for_para(&pages, para_idx);

        self.error_banner = None;
        self.turns_since_full_refresh = 0;
        self.screen = Screen::Reader(ReaderSession {
            book,
            chapter_idx,
            paragraphs,
            pages,
            page_idx,
            show_menu: false,
        });
        self.record_current_progress();
        UpdateResult::Redraw { flashing: true }
    }

    fn layout_paragraphs(&self, paragraphs: &[Paragraph], fonts: Option<&FontSet>) -> Vec<Page> {
        let body_top = READER_TOP_PAD;
        let body_height = self.height - READER_TOP_PAD - READER_FOOTER_H - READER_BOTTOM_PAD;
        let body_width = self.width - self.state.settings.side_margin * 2;
        match fonts {
            Some(f) => paginate_chapter(
                paragraphs,
                body_top,
                body_height,
                body_width,
                &self.state.settings,
                f,
            ),
            None => paginate_chapter_with_measure(
                paragraphs,
                body_top,
                body_height,
                body_width,
                &self.state.settings,
                |s, sz| s.chars().count() as f32 * sz * 0.55,
            ),
        }
    }

    fn compute_percent(chapter_idx: usize, chapter_count: usize, page_idx: usize, page_count: usize) -> u8 {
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

    fn record_current_progress(&mut self) {
        let Screen::Reader(ref s) = self.screen else {
            return;
        };
        let para_idx = s
            .pages
            .get(s.page_idx)
            .map(|p| p.first_para_idx)
            .unwrap_or(0);
        let percent = Self::compute_percent(
            s.chapter_idx,
            s.book.chapter_count(),
            s.page_idx,
            s.pages.len(),
        );
        let key = s.book.key.clone();
        self.state.set_progress(
            key,
            BookProgress {
                chapter_idx: s.chapter_idx,
                para_idx,
                percent,
            },
        );
        self.save_state();
    }

    fn handle_reader(&mut self, event: InputEvent, fonts: Option<&FontSet>) -> UpdateResult {
        let show_menu = match self.screen {
            Screen::Reader(ref s) => s.show_menu,
            _ => return UpdateResult::None,
        };

        if show_menu {
            return self.handle_reader_overlay(event, fonts);
        }

        match event {
            InputEvent::KeyPrevPage | InputEvent::SwipeRight => self.reader_prev_page(fonts),
            InputEvent::KeyNextPage | InputEvent::SwipeLeft => self.reader_next_page(fonts),
            InputEvent::Tap { x, y } => {
                if y < 140 || (x >= self.width / 3 && x < (self.width * 2) / 3) {
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.show_menu = true;
                    }
                    UpdateResult::Redraw { flashing: false }
                } else if x < self.width / 3 {
                    self.reader_prev_page(fonts)
                } else {
                    self.reader_next_page(fonts)
                }
            }
        }
    }

    fn handle_reader_overlay(
        &mut self,
        event: InputEvent,
        fonts: Option<&FontSet>,
    ) -> UpdateResult {
        let InputEvent::Tap { x, y } = event else {
            // Physical keys dismiss menu and turn page normally.
            if let Screen::Reader(ref mut s) = self.screen {
                s.show_menu = false;
            }
            return match event {
                InputEvent::KeyPrevPage => self.reader_prev_page(fonts),
                InputEvent::KeyNextPage => self.reader_next_page(fonts),
                _ => UpdateResult::Redraw { flashing: true },
            };
        };

        // Top bar buttons
        if y < TOP_BAR_H {
            if x < LIB_SIDE_MARGIN + BACK_BTN_W + 20 {
                self.record_current_progress();
                self.screen = Screen::Library { page_idx: 0 };
                self.turns_since_full_refresh = 0;
                return UpdateResult::Redraw { flashing: true };
            }
            if x >= self.width - LIB_SIDE_MARGIN - CLOSE_BTN_W - 20 {
                if let Screen::Reader(ref mut s) = self.screen {
                    s.show_menu = false;
                }
                return UpdateResult::Redraw { flashing: true };
            }
            return UpdateResult::None;
        }

        let panel_y = self.height - OVERLAY_PANEL_H;
        // Tapping the middle area dismisses the overlay
        if y < panel_y {
            if let Screen::Reader(ref mut s) = self.screen {
                s.show_menu = false;
            }
            return UpdateResult::Redraw { flashing: true };
        }

        // Settings panel buttons: [ - ] value [ + ]
        let plus_x1 = self.width - LIB_SIDE_MARGIN;
        let plus_x0 = plus_x1 - OVERLAY_BTN_W;
        let minus_x1 = plus_x0 - OVERLAY_VAL_W;
        let minus_x0 = minus_x1 - OVERLAY_BTN_W;

        let row_idx = (y - (panel_y + 42)).div_euclid(OVERLAY_ROW_H);
        let changed = if (0..3).contains(&row_idx) && y >= panel_y + 42 {
            let delta_sign = if x >= minus_x0 && x <= minus_x1 {
                Some(-1)
            } else if x >= plus_x0 && x <= plus_x1 {
                Some(1)
            } else {
                None
            };
            if let Some(sign) = delta_sign {
                match row_idx {
                    0 => self
                        .state
                        .settings
                        .adjust_font_size(sign as f32 * LayoutSettings::FONT_SIZE_STEP),
                    1 => self
                        .state
                        .settings
                        .adjust_line_height(sign as f32 * LayoutSettings::LINE_HEIGHT_STEP),
                    2 => self
                        .state
                        .settings
                        .adjust_margin(sign * LayoutSettings::MARGIN_STEP),
                    _ => false,
                }
            } else {
                false
            }
        } else {
            false
        };

        if changed {
            self.reflow_current_chapter(fonts);
            self.record_current_progress();
            UpdateResult::Redraw { flashing: false }
        } else {
            UpdateResult::None
        }
    }

    fn reflow_current_chapter(&mut self, fonts: Option<&FontSet>) {
        let (paragraphs, old_para) = match self.screen {
            Screen::Reader(ref s) => {
                let para = s
                    .pages
                    .get(s.page_idx)
                    .map(|p| p.first_para_idx)
                    .unwrap_or(0);
                (s.paragraphs.clone(), para)
            }
            _ => return,
        };
        let new_pages = self.layout_paragraphs(&paragraphs, fonts);
        let new_page_idx = page_for_para(&new_pages, old_para);
        if let Screen::Reader(ref mut s) = self.screen {
            s.pages = new_pages;
            s.page_idx = new_page_idx;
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
                Screen::Reader(ref s) => s.book.load_chapter(target_ch),
                _ => return UpdateResult::None,
            };
            match loaded {
                Ok(paras) => {
                    let pages = self.layout_paragraphs(&paras, fonts);
                    let last = pages.len().saturating_sub(1);
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.chapter_idx = target_ch;
                        s.paragraphs = paras;
                        s.pages = pages;
                        s.page_idx = last;
                    }
                    self.record_current_progress();
                    let flashing = self.next_turn_flashing();
                    UpdateResult::Redraw { flashing }
                }
                Err(err) => {
                    eprintln!("[easydu] prev chapter load failed: {err}");
                    UpdateResult::None
                }
            }
        } else {
            self.record_current_progress();
            let flashing = self.next_turn_flashing();
            UpdateResult::Redraw { flashing }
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
                Screen::Reader(ref s) => s.book.load_chapter(target_ch),
                _ => return UpdateResult::None,
            };
            match loaded {
                Ok(paras) => {
                    let pages = self.layout_paragraphs(&paras, fonts);
                    if let Screen::Reader(ref mut s) = self.screen {
                        s.chapter_idx = target_ch;
                        s.paragraphs = paras;
                        s.pages = pages;
                        s.page_idx = 0;
                    }
                    self.record_current_progress();
                    let flashing = self.next_turn_flashing();
                    UpdateResult::Redraw { flashing }
                }
                Err(err) => {
                    eprintln!("[easydu] next chapter load failed: {err}");
                    UpdateResult::None
                }
            }
        } else {
            self.record_current_progress();
            let flashing = self.next_turn_flashing();
            UpdateResult::Redraw { flashing }
        }
    }

    pub fn render(&self, canvas: &mut Canvas, fonts: &FontSet) {
        canvas.clear(COLOR_WHITE);
        match self.screen {
            Screen::Library { page_idx } => self.render_library(canvas, fonts, page_idx),
            Screen::Reader(ref s) => self.render_reader(canvas, fonts, s),
        }
    }

    fn render_library(&self, canvas: &mut Canvas, fonts: &FontSet, page_idx: usize) {
        // Top bar
        canvas.draw_text_line(fonts, LIB_SIDE_MARGIN, 46, "EasyDu", 46.0, COLOR_BLACK);
        let btn_x = self.width - LIB_SIDE_MARGIN - EXIT_BTN_W;
        canvas.draw_rect_border(btn_x, 32, EXIT_BTN_W, 72, 3, COLOR_BLACK);
        canvas.draw_text_centered(fonts, btn_x, 32, EXIT_BTN_W, 72, "退出", 34.0, COLOR_BLACK);
        canvas.draw_hline(0, TOP_BAR_H, self.width, 3, COLOR_BLACK);

        // Status / error line
        let info_line = self
            .error_banner
            .as_deref()
            .unwrap_or("本地书架（扫描 /mnt/us/documents/books）");
        let info_color = if self.error_banner.is_some() {
            COLOR_BLACK
        } else {
            COLOR_GRAY
        };
        let max_info_w = (self.width - LIB_SIDE_MARGIN * 2) as f32;
        let info_text = fonts.truncate_text(info_line, 24.0, max_info_w);
        canvas.draw_text_line(fonts, LIB_SIDE_MARGIN, TOP_BAR_H + 18, &info_text, 24.0, info_color);

        let card_w = self.width - LIB_SIDE_MARGIN * 2;
        if self.books.is_empty() {
            canvas.draw_text_centered(
                fonts,
                LIB_SIDE_MARGIN,
                420,
                card_w,
                220,
                "未找到 EPUB 图书（请放入 /mnt/us/documents/books）",
                30.0,
                COLOR_GRAY,
            );
        } else {
            let start = page_idx * BOOKS_PER_PAGE;
            let end = (start + BOOKS_PER_PAGE).min(self.books.len());
            for (slot, idx) in (start..end).enumerate() {
                let book = &self.books[idx];
                let card_y = LIB_CARD_START_Y + slot as i32 * (LIB_CARD_H + LIB_CARD_GAP);
                canvas.draw_rect_border(LIB_SIDE_MARGIN, card_y, card_w, LIB_CARD_H, 2, COLOR_BLACK);

                let text_max_w = (card_w - 76) as f32;
                let title = fonts.truncate_text(&book.title, 34.0, text_max_w);
                canvas.draw_text_line(
                    fonts,
                    LIB_SIDE_MARGIN + 34,
                    card_y + 38,
                    &title,
                    34.0,
                    COLOR_BLACK,
                );

                let badge = match self.state.get_progress(&book.key) {
                    Some(p) if p.percent >= 100 => "已读".to_string(),
                    Some(p) if p.percent > 0 => format!("{}%", p.percent),
                    Some(_) => "已打开".to_string(),
                    None => "未读".to_string(),
                };
                let badge_w = fonts.measure_text(&badge, 26.0).round() as i32;
                canvas.draw_text_line(
                    fonts,
                    LIB_SIDE_MARGIN + card_w - badge_w - 34,
                    card_y + 112,
                    &badge,
                    26.0,
                    COLOR_DARK,
                );

                let author_raw = if book.author.is_empty() {
                    "未知作者"
                } else {
                    &book.author
                };
                let author_max_w = (card_w - 108 - badge_w) as f32;
                let author = fonts.truncate_text(author_raw, 26.0, author_max_w);
                canvas.draw_text_line(
                    fonts,
                    LIB_SIDE_MARGIN + 34,
                    card_y + 112,
                    &author,
                    26.0,
                    COLOR_GRAY,
                );
            }
        }

        // Footer
        let footer_y = self.height - LIB_FOOTER_H;
        canvas.draw_hline(LIB_SIDE_MARGIN, footer_y, card_w, 2, COLOR_LIGHT_GRAY);
        let total_pages = self.library_page_count();
        let left_text = format!(
            "第 {} / {} 页 · 共 {} 本书",
            page_idx + 1,
            total_pages,
            self.books.len()
        );
        canvas.draw_text_line(fonts, LIB_SIDE_MARGIN, footer_y + 32, &left_text, 24.0, COLOR_DARK);
        let hint = "点击打开 · 翻页键切页";
        let hint_w = fonts.measure_text(hint, 24.0).round() as i32;
        canvas.draw_text_line(
            fonts,
            self.width - LIB_SIDE_MARGIN - hint_w,
            footer_y + 32,
            hint,
            24.0,
            COLOR_GRAY,
        );
    }

    fn render_reader(&self, canvas: &mut Canvas, fonts: &FontSet, s: &ReaderSession) {
        let margin = self.state.settings.side_margin;
        let body_w = self.width - margin * 2;

        // Body text
        if let Some(page) = s.pages.get(s.page_idx) {
            for line in &page.lines {
                canvas.draw_text_line(
                    fonts,
                    margin,
                    line.y,
                    &line.text,
                    line.font_size,
                    COLOR_BLACK,
                );
            }
        }

        // Footer
        let footer_y = self.height - READER_FOOTER_H;
        canvas.draw_hline(margin, footer_y, body_w, 1, COLOR_LIGHT_GRAY);
        let percent = Self::compute_percent(
            s.chapter_idx,
            s.book.chapter_count(),
            s.page_idx,
            s.pages.len(),
        );
        let right_label = format!(
            "第 {}/{} 章 · {}/{} · {}%",
            s.chapter_idx + 1,
            s.book.chapter_count(),
            s.page_idx + 1,
            s.pages.len(),
            percent
        );
        let right_w = fonts.measure_text(&right_label, 22.0).round() as i32;
        canvas.draw_text_line(
            fonts,
            self.width - margin - right_w,
            footer_y + 28,
            &right_label,
            22.0,
            COLOR_GRAY,
        );
        let title_max_w = (body_w - right_w - 30).max(80) as f32;
        let short_title = fonts.truncate_text(&s.book.title, 22.0, title_max_w);
        canvas.draw_text_line(fonts, margin, footer_y + 28, &short_title, 22.0, COLOR_GRAY);

        if s.show_menu {
            self.render_reader_overlay(canvas, fonts, s);
        }
    }

    fn render_reader_overlay(&self, canvas: &mut Canvas, fonts: &FontSet, s: &ReaderSession) {
        // Top bar
        canvas.fill_rect(0, 0, self.width, TOP_BAR_H, COLOR_WHITE);
        let back_x = LIB_SIDE_MARGIN;
        canvas.draw_rect_border(back_x, 32, BACK_BTN_W, 72, 3, COLOR_BLACK);
        canvas.draw_text_centered(fonts, back_x, 32, BACK_BTN_W, 72, "‹ 书架", 30.0, COLOR_BLACK);

        let close_x = self.width - LIB_SIDE_MARGIN - CLOSE_BTN_W;
        canvas.draw_rect_border(close_x, 32, CLOSE_BTN_W, 72, 3, COLOR_BLACK);
        canvas.draw_text_centered(fonts, close_x, 32, CLOSE_BTN_W, 72, "关闭", 30.0, COLOR_BLACK);

        let title_x = back_x + BACK_BTN_W + 24;
        let title_w = (close_x - 24 - title_x).max(60);
        let title = fonts.truncate_text(&s.book.title, 28.0, title_w as f32);
        canvas.draw_text_centered(fonts, title_x, 30, title_w, 76, &title, 28.0, COLOR_DARK);
        canvas.draw_hline(0, TOP_BAR_H, self.width, 3, COLOR_BLACK);

        // Bottom settings card
        let panel_y = self.height - OVERLAY_PANEL_H;
        canvas.fill_rect(0, panel_y, self.width, OVERLAY_PANEL_H, COLOR_WHITE);
        canvas.draw_hline(0, panel_y, self.width, 4, COLOR_BLACK);

        let plus_x1 = self.width - LIB_SIDE_MARGIN;
        let plus_x0 = plus_x1 - OVERLAY_BTN_W;
        let val_x0 = plus_x0 - OVERLAY_VAL_W;
        let minus_x0 = val_x0 - OVERLAY_BTN_W;

        let rows: [(&str, String); 3] = [
            ("字号", format!("{}", self.state.settings.font_size.round() as i32)),
            ("行距", format!("{:.2}", self.state.settings.line_height)),
            ("边距", format!("{}", self.state.settings.side_margin)),
        ];

        for (idx, (label, val)) in rows.iter().enumerate() {
            let row_y = panel_y + 42 + idx as i32 * OVERLAY_ROW_H;
            let btn_y = row_y + (OVERLAY_ROW_H - OVERLAY_BTN_H) / 2;

            canvas.draw_text_line(fonts, LIB_SIDE_MARGIN, row_y + 34, label, 34.0, COLOR_BLACK);

            canvas.fill_rect(minus_x0, btn_y, OVERLAY_BTN_W, OVERLAY_BTN_H, COLOR_SOFT_BG);
            canvas.draw_rect_border(minus_x0, btn_y, OVERLAY_BTN_W, OVERLAY_BTN_H, 2, COLOR_BLACK);
            canvas.draw_text_centered(
                fonts,
                minus_x0,
                btn_y,
                OVERLAY_BTN_W,
                OVERLAY_BTN_H,
                "-",
                42.0,
                COLOR_BLACK,
            );

            canvas.draw_text_centered(
                fonts,
                val_x0,
                btn_y,
                OVERLAY_VAL_W,
                OVERLAY_BTN_H,
                val,
                34.0,
                COLOR_DARK,
            );

            canvas.fill_rect(plus_x0, btn_y, OVERLAY_BTN_W, OVERLAY_BTN_H, COLOR_SOFT_BG);
            canvas.draw_rect_border(plus_x0, btn_y, OVERLAY_BTN_W, OVERLAY_BTN_H, 2, COLOR_BLACK);
            canvas.draw_text_centered(
                fonts,
                plus_x0,
                btn_y,
                OVERLAY_BTN_W,
                OVERLAY_BTN_H,
                "+",
                42.0,
                COLOR_BLACK,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_session() -> ReaderSession {
        let book = EpubBook {
            key: "test.epub".to_string(),
            path: PathBuf::from("test.epub"),
            title: "Mock".to_string(),
            author: "Author".to_string(),
            spine: vec!["ch1.xhtml".to_string()],
        };
        let paragraphs: Vec<Paragraph> = (0..18)
            .map(|i| Paragraph {
                text: format!("Line {i}: Reading on Kindle Oasis should feel effortless and crisp."),
                is_heading: i == 0,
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
            show_menu: false,
        }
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
        let mut app = App::new(1264, 1680, books, AppState::default(), None);

        // Next page of library
        assert_eq!(
            app.handle_event(InputEvent::KeyNextPage, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert!(matches!(app.screen, Screen::Library { page_idx: 1 }));

        // Prev page of library
        assert_eq!(
            app.handle_event(InputEvent::KeyPrevPage, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert!(matches!(app.screen, Screen::Library { page_idx: 0 }));

        // Exit button
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 1100, y: 60 }, None),
            UpdateResult::Exit
        );
    }

    #[test]
    fn reader_zones_and_overlay_controls() {
        let mut app = App::new(1264, 1680, Vec::new(), AppState::default(), None);
        app.screen = Screen::Reader(mock_session());

        // Right third advances page
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 1050, y: 900 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        // Center third opens menu overlay
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 632, y: 900 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert!(matches!(
            app.screen,
            Screen::Reader(ReaderSession { show_menu: true, .. })
        ));

        // Tap font_size [+] button (row 0, right side of bottom panel)
        let old_size = app.state.settings.font_size;
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 1110, y: 1350 }, None),
            UpdateResult::Redraw { flashing: false }
        );
        assert!(app.state.settings.font_size > old_size);

        // Tap top-left [ ‹ 书架 ] returns to library
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 160, y: 60 }, None),
            UpdateResult::Redraw { flashing: true }
        );
        assert!(matches!(app.screen, Screen::Library { page_idx: 0 }));
    }
}
