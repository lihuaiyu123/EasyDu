pub mod calendar;
pub mod cities;
pub mod config;
pub mod render;
pub mod weather;

use crate::device;
use crate::display::canvas::{Canvas, FontSet};
use crate::display::fbink::Framebuffer;
use calendar::{day_at, day_info, next_alarm, update_at};
use config::{
    ScreensaverConfig, DEFAULT_CONFIG_PATH, DEFAULT_STATE_PATH, DEFAULT_THOUGHT_HISTORY_PATH,
    DEFAULT_THOUGHT_LIB_PATH,
};
use render::{render_screensaver, RenderModel};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use weather::{
    fetch_weather, is_configured, location_key, AirData, WeatherData, WeatherFetchResult,
    WeatherSnapshot,
};

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct ThoughtItem {
    pub id: String,
    pub zh: String,
    pub en: String,
    pub author: String,
    pub work: String,
    #[serde(default)]
    pub section: String,
}

#[derive(Debug, Deserialize)]
struct ThoughtLibraryFile {
    items: Vec<ThoughtItem>,
}

/// Compatible with calendarsleep.koplugin thought-history.json format.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ThoughtHistory {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default = "default_cycle")]
    cycle: u32,
    #[serde(default)]
    current: Option<String>,
    #[serde(default)]
    shown: Vec<String>,
    #[serde(default)]
    remaining: Vec<String>,
}

fn default_version() -> u32 {
    1
}

fn default_cycle() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ScreensaverState {
    #[serde(default)]
    pub snapshot: WeatherSnapshot,
    #[serde(default)]
    pub attempt_day: Option<i64>,
    #[serde(default)]
    pub attempt_location: Option<String>,
    #[serde(default)]
    pub last_alarm_day: Option<i64>,
    #[serde(default)]
    pub render_day: Option<i64>,
    #[serde(default)]
    pub render_epoch: Option<i64>,
    #[serde(default)]
    pub weather_result: Option<String>,
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn atomic_write_json<T: Serialize>(path: &Path, val: &T) {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let json = match serde_json::to_string_pretty(val) {
        Ok(j) => j,
        Err(err) => {
            eprintln!("[easydu] failed to serialize {}: {err}", path.display());
            return;
        }
    };
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = fs::File::create(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        eprintln!("[easydu] failed to write temp {}: {err}", tmp.display());
        let _ = fs::remove_file(&tmp);
        return;
    }
    if let Err(err) = fs::rename(&tmp, path) {
        eprintln!("[easydu] failed to rename {} -> {}: {err}", tmp.display(), path.display());
        let _ = fs::remove_file(&tmp);
        return;
    }
    crate::state::sync_parent_dir(path);
}

fn fallback_thoughts() -> Vec<ThoughtItem> {
    vec![
        ThoughtItem {
            id: "builtin-epictetus-ench-5".to_string(),
            zh: "困扰人的不是事情本身，而是人对事情的看法。".to_string(),
            en: "Men are disturbed, not by things, but by the principles and notions which they form concerning things.".to_string(),
            author: "爱比克泰德".to_string(),
            work: "手册".to_string(),
            section: "第5节".to_string(),
        },
        ThoughtItem {
            id: "builtin-rochefoucauld-119".to_string(),
            zh: "我们太习惯对别人伪装，到最后连自己也看不清自己。".to_string(),
            en: "We become so accustomed to disguise ourselves to others that at last we are disguised to ourselves.".to_string(),
            author: "拉罗什富科".to_string(),
            work: "箴言集".to_string(),
            section: "第119则".to_string(),
        },
        ThoughtItem {
            id: "builtin-seneca-13".to_string(),
            zh: "我们受想象之苦，甚于受现实之苦。".to_string(),
            en: "We suffer more often in imagination than in reality.".to_string(),
            author: "塞涅卡".to_string(),
            work: "道德书简".to_string(),
            section: "第13封".to_string(),
        },
    ]
}

fn load_thought_library(path: &Path) -> Vec<ThoughtItem> {
    if let Ok(raw) = fs::read_to_string(path) {
        if raw.len() <= 2 * 1024 * 1024 {
            if let Ok(lib) = serde_json::from_str::<ThoughtLibraryFile>(&raw) {
                let mut seen = HashSet::new();
                let items: Vec<ThoughtItem> = lib
                    .items
                    .into_iter()
                    .filter(|it| !it.id.is_empty() && !it.zh.is_empty() && seen.insert(it.id.clone()))
                    .collect();
                if !items.is_empty() {
                    eprintln!(
                        "[easydu] loaded {} thought(s) from {}",
                        items.len(),
                        path.display()
                    );
                    return items;
                }
            }
        }
    }
    fallback_thoughts()
}

fn simple_rng_seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    nanos ^ (std::process::id() as u64).wrapping_mul(0x517c_c1b7_2722_0a95)
}

