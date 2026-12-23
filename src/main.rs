mod ai;
mod app;
mod device;
mod dict;
mod display;
mod epub;
mod input;
mod reader;
mod state;

use ai::cache::{AiCache, DEFAULT_CACHE_PATH};
use ai::client::{
    query_deepseek, query_deepseek_passage_explain, query_deepseek_passage_translate,
};
use ai::config::{AiConfig, DEFAULT_CONFIG_PATH};
use app::{AiRequestKind, App, UpdateResult};
use dict::DictEngine;
use display::canvas::{Canvas, FontSet};
use display::fbink::Framebuffer;
use epub::scan_books;
use input::evdev::EvdevInput;
use state::{AppState, DEFAULT_STATE_PATH};
use std::path::PathBuf;

const LATIN_FONTS: &[&str] = &[
    "/usr/java/lib/fonts/Bookerly-Regular.ttf",
    "/usr/java/lib/fonts/Amazon-Ember-Regular.ttf",
    "/usr/java/lib/fonts/Caecilia_LT_65_Medium.ttf",
];

const CJK_FONTS: &[&str] = &[
    "/usr/java/lib/fonts/STHeitiMedium.ttf",
    "/usr/java/lib/fonts/STSongMedium.ttf",
];

const LATIN_BOLD_FONTS: &[&str] = &[
    "/usr/java/lib/fonts/Bookerly-Bold.ttf",
    "/usr/java/lib/fonts/Amazon-Ember-Bold.ttf",
];

const CJK_BOLD_FONTS: &[&str] = &[
    "/usr/java/lib/fonts/STHeitiBold.ttf",
    "/usr/java/lib/fonts/STSongBold.ttf",
];

const BOOK_DIRS: &[&str] = &["/mnt/us/documents/books", "/mnt/us/documents"];

fn run() -> Result<(), String> {
    let mut fb = Framebuffer::open()?;
    let width = fb.width();
    let height = fb.height();
    eprintln!("[easydu] framebuffer ready: {width}x{height}");

    let fonts = FontSet::from_system_paths_with_bold(
        LATIN_FONTS,
        CJK_FONTS,
        LATIN_BOLD_FONTS,
        CJK_BOLD_FONTS,
    )?;
    let mut input = EvdevInput::open(width as i32, height as i32)?;

    let state_path = PathBuf::from(DEFAULT_STATE_PATH);
    let state = AppState::load(&state_path);
    let books = scan_books(BOOK_DIRS);
    eprintln!("[easydu] scanned {} EPUB book(s)", books.len());

    let dict = DictEngine::open_default();
    let ai_config = AiConfig::load(&PathBuf::from(DEFAULT_CONFIG_PATH));
    let ai_cache_path = PathBuf::from(DEFAULT_CACHE_PATH);
    let ai_cache = AiCache::load(&ai_cache_path);

    let mut canvas = Canvas::new(width, height);
    let mut app = App::new(
        width as i32,
        height as i32,
        books,
        state,
        Some(state_path),
        dict,
        ai_config,
        ai_cache,
        Some(ai_cache_path),
    );

    // Initial full flashing draw
    app.render(&mut canvas, &fonts);
    fb.draw_y8(&canvas.pixels, width, height, true)?;

    loop {
        let ev = input.next_event()?;
        match app.handle_event(ev, Some(&fonts)) {
            UpdateResult::None => {}
            UpdateResult::Redraw { flashing } => {
                app.render(&mut canvas, &fonts);
                fb.draw_y8(&canvas.pixels, width, height, flashing)?;
            }
            UpdateResult::RedrawRegion { top_y, height: reg_h } => {
                app.render_reader_band(&mut canvas, &fonts, top_y, reg_h);
                fb.draw_y8_region(&canvas.pixels, width, height, top_y, reg_h, false)?;
            }
            UpdateResult::FetchAi => {
                // Draw loading state immediately so e-ink responds before network call
                app.render(&mut canvas, &fonts);
                fb.draw_y8(&canvas.pixels, width, height, false)?;

                if let Some(req) = app.pending_ai_request() {
                    let resp = match req.kind {
                        AiRequestKind::WordExplain => query_deepseek(
                            &app.ai_config,
                            &req.word,
                            &req.title,
                            &req.author,
                            &req.context,
                        ),
                        AiRequestKind::PassageTranslate => query_deepseek_passage_translate(
                            &app.ai_config,
                            &req.word,
                            &req.title,
                            &req.author,
                            &req.context,
                        ),
                        AiRequestKind::PassageExplain => query_deepseek_passage_explain(
                            &app.ai_config,
                            &req.word,
                            &req.title,
                            &req.author,
                            &req.context,
                        ),
                    };
                    app.finish_ai_request(req.cache_key, resp);
                    app.render(&mut canvas, &fonts);
                    fb.draw_y8(&canvas.pixels, width, height, true)?;
                }
            }
            UpdateResult::Exit => {
                eprintln!("[easydu] exit requested by user");
                break;
            }
        }
    }

    Ok(())
}

fn main() {
    if let Err(err) = run() {
        eprintln!("[easydu] fatal: {err}");
        std::process::exit(1);
    }
}
