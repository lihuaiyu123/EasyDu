use crate::screensaver::calendar::from_date;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

pub const DEFAULT_CONFIG_PATH: &str = "/mnt/us/easydu/screensaver-config.json";
pub const FALLBACK_KOREADER_CONFIG_PATH: &str =
    "/mnt/us/koreader/settings/calendarsleep/config.json";
pub const DEFAULT_STATE_PATH: &str = "/mnt/us/easydu/screensaver-state.json";
pub const DEFAULT_THOUGHT_LIB_PATH: &str = "/mnt/us/easydu/thoughts.json";
pub const FALLBACK_THOUGHT_LIB_PATH: &str =
    "/mnt/us/koreader/plugins/calendarsleep.koplugin/library/phase1.json";
pub const DEFAULT_THOUGHT_HISTORY_PATH: &str = "/mnt/us/easydu/thought-history.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EventItem {
    pub title: String,
    pub date: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreensaverConfig {
    pub enabled: bool,
    pub hardware_alarm: bool,
    pub weather: bool,
    pub wake_wifi: bool,
    pub weather_provider: String,
    pub city: String,
    pub latitude: f64,
    pub longitude: f64,
    pub update_minute: u32,
    pub utc_offset: i32,
    #[serde(deserialize_with = "deserialize_events")]
    pub events: Vec<EventItem>,
    pub qweather_host: Option<String>,
    pub qweather_key: Option<String>,
}

fn deserialize_events<'de, D>(deserializer: D) -> Result<Vec<EventItem>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Array(items) => serde_json::from_value(serde_json::Value::Array(items))
            .map_err(serde::de::Error::custom),
        serde_json::Value::Object(items) if items.is_empty() => Ok(Vec::new()),
        _ => Err(serde::de::Error::custom(
            "events must be an array or an empty object",
        )),
    }
}

impl Default for ScreensaverConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hardware_alarm: true,
            weather: true,
            wake_wifi: true,
            weather_provider: "qweather".to_string(),
            city: "蔚县".to_string(),
            latitude: 39.84,
            longitude: 114.59,
            update_minute: 360,
            utc_offset: 480,
            events: Vec::new(),
            qweather_host: None,
            qweather_key: None,
        }
    }
}

pub fn valid_qweather_host(host: &str) -> bool {
    if host.len() > 127 || !host.ends_with(".qweatherapi.com") {
        return false;
    }
    if host.len() <= ".qweatherapi.com".len() {
        return false;
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
    {
        return false;
    }
    for label in host.split('.') {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        let bytes = label.as_bytes();
        let first_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
        let last_ok =
            bytes[bytes.len() - 1].is_ascii_lowercase() || bytes[bytes.len() - 1].is_ascii_digit();
        if !first_ok || !last_ok {
            return false;
        }
    }
    true
}

pub fn valid_qweather_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 160
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn clean_short_text(value: &str, limit: usize) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > limit {
        return None;
    }
    if trimmed.bytes().any(|b| b < 32 || b == 127) {
        return None;
    }
    Some(trimmed.to_string())
}

impl ScreensaverConfig {
    pub fn qweather_ready(&self) -> bool {
        match (self.qweather_host.as_deref(), self.qweather_key.as_deref()) {
            (Some(host), Some(key)) => valid_qweather_host(host) && valid_qweather_key(key),
            _ => false,
        }
    }

    pub fn normalize(mut self) -> Self {
        let def = Self::default();
        if self.weather_provider != "open-meteo" {
            self.weather_provider = "qweather".to_string();
        }
        self.city = clean_short_text(&self.city, 60).unwrap_or(def.city);
        if !(self.latitude.is_finite()
            && (-90.0..=90.0).contains(&self.latitude)
            && self.longitude.is_finite()
            && (-180.0..=180.0).contains(&self.longitude))
        {
            self.latitude = def.latitude;
            self.longitude = def.longitude;
        }
        if self.update_minute > 1439 {
            self.update_minute = def.update_minute;
        }
        if !(-720..=840).contains(&self.utc_offset) {
            self.utc_offset = def.utc_offset;
        }
        self.events = self
            .events
            .into_iter()
            .take(40)
            .filter_map(|ev| {
                let title = clean_short_text(&ev.title, 120)?;
                from_date(&ev.date)?;
                Some(EventItem {
                    title,
                    date: ev.date,
                })
            })
            .collect();
        self.qweather_host = self
            .qweather_host
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| valid_qweather_host(h));
        self.qweather_key = self
            .qweather_key
            .filter(|k| valid_qweather_key(k.trim()))
            .map(|k| k.trim().to_string());
        self
    }

    pub fn load_from_path(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        if meta.len() > 128 * 1024 {
            return None;
        }
        let raw = fs::read_to_string(path).ok()?;
        match serde_json::from_str::<Self>(&raw) {
            Ok(parsed) => Some(parsed.normalize()),
            Err(err) => {
                eprintln!(
                    "[easydu] warning: failed to parse screensaver config {}: {err}",
                    path.display()
                );
                None
            }
        }
    }

    pub fn load_default() -> Self {
        let primary = Path::new(DEFAULT_CONFIG_PATH);
        if let Some(cfg) = Self::load_from_path(primary) {
            eprintln!("[easydu] loaded screensaver config from {DEFAULT_CONFIG_PATH}");
            return cfg;
        }
        let fallback = Path::new(FALLBACK_KOREADER_CONFIG_PATH);
        if let Some(cfg) = Self::load_from_path(fallback) {
            eprintln!("[easydu] loaded screensaver config from {FALLBACK_KOREADER_CONFIG_PATH}");
            return cfg;
        }
        eprintln!("[easydu] using default screensaver config");
        Self::default()
    }
}