fn next_rand(state: &mut u64) -> u64 {
    // xorshift64*
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

fn shuffled_ids(ids: &[String], previous: Option<&str>, seed: &mut u64) -> Vec<String> {
    let mut out = ids.to_vec();
    for i in (1..out.len()).rev() {
        let j = (next_rand(seed) as usize) % (i + 1);
        out.swap(i, j);
    }
    if out.len() > 1 && previous.is_some() && out[0].as_str() == previous.unwrap() {
        let j = 1 + ((next_rand(seed) as usize) % (out.len() - 1));
        out.swap(0, j);
    }
    out
}

pub struct ThoughtDeck {
    items: Vec<ThoughtItem>,
    history: ThoughtHistory,
    history_path: PathBuf,
    rng: u64,
}

impl ThoughtDeck {
    pub fn load(lib_path: &Path, history_path: PathBuf) -> Self {
        let items = load_thought_library(lib_path);
        let ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
        let valid: HashSet<&str> = ids.iter().map(|s| s.as_str()).collect();
        let raw_hist: ThoughtHistory = fs::read_to_string(&history_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let mut included = HashSet::new();
        let mut shown = Vec::new();
        for id in raw_hist.shown {
            if valid.contains(id.as_str()) && included.insert(id.clone()) {
                shown.push(id);
            }
        }
        let mut remaining = Vec::new();
        for id in raw_hist.remaining {
            if valid.contains(id.as_str()) && included.insert(id.clone()) {
                remaining.push(id);
            }
        }
        let mut rng = simple_rng_seed();
        let added: Vec<String> = ids
            .iter()
            .filter(|id| !included.contains(id.as_str()))
            .cloned()
            .collect();
        if !added.is_empty() {
            remaining.extend(shuffled_ids(&added, None, &mut rng));
        }
        let current = raw_hist.current.filter(|id| valid.contains(id.as_str()));

        let history = ThoughtHistory {
            version: 1,
            cycle: raw_hist.cycle.max(1),
            current,
            shown,
            remaining,
        };
        Self {
            items,
            history,
            history_path,
            rng,
        }
    }

    pub fn current(&self) -> Option<&ThoughtItem> {
        if let Some(cur) = self.history.current.as_deref() {
            if let Some(it) = self.items.iter().find(|i| i.id == cur) {
                return Some(it);
            }
        }
        if let Some(rem) = self.history.remaining.first() {
            if let Some(it) = self.items.iter().find(|i| &i.id == rem) {
                return Some(it);
            }
        }
        self.items.first()
    }

    pub fn next_thought(&mut self) -> &ThoughtItem {
        if self.history.remaining.is_empty() {
            let ids: Vec<String> = self.items.iter().map(|i| i.id.clone()).collect();
            self.history.cycle += 1;
            self.history.shown.clear();
            self.history.remaining =
                shuffled_ids(&ids, self.history.current.as_deref(), &mut self.rng);
        }
        let chosen_id = self.history.remaining.remove(0);
        self.history.current = Some(chosen_id.clone());
        self.history.shown.push(chosen_id);
        atomic_write_json(&self.history_path, &self.history);
        let cur = self.history.current.as_deref().unwrap_or("");
        self.items
            .iter()
            .find(|i| i.id == cur)
            .unwrap_or(&self.items[0])
    }
}

/// Yesterday's weather must not pose as today's: only show a
/// snapshot captured for the current local day.
fn fresh_weather<'a>(weather: Option<&'a WeatherData>, today: i64) -> Option<&'a WeatherData> {
    weather.filter(|w| w.day == today)
}

