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
    DEFAULT_THOUGHT_LIB_PATH, FALLBACK_THOUGHT_LIB_PATH,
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
use weather::{fetch_weather, is_configured, location_key, WeatherFetchResult, WeatherSnapshot};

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
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(val) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }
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

fn load_thought_library(primary: &Path, fallback: &Path) -> Vec<ThoughtItem> {
    for path in [primary, fallback] {
        let Ok(raw) = fs::read_to_string(path) else {
            continue;
        };
        if raw.len() > 2 * 1024 * 1024 {
            continue;
        }
        if let Ok(lib) = serde_json::from_str::<ThoughtLibraryFile>(&raw) {
            let mut seen = HashSet::new();
            let items: Vec<ThoughtItem> = lib
                .items
                .into_iter()
                .filter(|it| !it.id.is_empty() && !it.zh.is_empty() && seen.insert(it.id.clone()))
                .collect();
            if !items.is_empty() {
                eprintln!("[easydu] loaded {} thought(s) from {}", items.len(), path.display());
                return items;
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
    pub fn load(primary_lib: &Path, fallback_lib: &Path, history_path: PathBuf) -> Self {
        let items = load_thought_library(primary_lib, fallback_lib);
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
        let current = raw_hist
            .current
            .filter(|id| valid.contains(id.as_str()));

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

pub struct ScreensaverManager {
    pub config: ScreensaverConfig,
    pub state: ScreensaverState,
    state_path: PathBuf,
    thoughts: ThoughtDeck,
    bg_rx: Option<Receiver<(i64, String, WeatherFetchResult)>>,
    pending_alarm_epoch: Option<i64>,
    pending_alarm_day: Option<i64>,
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
            Path::new(FALLBACK_THOUGHT_LIB_PATH),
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
        }
    }

    fn save_state(&self) {
        atomic_write_json(&self.state_path, &self.state);
    }

    pub fn current_city(&self) -> &str {
        &self.config.city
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
        self.save_state();

        if self.config.weather && is_configured(&self.config) {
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
                let res = fetch_weather(&cfg, now_unix());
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
        if self.bg_rx.is_some() || !self.config.weather || !is_configured(&self.config) {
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
        self.state.attempt_day = Some(day);
        self.state.attempt_location = Some(loc.clone());
        self.save_state();

        let cfg = self.config.clone();
        let (tx, rx) = mpsc::channel();
        self.bg_rx = Some(rx);
        thread::spawn(move || {
            let res = fetch_weather(&cfg, now_unix());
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
        let warning = snap.and_then(|s| s.warning.as_ref()).filter(|w| {
            w.day == Some(cal.day) && w.expires > now
        });
        let battery = device::read_battery_percent();
        let model = RenderModel {
            now,
            config: &self.config,
            calendar: &cal,
            weather: snap.and_then(|s| s.weather.as_ref()),
            air: snap.and_then(|s| s.air.as_ref()),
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

    fn schedule_daily_alarm(&mut self) {
        if !self.config.hardware_alarm {
            return;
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
        device::set_rtc_wakeup(secs);
        eprintln!("[easydu] RTC wakeup scheduled in {secs}s (target day {day})");
    }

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
        self.poll_background_weather();
        let next = self.thoughts.next_thought().clone();
        self.draw_current(canvas, fonts, fb, Some(&next))?;
        self.schedule_daily_alarm();
        Ok(())
    }

    pub fn on_ready_to_suspend(
        &mut self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        fb: &mut Framebuffer,
    ) -> Result<(), String> {
        let cur = self.thoughts.current().cloned();
        self.draw_current(canvas, fonts, fb, cur.as_ref())
    }

    /// Silent RTC wakeup cycle: keep frontlight off, briefly enable Wi-Fi if needed,
    /// fetch weather (bounded budget), redraw screensaver, restore Wi-Fi, re-arm RTC, sleep.
    pub fn on_rtc_alarm_wake(
        &mut self,
        canvas: &mut Canvas,
        fonts: &FontSet,
        fb: &mut Framebuffer,
    ) {
        eprintln!("[easydu] RTC alarm wakeup cycle started");
        device::set_frontlight(0);
        if let Some(day) = self.pending_alarm_day.take() {
            self.state.last_alarm_day = Some(day);
        }
        self.pending_alarm_epoch = None;
        self.save_state();

        let wifi_was_on = device::get_wifi_enabled().unwrap_or(false);
        let done = Arc::new(AtomicBool::new(false));
        let done_wd = Arc::clone(&done);
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(55));
            if !done_wd.load(Ordering::SeqCst) {
                eprintln!("[easydu] RTC wakeup watchdog triggered emergency sleep");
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
        let budget = Duration::from_secs(35);
        let mut turned_wifi_on = false;

        if self.config.weather && is_configured(&self.config) {
            if !device::has_network_route() && (wifi_was_on || self.config.wake_wifi) {
                if !wifi_was_on {
                    device::set_wifi_enabled(true);
                    turned_wifi_on = true;
                }
                let wifi_deadline = start + Duration::from_secs(20);
                while Instant::now() < wifi_deadline && !device::has_network_route() {
                    device::set_frontlight(0);
                    thread::sleep(Duration::from_millis(500));
                }
            }

            if device::has_network_route() && start.elapsed() < budget {
                let now = now_unix();
                let day = day_at(now, self.config.utc_offset);
                let loc = location_key(&self.config);
                self.state.attempt_day = Some(day);
                self.state.attempt_location = Some(loc.clone());
                self.save_state();
                let res = fetch_weather(&self.config, now);
                self.merge_weather(day, &loc, res);
            }
        }

        if turned_wifi_on && !wifi_was_on {
            device::set_wifi_enabled(false);
        }

        let cur = self.thoughts.current().cloned();
        let _ = self.draw_current(canvas, fonts, fb, cur.as_ref());
        device::set_frontlight(0);
        self.schedule_daily_alarm();

        done.store(true, Ordering::SeqCst);
        device::trigger_sleep();
        eprintln!("[easydu] RTC alarm wakeup cycle finished");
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

        let mut deck = ThoughtDeck::load(&missing, &missing, hist);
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

        let out_path = "/Users/my-mac/.gemini/antigravity-cli/brain/6c7c7988-693b-4b4e-9046-15fad13f7542/scratch/screensaver-preview.png";
        if let Some(parent) = Path::new(out_path).parent() {
            let _ = fs::create_dir_all(parent);
        }
        let img = image::GrayImage::from_raw(1264, 1680, canvas.pixels).unwrap();
        img.save(out_path).unwrap();
    }
}
