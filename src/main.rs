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
    PassageExplainInput, WordExplainInput,
};
use ai::config::{AiConfig, DEFAULT_CONFIG_PATH};
use app::{AiRequestKind, App, UpdateResult};
use display::fbink::RefreshMode;
use device::PowerEvent;
use dict::DictEngine;
use display::canvas::{Canvas, FontSet};
use display::fbink::Framebuffer;
use epub::{scan_books_cached, DEFAULT_LIBRARY_INDEX_PATH};
use input::evdev::{EvdevInput, InputEvent};
use screensaver::ScreensaverManager;
use ssh::{SshService, SSH_PORT};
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

const LATIN_ITALIC_FONTS: &[&str] = &[
    "/usr/java/lib/fonts/Bookerly-RegularItalic.ttf",
    "/usr/java/lib/fonts/Amazon-Ember-RegularItalic.ttf",
    "/usr/java/lib/fonts/Caecilia_LT_65_Medium_Italic.ttf",
];

const BOOK_DIRS: &[&str] = &["/mnt/us/documents/books", "/mnt/us/documents"];

/// M11: transient draw/input errors in the main loop are logged and the
/// loop carries on; only this many failures in a row (with no success in
/// between) are treated as fatal, so one hiccup cannot kill the reader
/// but a genuinely dead framebuffer/input device still exits.
const MAX_CONSECUTIVE_LOOP_ERRORS: u32 = 10;

/// Record a main-loop draw result. Returns true when the caller should
/// give up (too many consecutive failures); a success resets the count.
fn draw_failed(result: Result<(), String>, consecutive_errors: &mut u32) -> bool {
    match result {
        Ok(()) => {
            *consecutive_errors = 0;
            false
        }
        Err(error) => {
            *consecutive_errors += 1;
            eprintln!(
                "[easydu] draw failed ({consecutive_errors}/{MAX_CONSECUTIVE_LOOP_ERRORS} \
                 consecutive): {error}"
            );
            *consecutive_errors >= MAX_CONSECUTIVE_LOOP_ERRORS
        }
    }
}