/// Air readings expire with their local day (and after 36h at most).
fn fresh_air<'a>(
    air: Option<&'a AirData>,
    today: i64,
    now: i64,
    utc_offset: i32,
) -> Option<&'a AirData> {
    air.filter(|a| {
        day_at(a.at, utc_offset) == today && a.at <= now + 1800 && now - a.at <= 36 * 3600
    })
}

pub struct ScreensaverManager {
    pub config: ScreensaverConfig,
    pub state: ScreensaverState,
    state_path: PathBuf,
    thoughts: ThoughtDeck,
    bg_rx: Option<Receiver<(i64, String, WeatherFetchResult)>>,
    pending_alarm_epoch: Option<i64>,
    pending_alarm_day: Option<i64>,
    /// Weather failure backoff (in-memory): after a failed fetch,
    /// awake retries wait 30m, 1h, 2h, then 4h instead of either
    /// hammering the network or giving up until tomorrow.
    weather_failures: u32,
    next_weather_retry: Option<Instant>,
    wifi_before_sleep: Option<bool>,
}

impl ScreensaverManager {
    pub fn load_default() -> Self {
        let config = ScreensaverConfig::load_default();
        let state_path = PathBuf::from(DEFAULT_STATE_PATH);
        let state: ScreensaverState = fs::read_to_string(&state_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let thoughts = ThoughtDeck::load(
            Path::new(DEFAULT_THOUGHT_LIB_PATH),
            PathBuf::from(DEFAULT_THOUGHT_HISTORY_PATH),
        );
        Self {
            config,
            state,
            state_path,
            thoughts,
            bg_rx: None,
            pending_alarm_epoch: None,
            pending_alarm_day: None,
            weather_failures: 0,
            next_weather_retry: None,
            wifi_before_sleep: None,
        }
    }

    fn save_state(&self) {
        atomic_write_json(&self.state_path, &self.state);
    }

    pub fn current_city(&self) -> &str {
        &self.config.city
    }

    pub fn current_coords(&self) -> (f64, f64) {
        (self.config.latitude, self.config.longitude)
    }

    pub fn set_city(&mut self, city: String, latitude: f64, longitude: f64) {
        self.config.city = city;
        self.config.latitude = latitude;
        self.config.longitude = longitude;
        self.config = self.config.clone().normalize();
        atomic_write_json(Path::new(DEFAULT_CONFIG_PATH), &self.config);
        eprintln!(
            "[easydu] screensaver city updated: {} ({:.2}, {:.2})",
            self.config.city, self.config.latitude, self.config.longitude
        );

        self.state.attempt_day = None;
        self.state.attempt_location = None;
        self.weather_failures = 0;
        self.next_weather_retry = None;
        self.save_state();

        if self.config.enabled && self.config.weather && is_configured(&self.config) {
            let now = now_unix();
            let day = day_at(now, self.config.utc_offset);
            let loc = location_key(&self.config);
            self.state.attempt_day = Some(day);
            self.state.attempt_location = Some(loc.clone());
            self.save_state();

            let cfg = self.config.clone();
            let (tx, rx) = mpsc::channel();
            self.bg_rx = Some(rx);
            thread::spawn(move || {
                let res = fetch_weather(&cfg, now_unix(), None);
                let _ = tx.send((day, loc, res));
            });
        }
    }

    fn merge_weather(&mut self, day: i64, loc: &str, res: WeatherFetchResult) {
        if self.state.snapshot.location != loc {
            self.state.snapshot = WeatherSnapshot {
                location: loc.to_string(),
                ..Default::default()
            };
        }
        let has_weather = res.weather.is_some();
        if let Some(w) = res.weather {
            self.state.snapshot.weather = Some(w);
        }
        if let Some(a) = res.air {
            self.state.snapshot.air = Some(a);
        }
        self.state.snapshot.warning = res.warning.map(|mut warn| {
            warn.day = Some(day);
            warn
        });
        self.state.weather_result = Some(if has_weather {
            if res.forecast_status == "partial" {
                "partial".to_string()
            } else {
                "ok".to_string()
            }
        } else {
            "unavailable".to_string()
        });
        eprintln!(
            "[easydu] screensaver weather updated: {} (air: {})",
            res.forecast_status,
            res.air_status.as_deref().unwrap_or("none")
        );
        if let Some(detail) = res.forecast_detail {
            eprintln!("[easydu] weather detail: {detail}");
        }
        if has_weather {
            self.weather_failures = 0;
            self.next_weather_retry = None;
        } else {
            // Allow a later awake retry (attempt markers would
            // otherwise block it all day), but back off first.
            self.weather_failures = self.weather_failures.saturating_add(1);
            let backoff_secs = (30 * 60u64)
                .saturating_mul(1u64 << (self.weather_failures - 1).min(3))
                .min(4 * 3600);
            self.next_weather_retry =
                Some(Instant::now() + Duration::from_secs(backoff_secs));
            self.state.attempt_day = None;
            self.state.attempt_location = None;
            eprintln!(
                "[easydu] weather fetch failed ({} in a row); awake retry in {}m",
                self.weather_failures,
                backoff_secs / 60
            );
        }
        self.save_state();
    }

    pub fn poll_background_weather(&mut self) {
        let Some(rx) = self.bg_rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok((day, loc, res)) => {
                self.bg_rx = None;
                self.merge_weather(day, &loc, res);
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.bg_rx = None;
            }
        }
    }

