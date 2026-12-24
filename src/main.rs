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
mod ssh;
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
use screensaver::ScreensaverManager;
use ssh::{SshService, SSH_PORT};
use state::{AppState, DEFAULT_STATE_PATH};
use std::path::PathBuf;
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

const LATIN_ITALIC_FONTS: &[&str] = &[
    "/usr/java/lib/fonts/Bookerly-RegularItalic.ttf",
    "/usr/java/lib/fonts/Amazon-Ember-RegularItalic.ttf",
    "/usr/java/lib/fonts/Caecilia_LT_65_Medium_Italic.ttf",
];

const BOOK_DIRS: &[&str] = &["/mnt/us/documents/books", "/mnt/us/documents"];

fn run() -> Result<(), String> {
    let mut fb = Framebuffer::open()?;
    let width = fb.width();
    let height = fb.height();
    eprintln!("[easydu] framebuffer ready: {width}x{height}");

    let splash = image::load_from_memory(include_bytes!("../assets/easydu-splash.png"))
        .map_err(|e| format!("启动图读取失败：{e}"))?
        .to_luma8();
    let scale = (width as f32 / splash.width() as f32).min(height as f32 / splash.height() as f32);
    let splash_w = ((splash.width() as f32 * scale).round() as usize).max(1);
    let splash_h = ((splash.height() as f32 * scale).round() as usize).max(1);
    let resized = image::imageops::resize(
        &splash,
        splash_w as u32,
        splash_h as u32,
        image::imageops::FilterType::Lanczos3,
    );
    let mut splash_pixels = vec![0u8; width * height];
    let left = (width - splash_w) / 2;
    let top = (height - splash_h) / 2;
    for sy in 0..splash_h {
        let dst = (top + sy) * width + left;
        for sx in 0..splash_w {
            splash_pixels[dst + sx] = resized.get_pixel(sx as u32, sy as u32)[0];
        }
    }
    fb.draw_y8(&splash_pixels, width, height, true)?;

    let fonts = FontSet::from_system_paths_full(
        LATIN_FONTS,
        CJK_FONTS,
        LATIN_BOLD_FONTS,
        CJK_BOLD_FONTS,
        LATIN_ITALIC_FONTS,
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

    let mut screensaver = ScreensaverManager::load_default();
    app.set_screensaver_city_label(screensaver.current_city());
    screensaver.maybe_start_awake_update();

    let power_rx = device::spawn_power_monitor();
    let mut last_activity = Instant::now();
    let mut last_screensaver_timeout_reset = Instant::now();
    let mut in_screensaver = false;
    let mut saved_frontlight: Option<u8> = None;
    let mut sleep_triggered_at: Option<Instant> = None;
    let mut ssh_service: Option<SshService> = None;

    // Initial full flashing draw
    app.render(&mut canvas, &fonts);
    fb.draw_y8(&canvas.pixels, width, height, true)?;

    loop {
        let ev_opt = input.next_event_timeout(Duration::from_millis(500))?;
        screensaver.poll_background_weather();

        while let Ok(pev) = power_rx.try_recv() {
            match pev {
                PowerEvent::GoingToScreenSaver => {
                    if !in_screensaver {
                        eprintln!("[easydu] powerd: goingToScreenSaver");
                        app.save_current_state();
                        in_screensaver = true;
                        saved_frontlight = device::get_frontlight();
                        if let Err(err) = screensaver.on_enter_sleep(&mut canvas, &fonts, &mut fb) {
                            eprintln!("[easydu] screensaver draw failed: {err}");
                        }
                    }
                }
                PowerEvent::ReadyToSuspend => {
                    if in_screensaver {
                        eprintln!("[easydu] powerd: readyToSuspend (screensaver already drawn)");
                    }
                }
                PowerEvent::WakeupFromSuspend => {
                    if in_screensaver && screensaver.is_alarm_due() {
                        screensaver.on_rtc_alarm_wake(&mut canvas, &fonts, &mut fb);
                    }
                }
                PowerEvent::OutOfScreenSaver | PowerEvent::Resuming => {
                    if in_screensaver {
                        eprintln!("[easydu] powerd: waking up, restoring reader");
                        in_screensaver = false;
                        sleep_triggered_at = None;
                        last_activity = Instant::now();
                        last_screensaver_timeout_reset = Instant::now();
                        input.drain_stale();
                        if let Some(level) = saved_frontlight.take() {
                            device::set_frontlight(level);
                            app.frontlight = level;
                        }
                        screensaver.maybe_start_awake_update();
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

            if sleep_triggered_at.is_none()
                && last_screensaver_timeout_reset.elapsed() >= Duration::from_secs(60)
            {
                device::reset_screensaver_timeout();
                last_screensaver_timeout_reset = Instant::now();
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
            UpdateResult::SetScreensaverCity => {
                if let Some((city, lat, lon)) = app.take_pending_screensaver_city() {
                    screensaver.set_city(city, lat, lon);
                }
                app.render(&mut canvas, &fonts);
                fb.draw_y8(&canvas.pixels, width, height, false)?;
            }
            UpdateResult::SshChanged => {
                if app.ssh_enabled_requested {
                    if let Some(mut running) = ssh_service.take() {
                        running.stop();
                    }
                    match SshService::start(&mut app.ssh_settings) {
                        Ok(service) => {
                            ssh_service = Some(service);
                            let address = device::local_ipv4()
                                .map(|ip| ip.to_string())
                                .unwrap_or_else(|| "无网络地址".into());
                            app.set_ssh_runtime(true, format!("运行中：{address}:{SSH_PORT}"));
                            eprintln!("[easydu] SSH service listening on {address}:{SSH_PORT}");
                        }
                        Err(error) => {
                            app.ssh_enabled_requested = false;
                            app.set_ssh_runtime(false, format!("启动失败：{error}"));
                            eprintln!("[easydu] SSH start failed: {error}");
                        }
                    }
                } else {
                    if let Some(mut running) = ssh_service.take() {
                        running.stop();
                    }
                    app.set_ssh_runtime(false, "已关闭，连接已断开".into());
                    eprintln!("[easydu] SSH service stopped");
                }
                app.render(&mut canvas, &fonts);
                fb.draw_y8(&canvas.pixels, width, height, false)?;
            }
            UpdateResult::Exit => {
                eprintln!("[easydu] exit requested by user");
                if let Some(mut running) = ssh_service.take() {
                    running.stop();
                }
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
