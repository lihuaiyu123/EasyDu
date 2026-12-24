mod ai;
mod app;
mod covers;
mod device;
mod dict;
mod display;
mod epub;
mod input;
mod reader;
mod screensaver;
mod state;

use ai::cache::{AiCache, DEFAULT_CACHE_PATH};
use ai::client::{
    query_deepseek, query_deepseek_passage_explain, query_deepseek_passage_translate,
};
use ai::config::{AiConfig, DEFAULT_CONFIG_PATH};
use app::{AiRequestKind, App, UpdateResult};
use device::PowerEvent;
use dict::DictEngine;
use display::canvas::{Canvas, FontSet};
use display::fbink::Framebuffer;
use epub::scan_books;
use input::evdev::EvdevInput;
use screensaver::{
    pick_daily_thought, render_screensaver, DEFAULT_THOUGHT_HISTORY_PATH, DEFAULT_THOUGHT_LIB_PATH,
};
use state::{AppState, DEFAULT_STATE_PATH};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

fn draw_quote_screensaver(
    canvas: &mut Canvas,
    fonts: &FontSet,
    fb: &mut Framebuffer,
    utc_offset_minutes: i32,
) -> Result<(), String> {
    let dt = device::current_local_datetime(utc_offset_minutes);
    let battery = device::read_battery_percent();
    let thought = pick_daily_thought(
        &dt.date_key(),
        Path::new(DEFAULT_THOUGHT_LIB_PATH),
        Path::new(DEFAULT_THOUGHT_HISTORY_PATH),
    );
    render_screensaver(canvas, fonts, &dt, battery, &thought);
    fb.draw_y8(&canvas.pixels, canvas.width, canvas.height, true)
}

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

    let power_rx = device::spawn_power_monitor();
    device::set_prevent_screensaver(true);
    let mut last_activity = Instant::now();
    let mut in_screensaver = false;
    let mut saved_frontlight: Option<u8> = None;
    let mut sleep_triggered_at: Option<Instant> = None;

    // Initial full flashing draw
    app.render(&mut canvas, &fonts);
    fb.draw_y8(&canvas.pixels, width, height, true)?;

    loop {
        let ev_opt = input.next_event_timeout(Duration::from_millis(500))?;

        while let Ok(pev) = power_rx.try_recv() {
            match pev {
                PowerEvent::GoingToScreenSaver => {
                    eprintln!("[easydu] powerd: goingToScreenSaver");
                    app.save_current_state();
                    in_screensaver = true;
                    saved_frontlight = device::get_frontlight();
                    if let Err(err) = draw_quote_screensaver(
                        &mut canvas,
                        &fonts,
                        &mut fb,
                        app.utc_offset_minutes(),
                    ) {
                        eprintln!("[easydu] screensaver draw failed: {err}");
                    }
                }
                PowerEvent::ReadyToSuspend => {
                    if in_screensaver {
                        eprintln!("[easydu] powerd: readyToSuspend (redraw quote)");
                        let _ = draw_quote_screensaver(
                            &mut canvas,
                            &fonts,
                            &mut fb,
                            app.utc_offset_minutes(),
                        );
                    }
                }
                PowerEvent::OutOfScreenSaver | PowerEvent::Resuming => {
                    if in_screensaver {
                        eprintln!("[easydu] powerd: waking up, restoring reader");
                        in_screensaver = false;
                        sleep_triggered_at = None;
                        last_activity = Instant::now();
                        device::set_prevent_screensaver(true);
                        input.drain_stale();
                        if let Some(level) = saved_frontlight.take() {
                            device::set_frontlight(level);
                            app.frontlight = level;
                        }
                        app.render(&mut canvas, &fonts);
                        fb.draw_y8(&canvas.pixels, width, height, true)?;
                    }
                }
            }
        }

        if !in_screensaver {
            let timeout_mins = app.sleep_timeout_mins();
            if timeout_mins > 0
                && last_activity.elapsed() >= Duration::from_secs(timeout_mins as u64 * 60)
                && sleep_triggered_at
                    .map(|t| t.elapsed() >= Duration::from_secs(15))
                    .unwrap_or(true)
            {
                app.save_current_state();
                sleep_triggered_at = Some(Instant::now());
                device::trigger_sleep();
            }
        }

        let Some(ev) = ev_opt else {
            continue;
        };
        if in_screensaver {
            continue;
        }
        last_activity = Instant::now();
        sleep_triggered_at = None;

        match app.handle_event(ev, Some(&fonts)) {
            UpdateResult::None => {}
            UpdateResult::Redraw { flashing } => {
                app.render(&mut canvas, &fonts);
                fb.draw_y8(&canvas.pixels, width, height, flashing)?;
            }
            UpdateResult::RedrawRegion {
                top_y,
                height: reg_h,
            } => {
                app.render_reader_band(&mut canvas, &fonts, top_y, reg_h);
                fb.draw_y8_region(&canvas.pixels, width, height, top_y, reg_h, false)?;
            }
            UpdateResult::RedrawRegionFast {
                top_y,
                height: reg_h,
            } => {
                app.render_reader_band(&mut canvas, &fonts, top_y, reg_h);
                fb.draw_y8_region_fast(&canvas.pixels, width, height, top_y, reg_h)?;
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
                device::set_prevent_screensaver(false);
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