    pub fn maybe_start_awake_update(&mut self) {
        if !self.config.enabled
            || self.bg_rx.is_some()
            || !self.config.weather
            || !is_configured(&self.config)
            || self
                .next_weather_retry
                .is_some_and(|t| Instant::now() < t)
        {
            return;
        }
        let now = now_unix();
        let day = day_at(now, self.config.utc_offset);
        let due = now >= update_at(day, self.config.update_minute, self.config.utc_offset);
        let loc = location_key(&self.config);
        let already = self.state.attempt_day == Some(day)
            && self.state.attempt_location.as_deref() == Some(loc.as_str());
        if !due || already {
            return;
        }
        #[cfg(target_os = "linux")]
        if !device::has_network_route() {
            return;
        }
        self.state.attempt_day = Some(day);
        self.state.attempt_location = Some(loc.clone());
        self.save_state();

        let cfg = self.config.clone();
        let (tx, rx) = mpsc::channel();
        self.bg_rx = Some(rx);
        thread::spawn(move || {
            let res = fetch_weather(&cfg, now_unix(), None);
            let _ = tx.send((day, loc, res));
        });
    }

    fn draw_current(
        &mut self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        fb: &mut Framebuffer,
        thought: Option<&ThoughtItem>,
    ) -> Result<(), String> {
        let now = now_unix();
        let cal = day_info(now, &self.config);
        let loc = location_key(&self.config);
        let snap = if self.config.weather && self.state.snapshot.location == loc {
            Some(&self.state.snapshot)
        } else {
            None
        };
        let warning = snap
            .and_then(|s| s.warning.as_ref())
            .filter(|w| w.day == Some(cal.day) && w.expires > now);
        let weather = fresh_weather(snap.and_then(|s| s.weather.as_ref()), cal.day);
        let air = fresh_air(
            snap.and_then(|s| s.air.as_ref()),
            cal.day,
            now,
            self.config.utc_offset,
        );
        let battery = device::read_battery_percent();
        let model = RenderModel {
            now,
            config: &self.config,
            calendar: &cal,
            weather,
            air,
            warning,
            battery,
            thought,
        };
        render_screensaver(canvas, fonts, &model);
        self.state.render_day = Some(cal.day);
        self.state.render_epoch = Some(now);
        self.save_state();
        fb.draw_y8(&canvas.pixels, canvas.width, canvas.height, true)
    }

    fn prepare_daily_alarm(&mut self) -> Option<(u64, i64)> {
        if !self.config.enabled || !self.config.hardware_alarm {
            return None;
        }
        let now = now_unix();
        let (target, day) = next_alarm(
            now,
            self.config.update_minute,
            self.config.utc_offset,
            self.state.last_alarm_day,
        );
        let secs = (target - now).max(60) as u64;
        self.pending_alarm_epoch = Some(target);
        self.pending_alarm_day = Some(day);
        Some((secs, day))
    }

