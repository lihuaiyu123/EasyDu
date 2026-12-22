use crate::display::canvas::{Canvas, FontSet};
use crate::input::evdev::InputEvent;

const COLOR_WHITE: u8 = 255;
const COLOR_BLACK: u8 = 0;
const COLOR_DARK: u8 = 48;
const COLOR_GRAY: u8 = 120;
const COLOR_LIGHT_GRAY: u8 = 210;

const TOP_BAR_H: i32 = 136;
const FOOTER_H: i32 = 110;
const SIDE_MARGIN: i32 = 88;

const LIB_CARD_START_Y: i32 = 196;
const LIB_CARD_H: i32 = 210;
const LIB_CARD_GAP: i32 = 34;

const EXIT_BTN_W: i32 = 220;
const BACK_BTN_W: i32 = 220;

const FULL_REFRESH_EVERY_TURNS: u32 = 6;

pub struct MockBook {
    pub title: &'static str,
    pub author: &'static str,
    pub pages: &'static [&'static str],
}

pub const MOCK_BOOKS: &[MockBook] = &[
    MockBook {
        title: "Fooled by Randomness（示例）",
        author: "Nassim Nicholas Taleb",
        pages: &[
            "第 1 页 · 英文阅读测试\n\nLuck often masquerades as skill in the short run. When we look at successful outcomes without inspecting the denominator, we mistake survival for genius.\n\nThis mock page verifies Bookerly rendering, line spacing, and clean margins on Kindle Oasis.",
            "第 2 页 · 中文混排测试\n\n这是 EasyDu 第一步可行性验证的中文假正文。此时你应当能清晰看到宋体或黑体字形，且没有 Kindle 原生顶部时钟或状态栏穿透。\n\n你可以按机身「上键」回退到上一页，按「下键」进入下一页。",
            "第 3 页 · 触屏翻页测试\n\n点击屏幕左侧三分之一区域可以回退上一页；点击右侧三分之二区域可以进入下一页。\n\n点击顶部栏任意位置（或左上角「返回」按钮）可以回到图书列表。",
            "第 4 页 · 长段落折行测试\n\nA reader should never have to fight with menus just to turn a page or look up a word. Simplicity is not the absence of features; it is the discipline to keep only what serves the moment of reading.\n\n在后续 Phase 1B 中，这里将接入 /mnt/us/documents/books/ 下的真实 EPUB 文件。",
            "第 5 页 · 末页边界测试\n\n你已经到达示例书的最后一页。继续按「下键」或点击右侧应当稳稳停留在第 5 / 5 页，不会闪退。\n\n请点左上角「返回」回到书单，再点右上角「退出」验证安全回到 Kindle 原生桌面。",
        ],
    },
    MockBook {
        title: "The Black Swan（示例）",
        author: "Nassim Nicholas Taleb",
        pages: &[
            "第 1 页 · 黑天鹅示例\n\nBefore the discovery of Australia, people in the Old World were convinced that all swans were white. One single observation can invalidate a general statement derived from millennia of confirmation.",
            "第 2 页 · 中英对照示例\n\nA Black Swan has three attributes: rarity, extreme impact, and retrospective predictability.\n\n所谓黑天鹅事件，通常具备三个特征：稀有性、极强冲击力，以及事后的可解释性。",
            "第 3 页 · 刷新防残影测试\n\n连续翻页几次后，屏幕会执行一次全刷以清除墨水屏残影。常规翻页采用更快的局部刷新，兼顾跟手与清晰。",
            "第 4 页 · 字体清晰度测试\n\nABCDEFGHIJKLMNOPQRSTUVWXYZ\nabcdefghijklmnopqrstuvwxyz\n0123456789  .,;:!?\"'()[]—\n中文标点：，。；：！？「」『』（）",
            "第 5 页 · 末页\n\n本页为第二本示例书的最后一页。请测试实体翻页键与触屏翻页是否均符合你的习惯：上键回退，下键下一页。",
        ],
    },
    MockBook {
        title: "极简阅读笔记（示例）",
        author: "EasyDu 测试文本",
        pages: &[
            "第 1 页 · 目标提醒\n\n第一步先能读，第二步再做本地中文查词卡片，第三步才接 DeepSeek 语境翻译与段落解释。\n\n每一步在你的 Kindle Oasis 实机上验收通过后，我们再继续推进下一步。",
            "第 2 页 · 独立架构\n\nEasyDu 使用 Rust 编译为单个静态 ARM 程序，不依赖 KOReader 引擎，也不修改 Kindle 系统核心文件。",
            "第 3 页 · 安全退出\n\n退出软件时，包装脚本会自动恢复 Kindle 的 pillow 状态栏、awesome 窗口管理器和 volumd 卷管理进程，避免设备卡住。",
            "第 4 页 · 后续预览\n\nPhase 1B 会增加真实 EPUB 解析、阅读进度持久化，以及字号、行距、边距调节。",
            "第 5 页 · 末页\n\n全部 5 页示例内容已浏览完毕。返回书架并退出，检查原生桌面触屏是否完全恢复正常。",
        ],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Library,
    Reader { book_idx: usize, page_idx: usize },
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
    turns_since_full_refresh: u32,
}

impl App {
    pub fn new(width: i32, height: i32) -> Self {
        Self {
            screen: Screen::Library,
            width,
            height,
            turns_since_full_refresh: 0,
        }
    }

    pub fn handle_event(&mut self, event: InputEvent) -> UpdateResult {
        match self.screen {
            Screen::Library => self.handle_library(event),
            Screen::Reader { book_idx, page_idx } => self.handle_reader(event, book_idx, page_idx),
        }
    }

    fn handle_library(&mut self, event: InputEvent) -> UpdateResult {
        let InputEvent::Tap { x, y } = event else {
            return UpdateResult::None;
        };

        // Top-right [ 退出 ] button
        if y < TOP_BAR_H && x >= self.width - SIDE_MARGIN - EXIT_BTN_W {
            return UpdateResult::Exit;
        }

        // Book cards
        for idx in 0..MOCK_BOOKS.len() {
            let card_y = LIB_CARD_START_Y + idx as i32 * (LIB_CARD_H + LIB_CARD_GAP);
            if y >= card_y
                && y <= card_y + LIB_CARD_H
                && x >= SIDE_MARGIN
                && x <= self.width - SIDE_MARGIN
            {
                self.screen = Screen::Reader {
                    book_idx: idx,
                    page_idx: 0,
                };
                self.turns_since_full_refresh = 0;
                return UpdateResult::Redraw { flashing: true };
            }
        }

        UpdateResult::None
    }

    fn handle_reader(
        &mut self,
        event: InputEvent,
        book_idx: usize,
        page_idx: usize,
    ) -> UpdateResult {
        let page_count = MOCK_BOOKS[book_idx].pages.len();
        match event {
            InputEvent::KeyPrevPage | InputEvent::SwipeRight => {
                self.change_page(book_idx, page_idx.saturating_sub(1), page_idx)
            }
            InputEvent::KeyNextPage | InputEvent::SwipeLeft => {
                let next = (page_idx + 1).min(page_count.saturating_sub(1));
                self.change_page(book_idx, next, page_idx)
            }
            InputEvent::Tap { x, y } => {
                if y < TOP_BAR_H {
                    self.screen = Screen::Library;
                    self.turns_since_full_refresh = 0;
                    UpdateResult::Redraw { flashing: true }
                } else if x < self.width / 3 {
                    self.change_page(book_idx, page_idx.saturating_sub(1), page_idx)
                } else {
                    let next = (page_idx + 1).min(page_count.saturating_sub(1));
                    self.change_page(book_idx, next, page_idx)
                }
            }
        }
    }

    fn change_page(&mut self, book_idx: usize, target: usize, current: usize) -> UpdateResult {
        if target == current {
            return UpdateResult::None;
        }
        self.screen = Screen::Reader {
            book_idx,
            page_idx: target,
        };
        self.turns_since_full_refresh += 1;
        let flashing = if self.turns_since_full_refresh >= FULL_REFRESH_EVERY_TURNS {
            self.turns_since_full_refresh = 0;
            true
        } else {
            false
        };
        UpdateResult::Redraw { flashing }
    }

    pub fn render(&self, canvas: &mut Canvas, fonts: &FontSet) {
        canvas.clear(COLOR_WHITE);
        match self.screen {
            Screen::Library => self.render_library(canvas, fonts),
            Screen::Reader { book_idx, page_idx } => self.render_reader(canvas, fonts, book_idx, page_idx),
        }
    }

    fn render_library(&self, canvas: &mut Canvas, fonts: &FontSet) {
        // Top bar
        canvas.draw_text_line(fonts, SIDE_MARGIN, 46, "EasyDu", 46.0, COLOR_BLACK);
        let btn_x = self.width - SIDE_MARGIN - EXIT_BTN_W;
        let btn_y = 32;
        let btn_h = 72;
        canvas.draw_rect_border(btn_x, btn_y, EXIT_BTN_W, btn_h, 3, COLOR_BLACK);
        canvas.draw_text_centered(fonts, btn_x, btn_y, EXIT_BTN_W, btn_h, "退出", 34.0, COLOR_BLACK);
        canvas.draw_hline(0, TOP_BAR_H, self.width, 3, COLOR_BLACK);

        // Subtitle
        canvas.draw_text_line(
            fonts,
            SIDE_MARGIN,
            TOP_BAR_H + 18,
            "Phase 1A 示例书架（假书单通路验证）",
            26.0,
            COLOR_GRAY,
        );

        // Book cards
        let card_w = self.width - SIDE_MARGIN * 2;
        for (idx, book) in MOCK_BOOKS.iter().enumerate() {
            let card_y = LIB_CARD_START_Y + idx as i32 * (LIB_CARD_H + LIB_CARD_GAP);
            canvas.draw_rect_border(SIDE_MARGIN, card_y, card_w, LIB_CARD_H, 3, COLOR_BLACK);
            canvas.draw_text_line(
                fonts,
                SIDE_MARGIN + 38,
                card_y + 42,
                book.title,
                40.0,
                COLOR_BLACK,
            );
            canvas.draw_text_line(
                fonts,
                SIDE_MARGIN + 38,
                card_y + 114,
                book.author,
                28.0,
                COLOR_GRAY,
            );
            let badge = format!("{} 页", book.pages.len());
            let badge_w = fonts.measure_text(&badge, 28.0).round() as i32;
            canvas.draw_text_line(
                fonts,
                SIDE_MARGIN + card_w - badge_w - 38,
                card_y + 114,
                &badge,
                28.0,
                COLOR_DARK,
            );
        }

        // Footer
        let footer_y = self.height - FOOTER_H;
        canvas.draw_hline(SIDE_MARGIN, footer_y, card_w, 2, COLOR_LIGHT_GRAY);
        canvas.draw_text_centered(
            fonts,
            0,
            footer_y + 16,
            self.width,
            72,
            "点击书目开始阅读 · 右上角安全退出",
            26.0,
            COLOR_GRAY,
        );
    }

    fn render_reader(&self, canvas: &mut Canvas, fonts: &FontSet, book_idx: usize, page_idx: usize) {
        let book = &MOCK_BOOKS[book_idx];
        let body = book.pages[page_idx];

        // Top bar
        let back_x = SIDE_MARGIN - 20;
        let back_y = 32;
        let back_h = 72;
        canvas.draw_rect_border(back_x, back_y, BACK_BTN_W, back_h, 3, COLOR_BLACK);
        canvas.draw_text_centered(fonts, back_x, back_y, BACK_BTN_W, back_h, "‹ 返回", 32.0, COLOR_BLACK);

        let title_x = back_x + BACK_BTN_W + 24;
        let title_w = self.width - SIDE_MARGIN - title_x;
        canvas.draw_text_centered(fonts, title_x, 30, title_w, 76, book.title, 30.0, COLOR_DARK);
        canvas.draw_hline(0, TOP_BAR_H, self.width, 3, COLOR_BLACK);

        // Body
        let body_y = TOP_BAR_H + 56;
        let body_h = self.height - body_y - FOOTER_H - 36;
        let body_w = self.width - SIDE_MARGIN * 2;
        canvas.draw_wrapped_text(
            fonts,
            SIDE_MARGIN,
            body_y,
            body_w,
            body_h,
            body,
            40.0,
            1.6,
            COLOR_BLACK,
        );

        // Footer
        let footer_y = self.height - FOOTER_H;
        canvas.draw_hline(SIDE_MARGIN, footer_y, body_w, 2, COLOR_LIGHT_GRAY);
        let page_label = format!("第 {} / {} 页", page_idx + 1, book.pages.len());
        canvas.draw_text_line(
            fonts,
            SIDE_MARGIN,
            footer_y + 34,
            &page_label,
            28.0,
            COLOR_BLACK,
        );
        let hint = "上键/右滑/点左=上页 · 下键/左滑/点右=下页";
        let hint_w = fonts.measure_text(hint, 24.0).round() as i32;
        canvas.draw_text_line(
            fonts,
            self.width - SIDE_MARGIN - hint_w,
            footer_y + 38,
            hint,
            24.0,
            COLOR_GRAY,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app() -> App {
        App::new(1264, 1680)
    }

    #[test]
    fn library_exit_and_open_book() {
        let mut app = test_app();
        // Tap Exit button (top-right)
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 1100, y: 60 }),
            UpdateResult::Exit
        );

        // Tap first book card
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 400, y: 260 }),
            UpdateResult::Redraw { flashing: true }
        );
        assert_eq!(
            app.screen,
            Screen::Reader {
                book_idx: 0,
                page_idx: 0
            }
        );
    }

    #[test]
    fn physical_keys_direction_and_bounds() {
        let mut app = test_app();
        app.screen = Screen::Reader {
            book_idx: 0,
            page_idx: 0,
        };

        // Upper key (PrevPage) on first page clamps at 0
        assert_eq!(
            app.handle_event(InputEvent::KeyPrevPage),
            UpdateResult::None
        );

        // Lower key (NextPage) advances to page 1
        assert_eq!(
            app.handle_event(InputEvent::KeyNextPage),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(
            app.screen,
            Screen::Reader {
                book_idx: 0,
                page_idx: 1
            }
        );

        // Upper key (PrevPage) goes back to page 0
        assert_eq!(
            app.handle_event(InputEvent::KeyPrevPage),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(
            app.screen,
            Screen::Reader {
                book_idx: 0,
                page_idx: 0
            }
        );

        // Last page clamps
        let last = MOCK_BOOKS[0].pages.len() - 1;
        app.screen = Screen::Reader {
            book_idx: 0,
            page_idx: last,
        };
        assert_eq!(
            app.handle_event(InputEvent::KeyNextPage),
            UpdateResult::None
        );
    }

    #[test]
    fn touch_zones_in_reader() {
        let mut app = test_app();
        app.screen = Screen::Reader {
            book_idx: 1,
            page_idx: 0,
        };

        // Right 2/3 advances page
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 800, y: 900 }),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(
            app.screen,
            Screen::Reader {
                book_idx: 1,
                page_idx: 1
            }
        );

        // Left 1/3 goes back
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 200, y: 900 }),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(
            app.screen,
            Screen::Reader {
                book_idx: 1,
                page_idx: 0
            }
        );

        // Top bar returns to library
        assert_eq!(
            app.handle_event(InputEvent::Tap { x: 150, y: 60 }),
            UpdateResult::Redraw { flashing: true }
        );
        assert_eq!(app.screen, Screen::Library);
    }

    #[test]
    fn swipe_turns_pages() {
        let mut app = test_app();
        app.screen = Screen::Reader {
            book_idx: 0,
            page_idx: 0,
        };

        // Swipe left advances to next page
        assert_eq!(
            app.handle_event(InputEvent::SwipeLeft),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(
            app.screen,
            Screen::Reader {
                book_idx: 0,
                page_idx: 1
            }
        );

        // Swipe right returns to previous page
        assert_eq!(
            app.handle_event(InputEvent::SwipeRight),
            UpdateResult::Redraw { flashing: false }
        );
        assert_eq!(
            app.screen,
            Screen::Reader {
                book_idx: 0,
                page_idx: 0
            }
        );
    }
}