fn run() -> Result<(), String> {
    let t_start = Instant::now();
    let mut t_stage = Instant::now();
    let mut log_stage = |name: &str| {
        eprintln!(
            "[easydu] startup {name}: {}ms (total {}ms)",
            t_stage.elapsed().as_millis(),
            t_start.elapsed().as_millis()
        );
        t_stage = Instant::now();
    };
    let mut fb = Framebuffer::open()?;
    let width = fb.width();
    let height = fb.height();
    eprintln!(
        "[easydu] framebuffer ready: {width}x{height} ({}ms)",
        t_start.elapsed().as_millis()
    );

    let fonts = FontSet::from_system_paths_full(
        LATIN_FONTS,
        CJK_FONTS,
        LATIN_BOLD_FONTS,
        CJK_BOLD_FONTS,
        LATIN_ITALIC_FONTS,
    )?;
    log_stage("fonts");
    let mut input = EvdevInput::open(width as i32, height as i32)?;
    log_stage("input");

    let state_path = PathBuf::from(DEFAULT_STATE_PATH);
    let state = AppState::load(&state_path);
    let books = scan_books_cached(BOOK_DIRS, Some(Path::new(DEFAULT_LIBRARY_INDEX_PATH)));
    eprintln!("[easydu] scanned {} EPUB book(s)", books.len());
    log_stage("state+scan_books");

    let dict = DictEngine::open_default();
    let ai_config = AiConfig::load(&PathBuf::from(DEFAULT_CONFIG_PATH));
    let ai_cache_path = PathBuf::from(DEFAULT_CACHE_PATH);
    let ai_cache = AiCache::load(&ai_cache_path);
    log_stage("dict-register+ai-config");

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
    let (ss_lat, ss_lon) = screensaver.current_coords();
    app.set_screensaver_location(screensaver.current_city(), ss_lat, ss_lon);

    let power_rx = device::spawn_power_monitor();
    let mut last_weather_check = Instant::now();
    let mut last_activity = Instant::now();
    let mut last_screensaver_timeout_reset = Instant::now();
    let mut in_screensaver = false;
    let mut saved_frontlight: Option<u8> = None;
    let mut sleep_triggered_at: Option<Instant> = None;
    let mut ssh_service: Option<SshService> = None;
    let mut ai_rx: Option<std::sync::mpsc::Receiver<(u64, String, Result<String, String>)>> = None;

    log_stage("app+screensaver-load");
    // Initial bookshelf draw: GC16 partial clears the native UI
    // underneath (any-to-any) without a black flash. Cover decode
    // was deferred for this first frame; enable it now, idle-time
    // warming fills covers in one by one.
    app.render(&mut canvas, &fonts);
    log_stage("first-render");
    fb.draw_y8_mode(&canvas.pixels, width, height, RefreshMode::Gc16Partial)?;
    app.defer_cover_decode = false;
    log_stage("first-draw");
    // Weather update only after the bookshelf is on screen.
    screensaver.maybe_start_awake_update();

    let mut consecutive_input_errors: u32 = 0;
    let mut consecutive_draw_errors: u32 = 0;
    loop {
        // M11: a transient input error (e.g. EINTR, a device hiccup) is
        // logged and treated as "no event this round" so power/screensaver
        // handling still runs; only repeated consecutive failures exit.
        let poll_timeout = if ai_rx.is_some() {
            Duration::from_millis(120)
        } else {
            Duration::from_millis(500)
        };
        let ev_opt = match input.next_event_timeout(poll_timeout) {
            Ok(ev) => {
                consecutive_input_errors = 0;
                ev
            }
            Err(error) => {
                consecutive_input_errors += 1;
                eprintln!(
                    "[easydu] input failed ({consecutive_input_errors}/\
                     {MAX_CONSECUTIVE_LOOP_ERRORS} consecutive): {error}"
                );
                if consecutive_input_errors >= MAX_CONSECUTIVE_LOOP_ERRORS {
                    return Err(format!(
                        "input failed {consecutive_input_errors} times in a row: {error}"
                    ));
                }
                // The error may return immediately; do not busy-spin.
                std::thread::sleep(Duration::from_millis(100));
                None
            }
        };
        screensaver.poll_background_weather();
        if let Some(ref rx) = ai_rx {
            match rx.try_recv() {
                Ok((req_id, cache_key, resp)) => {
                    ai_rx = None;
                    if app.finish_ai_request(req_id, cache_key, resp) && !in_screensaver {
                        app.render(&mut canvas, &fonts);
                        if draw_failed(
                            fb.draw_y8(&canvas.pixels, width, height, false),
                            &mut consecutive_draw_errors,
                        ) {
                            return Err("framebuffer draw failed repeatedly".into());
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    ai_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        // Periodic awake weather check: enables the failure
        // backoff retry (and the daily update if the app was
        // already running before update time). Cheap when not due.
        if !in_screensaver && last_weather_check.elapsed() >= Duration::from_secs(60) {
            last_weather_check = Instant::now();
            screensaver.maybe_start_awake_update();
        }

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
                        screensaver.schedule_daily_alarm();
                    }
                }
                PowerEvent::WakeupFromSuspend => {
                    if in_screensaver && screensaver.is_alarm_due() {
                        // Brief grace wait: if user manually woke the device during the
                        // alarm window, OutOfScreenSaver/Resuming arrives right after.
                        let mut manual_wake = false;
                        if let Ok(next_ev) = power_rx.recv_timeout(Duration::from_millis(150)) {
                            if matches!(
                                next_ev,
                                PowerEvent::OutOfScreenSaver | PowerEvent::Resuming
                            ) {
                                manual_wake = true;
                            }
                        }
                        if manual_wake
                            || screensaver.on_rtc_alarm_wake(&mut canvas, &fonts, &mut fb, &power_rx)
                        {
                            eprintln!("[easydu] powerd: waking up (aborted RTC alarm), restoring reader");
                            in_screensaver = false;
                            sleep_triggered_at = None;
                            last_activity = Instant::now();
                            last_screensaver_timeout_reset = Instant::now();
                            input.drain_stale();
                            if let Some(level) = saved_frontlight.take() {
                                app.restore_frontlight(level);
                            }
                            app.render(&mut canvas, &fonts);
                            if draw_failed(
                                fb.draw_y8_mode(
                                    &canvas.pixels,
                                    width,
                                    height,
                                    RefreshMode::Gc16Partial,
                                ),
                                &mut consecutive_draw_errors,
                            ) {
                                return Err("framebuffer draw failed repeatedly".into());
                            }
                        }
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
                            app.restore_frontlight(level);
                        }
                        app.render(&mut canvas, &fonts);
                        if draw_failed(
                            fb.draw_y8_mode(
                                &canvas.pixels,
                                width,
                                height,
                                RefreshMode::Gc16Partial,
                            ),
                            &mut consecutive_draw_errors,
                        ) {
                            return Err("framebuffer draw failed repeatedly".into());
                        }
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

        // SSH thread health: if it died on its own, sync the UI
        // state instead of showing "running" forever.
        if !in_screensaver
            && ssh_service
                .as_ref()
                .is_some_and(|service| !service.is_running())
        {
            if let Some(mut dead) = ssh_service.take() {
                dead.stop();
            }
            app.ssh_enabled_requested = false;
            app.set_ssh_runtime(false, "服务已停止（线程退出）".into());
            eprintln!("[easydu] SSH service thread exited; UI state synced");
            app.render(&mut canvas, &fonts);
            if draw_failed(
                fb.draw_y8(&canvas.pixels, width, height, false),
                &mut consecutive_draw_errors,
            ) {
                return Err("framebuffer draw failed repeatedly".into());
            }
        }

        let Some(ev) = ev_opt else {
            if !in_screensaver && app.warm_next_visible_cover() {
                app.render(&mut canvas, &fonts);
                if draw_failed(
                    fb.draw_y8(&canvas.pixels, width, height, false),
                    &mut consecutive_draw_errors,
                ) {
                    return Err("framebuffer draw failed repeatedly".into());
                }
            }
            continue;
        };
        if in_screensaver {
            continue;
        }
        last_activity = Instant::now();
        sleep_triggered_at = None;

        if let InputEvent::OrientationChanged { upside_down } = ev {
            fb.set_rotated_180(upside_down);
            app.render(&mut canvas, &fonts);
            if draw_failed(
                fb.draw_y8_mode(&canvas.pixels, width, height, RefreshMode::Gc16Partial),
                &mut consecutive_draw_errors,
            ) {
                return Err("framebuffer draw failed repeatedly".into());
            }
            continue;
        }

        match app.handle_event(ev, Some(&fonts)) {
            UpdateResult::None => {}
            UpdateResult::Redraw { flashing } => {
                app.render(&mut canvas, &fonts);
                if draw_failed(
                    fb.draw_y8(&canvas.pixels, width, height, flashing),
                    &mut consecutive_draw_errors,
                ) {
                    return Err("framebuffer draw failed repeatedly".into());
                }
            }
            UpdateResult::RedrawMode { mode } => {
                app.render(&mut canvas, &fonts);
                if draw_failed(
                    fb.draw_y8_mode(&canvas.pixels, width, height, mode),
                    &mut consecutive_draw_errors,
                ) {
                    return Err("framebuffer draw failed repeatedly".into());
                }
            }
            UpdateResult::RedrawRegion {
                top_y,
                height: reg_h,
                mode,
            } => {
                // Non-AUTO bands render the full frame, then
                // refresh only the band; AUTO reader bands render
                // just the band.
                if mode == RefreshMode::Auto {
                    app.render_reader_band(&mut canvas, &fonts, top_y, reg_h);
                } else {
                    app.render(&mut canvas, &fonts);
                }
                if draw_failed(
                    fb.draw_y8_region_mode(&canvas.pixels, width, height, top_y, reg_h, mode),
                    &mut consecutive_draw_errors,
                ) {
                    return Err("framebuffer draw failed repeatedly".into());
                }
            }
            UpdateResult::FetchAi => {
                // Draw loading state immediately so e-ink responds before network call
                app.render(&mut canvas, &fonts);
                if draw_failed(
                    fb.draw_y8(&canvas.pixels, width, height, false),
                    &mut consecutive_draw_errors,
                ) {
                    return Err("framebuffer draw failed repeatedly".into());
                }

                if let Some(req) = app.pending_ai_request() {
                    let ai_config = app.ai_config.clone();
                    let (tx, rx) = std::sync::mpsc::channel();
                    ai_rx = Some(rx);
                    std::thread::spawn(move || {
                        #[cfg(target_os = "linux")]
                        if !device::has_network_route() {
                            let msg = if device::get_wifi_enabled() == Some(false) {
                                "Wi-Fi 已关闭，请在「设置」中开启 Wi-Fi 后重试".to_string()
                            } else {
                                "当前未连接网络，请检查 Wi-Fi 连接后重试".to_string()
                            };
                            let _ = tx.send((req.request_id, req.cache_key, Err(msg)));
                            return;
                        }
                        let resp = match req.kind {
                            AiRequestKind::WordExplain => query_deepseek(
                                &ai_config,
                                &WordExplainInput {
                                    word: &req.word,
                                    title: &req.title,
                                    author: &req.author,
                                    chapter_title: Some(&req.chapter_title),
                                    sentence: &req.context,
                                    before_context: &req.before_context,
                                    after_context: &req.after_context,
                                    cached_term_meaning: req.cached_term_meaning.as_deref(),
                                },
                            ),
                            AiRequestKind::PassageTranslate => query_deepseek_passage_translate(
                                &ai_config,
                                &req.word,
                                &req.title,
                                &req.author,
                                &req.context,
                            ),
                            AiRequestKind::PassageExplain => query_deepseek_passage_explain(
                                &ai_config,
                                &PassageExplainInput {
                                    passage: &req.word,
                                    title: &req.title,
                                    author: &req.author,
                                    pub_year: None,
                                    chapter_title: Some(&req.chapter_title),
                                    before_context: &req.before_context,
                                    after_context: &req.after_context,
                                    cached_terms: &req.cached_terms,
                                },
                            ),
                        };
                        let _ = tx.send((req.request_id, req.cache_key, resp));
                    });
                }
            }
            UpdateResult::SetScreensaverCity => {
                if let Some((city, lat, lon)) = app.take_pending_screensaver_city() {
                    screensaver.set_city(city, lat, lon);
                }
                app.render(&mut canvas, &fonts);
                if draw_failed(
                    fb.draw_y8(&canvas.pixels, width, height, false),
                    &mut consecutive_draw_errors,
                ) {
                    return Err("framebuffer draw failed repeatedly".into());
                }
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
                if draw_failed(
                    fb.draw_y8(&canvas.pixels, width, height, false),
                    &mut consecutive_draw_errors,
                ) {
                    return Err("framebuffer draw failed repeatedly".into());
                }
            }
            UpdateResult::Exit => {
                eprintln!("[easydu] exit requested by user");
                if let Some(mut running) = ssh_service.take() {
                    running.stop();
                }
                break;
            }
        }

        // Whole-book page counts: show a notice frame first so
        // the layout of every chapter never looks like a freeze.
        if app.page_counts_pending() {
            app.render_page_count_notice(&mut canvas, &fonts);
            if draw_failed(
                fb.draw_y8(&canvas.pixels, width, height, false),
                &mut consecutive_draw_errors,
            ) {
                return Err("framebuffer draw failed repeatedly".into());
            }
            app.compute_pending_page_counts(Some(&fonts));
            app.render(&mut canvas, &fonts);
            if draw_failed(
                fb.draw_y8(&canvas.pixels, width, height, false),
                &mut consecutive_draw_errors,
            ) {
                return Err("framebuffer draw failed repeatedly".into());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draw_errors_are_fatal_only_after_consecutive_limit() {
        let mut errors = 0;
        for _ in 1..MAX_CONSECUTIVE_LOOP_ERRORS {
            assert!(!draw_failed(Err("boom".into()), &mut errors));
        }
        // A success resets the streak, so isolated hiccups never add up.
        assert!(!draw_failed(Ok(()), &mut errors));
        assert_eq!(errors, 0);
        for _ in 1..MAX_CONSECUTIVE_LOOP_ERRORS {
            assert!(!draw_failed(Err("boom".into()), &mut errors));
        }
        assert!(draw_failed(Err("boom".into()), &mut errors));
    }
}