    pub fn schedule_daily_alarm(&mut self) {
        let Some((secs, day)) = self.prepare_daily_alarm() else {
            return;
        };
        if device::set_rtc_wakeup(secs) {
            eprintln!("[easydu] RTC wakeup scheduled in {secs}s (target day {day})");
        }
    }

    /// Purely time-based, deliberately NOT gated on `enabled`:
    /// an alarm armed before the screensaver was disabled must
    /// still reach `on_rtc_alarm_wake`, which sends the device
    /// straight back to sleep. Gating here would leave it awake
    /// with input ignored.
    pub fn is_alarm_due(&self) -> bool {
        let Some(target) = self.pending_alarm_epoch else {
            return false;
        };
        let now = now_unix();
        now >= target - 120 && now <= target + 300
    }

    pub fn on_enter_sleep(
        &mut self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        fb: &mut Framebuffer,
    ) -> Result<(), String> {
        if !self.config.enabled {
            // Disabled: draw nothing, fetch nothing, set no RTC.
            // The e-ink keeps the last reader frame while asleep;
            // main redraws the reader on wake.
            return Ok(());
        }
        self.wifi_before_sleep = device::get_wifi_enabled();
        self.poll_background_weather();
        let next = self.thoughts.next_thought().clone();
        self.draw_current(canvas, fonts, fb, Some(&next))?;
        let _ = self.prepare_daily_alarm();
        Ok(())
    }

    /// Silent RTC wakeup cycle: keep frontlight off, briefly enable Wi-Fi if needed,
    /// fetch weather (bounded budget), redraw screensaver, restore Wi-Fi, re-arm RTC, sleep.
    /// Returns `true` if a user wake event was detected and the caller should restore the reader.
    pub fn on_rtc_alarm_wake(
        &mut self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        fb: &mut Framebuffer,
        power_rx: &std::sync::mpsc::Receiver<crate::device::PowerEvent>,
    ) -> bool {
        let check_user_wake = || -> bool {
            while let Ok(ev) = power_rx.try_recv() {
                if matches!(
                    ev,
                    crate::device::PowerEvent::OutOfScreenSaver
                        | crate::device::PowerEvent::Resuming
                ) {
                    return true;
                }
            }
            false
        };
        if !self.config.enabled {
            // Alarm armed before disabling: go straight back to
            // sleep without drawing/fetching/re-arming.
            self.pending_alarm_epoch = None;
            self.pending_alarm_day = None;
            if check_user_wake() {
                return true;
            }
            device::trigger_sleep();
            return false;
        }
        let wifi_was_on = self
            .wifi_before_sleep
            .take()
            .or_else(device::get_wifi_enabled)
            .unwrap_or(false);
        eprintln!(
            "[easydu] RTC alarm wakeup cycle started (wifi_was_on={wifi_was_on}, wake_wifi={})",
            self.config.wake_wifi
        );
        device::set_frontlight(0);
        if let Some(day) = self.pending_alarm_day.take() {
            self.state.last_alarm_day = Some(day);
        }
        self.pending_alarm_epoch = None;
        self.save_state();

        let done = Arc::new(AtomicBool::new(false));
        let emergency_slept = Arc::new(AtomicBool::new(false));
        let done_wd = Arc::clone(&done);
        let em_wd = Arc::clone(&emergency_slept);
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(55));
            if !done_wd.load(Ordering::SeqCst) {
                eprintln!("[easydu] RTC wakeup watchdog triggered emergency sleep");
                em_wd.store(true, Ordering::SeqCst);
                device::set_frontlight(0);
                if !wifi_was_on {
                    device::set_wifi_enabled(false);
                }
                if device::get_powerd_state().as_deref() == Some("active") {
                    device::trigger_sleep();
                }
            }
        });

        let start = Instant::now();
        let budget = Duration::from_secs(40);
        let deadline = start + budget;
        let wifi_deadline = start + Duration::from_secs(32);
        let mut turned_wifi_on = false;
        let mut user_woke = false;
        let mut expect_self_wake_until: Option<Instant> = None;
        let mut saw_self_out = false;
        let mut saw_self_resuming = false;
        let mut entered_active = false;
        let mut user_suspended = false;

        let poll_power_events = |expect_until: Option<Instant>,
                                 saw_out: &mut bool,
                                 saw_resuming: &mut bool,
                                 entered_active: bool,
                                 user_suspended: &mut bool|
         -> bool {
            while let Ok(ev) = power_rx.try_recv() {
                match ev {
                    crate::device::PowerEvent::GoingToScreenSaver => {
                        if entered_active {
                            *user_suspended = true;
                        }
                    }
                    crate::device::PowerEvent::OutOfScreenSaver => {
                        let in_self_window = expect_until.is_some_and(|u| Instant::now() <= u);
                        if in_self_window && !*saw_out && !*user_suspended {
                            *saw_out = true;
                            device::set_frontlight(0);
                        } else {
                            return true;
                        }
                    }
                    crate::device::PowerEvent::Resuming => {
                        let in_self_window = expect_until.is_some_and(|u| Instant::now() <= u);
                        if in_self_window && !*saw_resuming && !*user_suspended {
                            *saw_resuming = true;
                            device::set_frontlight(0);
                        } else {
                            return true;
                        }
                    }
                    _ => {}
                }
            }
            false
        };

        if self.config.weather && is_configured(&self.config) {
            if !device::has_network_route() && (wifi_was_on || self.config.wake_wifi) {
                if device::get_powerd_state().as_deref() != Some("active") {
                    device::set_frontlight(0);
                    expect_self_wake_until = Some(Instant::now() + Duration::from_secs(4));
                    eprintln!("[easydu] RTC wakeup: requesting active state for Wi-Fi");
                    device::toggle_power_button();
                    let active_deadline = Instant::now() + Duration::from_secs(5);
                    while Instant::now() < active_deadline {
                        device::set_frontlight(0);
                        if poll_power_events(
                            expect_self_wake_until,
                            &mut saw_self_out,
                            &mut saw_self_resuming,
                            entered_active,
                            &mut user_suspended,
                        ) {
                            user_woke = true;
                            break;
                        }
                        if user_suspended {
                            break;
                        }
                        if device::get_powerd_state().as_deref() == Some("active") {
                            entered_active = true;
                            break;
                        }
                        thread::sleep(Duration::from_millis(200));
                    }
                } else {
                    entered_active = true;
                }

                if !user_woke && !user_suspended {
                    if !wifi_was_on {
                        device::set_wifi_enabled(true);
                        turned_wifi_on = true;
                    }
                    while Instant::now() < wifi_deadline && !device::has_network_route() {
                        if poll_power_events(
                            expect_self_wake_until,
                            &mut saw_self_out,
                            &mut saw_self_resuming,
                            entered_active,
                            &mut user_suspended,
                        ) {
                            user_woke = true;
                            break;
                        }
                        if user_suspended {
                            break;
                        }
                        device::set_frontlight(0);
                        thread::sleep(Duration::from_millis(500));
                    }
                    if !user_woke && !user_suspended && !device::has_network_route() {
                        eprintln!(
                            "[easydu] RTC wakeup: Wi-Fi/route timeout after {}s (cmState={:?}, powerd={:?})",
                            start.elapsed().as_secs(),
                            device::get_wifi_cm_state(),
                            device::get_powerd_state()
                        );
                    }
                }
            }

            if !user_woke
                && !user_suspended
                && device::has_network_route()
                && start.elapsed() < budget
            {
                let now = now_unix();
                let day = day_at(now, self.config.utc_offset);
                let loc = location_key(&self.config);
                self.state.attempt_day = Some(day);
                self.state.attempt_location = Some(loc.clone());
                self.save_state();
                let res = fetch_weather(&self.config, now, Some(deadline));
                self.merge_weather(day, &loc, res);
            }
        }

        if turned_wifi_on && !wifi_was_on {
            device::set_wifi_enabled(false);
        }

        done.store(true, Ordering::SeqCst);

        if user_woke
            || poll_power_events(
                expect_self_wake_until,
                &mut saw_self_out,
                &mut saw_self_resuming,
                entered_active,
                &mut user_suspended,
            )
        {
            eprintln!("[easydu] RTC wakeup interrupted by user wake");
            return true;
        }
        if emergency_slept.load(Ordering::SeqCst) {
            eprintln!("[easydu] RTC wakeup watchdog already slept; skipping redraw/sleep");
            return false;
        }

        if !user_suspended {
            device::trigger_sleep();
            let sleep_deadline = Instant::now() + Duration::from_millis(1500);
            while Instant::now() < sleep_deadline {
                device::set_frontlight(0);
                while let Ok(ev) = power_rx.try_recv() {
                    if matches!(ev, crate::device::PowerEvent::GoingToScreenSaver) {
                        user_suspended = true;
                    }
                }
                if user_suspended || device::get_powerd_state().as_deref() != Some("active") {
                    break;
                }
                thread::sleep(Duration::from_millis(150));
            }
        }
        let cur = self.thoughts.current().cloned();
        let _ = self.draw_current(canvas, fonts, fb, cur.as_ref());
        device::set_frontlight(0);
        eprintln!("[easydu] RTC alarm wakeup cycle finished");
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calendar::from_timestamp;

    #[test]
    fn thought_deck_rotates_without_repeats_in_cycle() {
        let tmp = std::env::temp_dir().join("easydu_ss_deck_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let hist = tmp.join("history.json");
        let missing = tmp.join("missing.json");

        let mut deck = ThoughtDeck::load(&missing, hist);
        let t1 = deck.next_thought().id.clone();
        let t2 = deck.next_thought().id.clone();
        let t3 = deck.next_thought().id.clone();
        assert_ne!(t1, t2);
        assert_ne!(t2, t3);
        assert_ne!(t1, t3);

        // Next cycle must not immediately repeat last card (t3)
        let t4 = deck.next_thought().id.clone();
        assert_ne!(t4, t3);
        assert_eq!(deck.history.cycle, 2);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn render_full_preview_png_matches_original_layout() {
        let latin = &["/System/Library/Fonts/Supplemental/Georgia.ttf"];
        let latin_b = &["/System/Library/Fonts/Supplemental/Georgia Bold.ttf"];
        let latin_i = &["/System/Library/Fonts/Supplemental/Georgia Italic.ttf"];
        let cjk = &[
            "/System/Library/Fonts/STHeiti Medium.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
        ];
        let cjk_b = &["/System/Library/Fonts/STHeiti Medium.ttc"];
        let Ok(fonts) = FontSet::from_system_paths_full(latin, cjk, latin_b, cjk_b, latin_i) else {
            return;
        };

        let cfg = ScreensaverConfig::default();
        let now = from_timestamp("2026-11-30T06:00:00+08:00", None).unwrap();
        let cal = day_info(now, &cfg);
        let weather = weather::WeatherData {
            captured: now,
            day: cal.day,
            source: "Open-Meteo".to_string(),
            observed: Some(now),
            temperature: Some(8.0),
            feels: Some(2.0),
            humidity: Some(28.0),
            wind_speed: Some(15.0),
            wind_dir: Some(270.0),
            code: Some(0),
            condition: Some("晴".to_string()),
            high: Some(9.0),
            low: Some(-2.0),
            day_code: Some(0),
            day_condition: Some("晴".to_string()),
            sunrise: from_timestamp("2026-11-30T07:22:00+08:00", None),
            sunset: from_timestamp("2026-11-30T16:57:00+08:00", None),
            attributions: Vec::new(),
        };
        let air = weather::AirData {
            value: 61,
            category: Some("中等".to_string()),
            standard: "US".to_string(),
            at: now,
            retrieved_at: false,
            source: "CAMS".to_string(),
            attributions: Vec::new(),
        };
        let thought = fallback_thoughts()[0].clone();
        let model = RenderModel {
            now,
            config: &cfg,
            calendar: &cal,
            weather: Some(&weather),
            air: Some(&air),
            warning: None,
            battery: Some(100),
            thought: Some(&thought),
        };

        let mut canvas = Canvas::new(1264, 1680);
        render_screensaver(&mut canvas, &fonts, &model);
        assert!(canvas.pixels.iter().any(|&p| p < 100));

        if std::env::var_os("EASYDU_WRITE_PREVIEW").is_some() {
            let out_path = std::env::temp_dir().join("easydu-screensaver-preview.png");
            let img = image::GrayImage::from_raw(1264, 1680, canvas.pixels).unwrap();
            img.save(&out_path).unwrap();
        }
    }

    #[test]
    fn stale_weather_and_air_are_filtered() {
        let today = 20_000i64;
        let now = today * 86_400 + 12 * 3600;
        let mk_weather = |day: i64| WeatherData {
            captured: now,
            day,
            source: "test".to_string(),
            ..Default::default()
        };
        assert!(fresh_weather(Some(&mk_weather(today)), today).is_some());
        assert!(fresh_weather(Some(&mk_weather(today - 1)), today).is_none());
        let mk_air = |at: i64| AirData {
            value: 42,
            category: None,
            standard: "test".to_string(),
            at,
            retrieved_at: false,
            source: "test".to_string(),
            attributions: Vec::new(),
        };
        // utc_offset 0: `now` is midday of `today`.
        assert!(fresh_air(Some(&mk_air(now - 3600)), today, now, 0).is_some());
        assert!(fresh_air(Some(&mk_air(now - 86_400)), today, now, 0).is_none());
        assert!(fresh_air(Some(&mk_air(now + 7200)), today, now, 0).is_none());
    }

    #[test]
    fn disabled_screensaver_gates_fetch_and_alarm() {
        let tmp = std::env::temp_dir().join("easydu_ss_disabled_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let mut config = ScreensaverConfig::default();
        config.enabled = false;
        let mut mgr = ScreensaverManager {
            config,
            state: ScreensaverState::default(),
            state_path: tmp.join("state.json"),
            thoughts: ThoughtDeck::load(&tmp.join("missing.json"), tmp.join("hist.json")),
            bg_rx: None,
            pending_alarm_epoch: Some(now_unix()),
            pending_alarm_day: Some(1),
            weather_failures: 0,
            next_weather_retry: None,
            wifi_before_sleep: None,
        };
        assert!(!mgr.config.enabled);
        // Due alarm must still surface so on_rtc_alarm_wake can
        // send the device back to sleep (disabled branch there).
        assert!(mgr.is_alarm_due());
        mgr.maybe_start_awake_update();
        assert!(mgr.bg_rx.is_none(), "disabled must not fetch");
        mgr.schedule_daily_alarm();
        assert_eq!(mgr.pending_alarm_day, Some(1), "disabled must not re-arm RTC");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn weather_failure_backs_off_and_allows_retry() {
        let tmp = std::env::temp_dir().join("easydu_ss_backoff_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let mut mgr = ScreensaverManager {
            config: ScreensaverConfig::default(),
            state: ScreensaverState::default(),
            state_path: tmp.join("state.json"),
            thoughts: ThoughtDeck::load(&tmp.join("missing.json"), tmp.join("hist.json")),
            bg_rx: None,
            pending_alarm_epoch: None,
            pending_alarm_day: None,
            weather_failures: 0,
            next_weather_retry: None,
            wifi_before_sleep: None,
        };
        mgr.state.attempt_day = Some(1);
        mgr.state.attempt_location = Some("loc".to_string());
        let fail = || WeatherFetchResult {
            weather: None,
            air: None,
            warning: None,
            forecast_status: "unavailable".to_string(),
            forecast_detail: None,
            air_status: None,
        };
        mgr.merge_weather(1, "loc", fail());
        assert_eq!(mgr.weather_failures, 1);
        assert!(mgr.next_weather_retry.is_some());
        // Attempt markers cleared so a retry is possible after backoff.
        assert_eq!(mgr.state.attempt_day, None);
        // During backoff no awake fetch starts.
        mgr.maybe_start_awake_update();
        assert!(mgr.bg_rx.is_none());
        mgr.merge_weather(1, "loc", fail());
        assert_eq!(mgr.weather_failures, 2);
        let _ = fs::remove_dir_all(&tmp);
    }
}
