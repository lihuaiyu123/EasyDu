use crate::screensaver::calendar::{day_at, from_date, from_timestamp};
use crate::screensaver::config::{valid_qweather_host, ScreensaverConfig};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use std::time::Duration;

const OPEN_METEO_FORECAST_HOST: &str = "api.open-meteo.com";
const OPEN_METEO_AIR_HOST: &str = "air-quality-api.open-meteo.com";
const RESPONSE_LIMIT: usize = 256 * 1024;
pub const WEATHER_TIMEOUT_SECS: u64 = 15;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WeatherData {
    pub captured: i64,
    pub day: i64,
    pub source: String,
    #[serde(default)]
    pub observed: Option<i64>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub feels: Option<f64>,
    #[serde(default)]
    pub humidity: Option<f64>,
    #[serde(default)]
    pub wind_speed: Option<f64>,
    #[serde(default)]
    pub wind_dir: Option<f64>,
    #[serde(default)]
    pub code: Option<i32>,
    #[serde(default)]
    pub condition: Option<String>,
    #[serde(default)]
    pub high: Option<f64>,
    #[serde(default)]
    pub low: Option<f64>,
    #[serde(default)]
    pub day_code: Option<i32>,
    #[serde(default)]
    pub day_condition: Option<String>,
    #[serde(default)]
    pub sunrise: Option<i64>,
    #[serde(default)]
    pub sunset: Option<i64>,
    #[serde(default)]
    pub attributions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AirData {
    pub value: i32,
    #[serde(default)]
    pub category: Option<String>,
    pub standard: String,
    pub at: i64,
    #[serde(default)]
    pub retrieved_at: bool,
    pub source: String,
    #[serde(default)]
    pub attributions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WarningData {
    pub title: String,
    pub from: i64,
    pub expires: i64,
    #[serde(default)]
    pub id: Option<String>,
    pub source: String,
    #[serde(default)]
    pub day: Option<i64>,
    #[serde(default)]
    pub attributions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WeatherSnapshot {
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub weather: Option<WeatherData>,
    #[serde(default)]
    pub air: Option<AirData>,
    #[serde(default)]
    pub warning: Option<WarningData>,
}

#[derive(Debug, Clone, Default)]
pub struct WeatherFetchResult {
    pub weather: Option<WeatherData>,
    pub air: Option<AirData>,
    pub warning: Option<WarningData>,
    pub forecast_status: String,
    pub forecast_detail: Option<String>,
    pub air_status: Option<String>,
}

pub fn location_key(config: &ScreensaverConfig) -> String {
    let base = format!(
        "{:.2},{:.2}@{}",
        config.latitude, config.longitude, config.utc_offset
    );
    if config.weather_provider == "qweather" {
        format!(
            "{base}:qweather:{}",
            config.qweather_host.as_deref().unwrap_or("unconfigured")
        )
    } else {
        base
    }
}

pub fn is_configured(config: &ScreensaverConfig) -> bool {
    config.weather_provider != "qweather" || config.qweather_ready()
}

fn numeric_in(v: Option<&Value>, low: f64, high: f64) -> Option<f64> {
    let n = v?.as_f64()?;
    if n.is_finite() && n >= low && n <= high {
        Some(n)
    } else {
        None
    }
}

fn clean_label(v: Option<&Value>, limit: usize) -> Option<String> {
    let s = v?.as_str()?;
    if s.len() > limit || s.bytes().any(|b| b < 32 || b == 127) {
        return None;
    }
    Some(s.to_string())
}

fn safe_error(msg: &str, key: Option<&str>) -> String {
    let mut s = msg.to_string();
    if let Some(k) = key {
        if !k.is_empty() {
            s = s.replace(k, "<redacted>");
        }
    }
    let cleaned: String = s
        .chars()
        .map(|c| if (c as u32) < 32 || c == '\x7f' { ' ' } else { c })
        .collect();
    cleaned.chars().take(160).collect()
}

fn qweather_attributions(raw: &Value) -> Vec<String> {
    raw.get("metadata")
        .and_then(|m| m.get("attributions"))
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn qweather_wmo_code(code: i32) -> Option<i32> {
    match code {
        100 => Some(0),
        101 => Some(2),
        102 => Some(1),
        103 => Some(2),
        104 => Some(3),
        300 => Some(80),
        301 => Some(81),
        302 | 303 => Some(95),
        304 => Some(99),
        305 => Some(61),
        306 | 314 | 399 => Some(63),
        307 | 308 | 310 | 311 | 312 | 315 | 316 | 317 | 318 => Some(65),
        309 => Some(51),
        313 => Some(66),
        400 | 404 => Some(71),
        401 | 408 | 499 => Some(73),
        402 | 403 | 409 | 410 => Some(75),
        405 => Some(71),
        406 | 407 => Some(85),
        500 | 501 | 509 | 510 | 514 | 515 => Some(45),
        _ => None,
    }
}

fn qweather_condition(raw: Option<&Value>) -> (Option<i32>, Option<String>) {
    let Some(obj) = raw else {
        return (None, None);
    };
    let code_num = obj
        .get("code")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse::<i64>().ok()));
    let mapped = code_num.and_then(|c| qweather_wmo_code(c as i32));
    let text = clean_label(obj.get("text"), 96);
    (mapped, text)
}

fn qweather_quantity(raw: Option<&Value>, unit: &str, low: f64, high: f64) -> Option<f64> {
    let obj = raw?;
    if obj.get("unit").and_then(|u| u.as_str()) == Some(unit) {
        numeric_in(obj.get("value"), low, high)
    } else {
        None
    }
}

pub fn parse_qweather_forecast(
    current: Option<&Value>,
    daily: Option<&Value>,
    config: &ScreensaverConfig,
    epoch: i64,
) -> (Option<WeatherData>, bool, bool) {
    let today = day_at(epoch, config.utc_offset);
    let mut result = WeatherData {
        captured: epoch,
        day: today,
        source: "和风天气".to_string(),
        ..Default::default()
    };

    let mut current_ok = false;
    if let Some(cur) = current {
        let current_at = cur
            .get("validTime")
            .and_then(|v| v.as_str())
            .and_then(|s| from_timestamp(s, None))
            .filter(|&at| day_at(at, config.utc_offset) == today && at <= epoch + 1800);
        if let Some(at) = current_at {
            result.observed = Some(at);
            result.temperature = qweather_quantity(cur.get("temperature"), "°C", -90.0, 65.0);
            result.feels = qweather_quantity(cur.get("feelsLike"), "°C", -110.0, 95.0);
            result.humidity = numeric_in(cur.get("humidity"), 0.0, 1.0).map(|h| h * 100.0);
            let wind = cur.get("wind");
            result.wind_speed =
                qweather_quantity(wind.and_then(|w| w.get("speed")), "m/s", 0.0, 122.0)
                    .map(|s| s * 3.6);
            result.wind_dir = numeric_in(
                wind.and_then(|w| w.get("direction"))
                    .and_then(|d| d.get("degree")),
                0.0,
                360.0,
            );
            let (code, cond) = qweather_condition(cur.get("condition"));
            result.code = code;
            result.condition = cond;
            current_ok = result.temperature.is_some()
                || result.feels.is_some()
                || result.humidity.is_some()
                || result.wind_speed.is_some()
                || result.condition.is_some();
            if current_ok {
                result.attributions.extend(qweather_attributions(cur));
            }
        }
    }

    let mut daily_ok = false;
    if let Some(d_val) = daily {
        if let Some(days) = d_val.get("days").and_then(|d| d.as_array()) {
            for day in days {
                let start = day
                    .get("forecastStartTime")
                    .and_then(|v| v.as_str())
                    .and_then(|s| from_timestamp(s, None));
                if start.map(|s| day_at(s, config.utc_offset)) == Some(today) {
                    result.high = qweather_quantity(day.get("temperatureMax"), "°C", -90.0, 65.0);
                    result.low = qweather_quantity(day.get("temperatureMin"), "°C", -90.0, 65.0);
                    let astro = day.get("astro");
                    result.sunrise = astro
                        .and_then(|a| a.get("sunrise"))
                        .and_then(|v| v.as_str())
                        .and_then(|s| from_timestamp(s, None));
                    result.sunset = astro
                        .and_then(|a| a.get("sunset"))
                        .and_then(|v| v.as_str())
                        .and_then(|s| from_timestamp(s, None));
                    let (dcode, dcond) =
                        qweather_condition(day.get("daytime").and_then(|dt| dt.get("condition")));
                    result.day_code = dcode;
                    result.day_condition = dcond;
                    daily_ok = result.high.is_some()
                        || result.low.is_some()
                        || result.sunrise.is_some()
                        || result.sunset.is_some()
                        || result.day_condition.is_some();
                    if daily_ok {
                        result.attributions.extend(qweather_attributions(d_val));
                    }
                    break;
                }
            }
        }
    }

    if current_ok || daily_ok {
        (Some(result), current_ok, daily_ok)
    } else {
        (None, false, false)
    }
}

pub fn parse_open_meteo_forecast(
    raw: &Value,
    config: &ScreensaverConfig,
    epoch: i64,
) -> Option<WeatherData> {
    let provider_offset =
        numeric_in(raw.get("utc_offset_seconds"), -43200.0, 50400.0).map(|s| (s / 60.0) as i32);
    let today = day_at(epoch, config.utc_offset);
    let current = raw.get("current");
    let daily = raw.get("daily");

    let current_at = current
        .and_then(|c| c.get("time"))
        .and_then(|v| v.as_str())
        .and_then(|s| from_timestamp(s, provider_offset))
        .filter(|&at| day_at(at, config.utc_offset) == today && at <= epoch + 1800);

    let daily_matches = daily
        .and_then(|d| d.get("time"))
        .and_then(|t| t.get(0))
        .and_then(|v| v.as_str())
        .and_then(from_date)
        == Some(today);

    if current_at.is_none() && !daily_matches {
        return None;
    }

    let mut result = WeatherData {
        captured: epoch,
        day: today,
        source: "Open-Meteo".to_string(),
        ..Default::default()
    };

    if let (Some(at), Some(cur)) = (current_at, current) {
        result.observed = Some(at);
        result.temperature = numeric_in(cur.get("temperature_2m"), -90.0, 65.0);
        result.feels = numeric_in(cur.get("apparent_temperature"), -110.0, 95.0);
        result.humidity = numeric_in(cur.get("relative_humidity_2m"), 0.0, 100.0);
        result.wind_speed = numeric_in(cur.get("wind_speed_10m"), 0.0, 440.0);
        result.wind_dir = numeric_in(cur.get("wind_direction_10m"), 0.0, 360.0);
        result.code = numeric_in(cur.get("weather_code"), 0.0, 99.0).map(|v| v as i32);
    }

    if daily_matches {
        if let Some(d) = daily {
            result.high = numeric_in(d.get("temperature_2m_max").and_then(|a| a.get(0)), -90.0, 65.0);
            result.low = numeric_in(d.get("temperature_2m_min").and_then(|a| a.get(0)), -90.0, 65.0);
            result.day_code = numeric_in(d.get("weather_code").and_then(|a| a.get(0)), 0.0, 99.0)
                .map(|v| v as i32);
            result.sunrise = d
                .get("sunrise")
                .and_then(|a| a.get(0))
                .and_then(|v| v.as_str())
                .and_then(|s| from_timestamp(s, provider_offset));
            result.sunset = d
                .get("sunset")
                .and_then(|a| a.get(0))
                .and_then(|v| v.as_str())
                .and_then(|s| from_timestamp(s, provider_offset));
        }
    }

    if result.temperature.is_some()
        || result.feels.is_some()
        || result.humidity.is_some()
        || result.wind_speed.is_some()
        || result.code.is_some()
        || result.high.is_some()
        || result.low.is_some()
        || result.day_code.is_some()
        || result.sunrise.is_some()
        || result.sunset.is_some()
    {
        Some(result)
    } else {
        None
    }
}

pub fn parse_open_meteo_air(raw: &Value, config: &ScreensaverConfig, epoch: i64) -> Option<AirData> {
    let offset_mins =
        numeric_in(raw.get("utc_offset_seconds"), -43200.0, 50400.0).map(|s| (s / 60.0) as i32);
    let sample = raw.get("current")?;
    let at = sample
        .get("time")
        .and_then(|v| v.as_str())
        .and_then(|s| from_timestamp(s, offset_mins))?;
    let aqi = numeric_in(sample.get("us_aqi"), 0.0, 10000.0)?;
    if at > epoch + 1800 || day_at(at, config.utc_offset) != day_at(epoch, config.utc_offset) {
        return None;
    }
    let category = if aqi <= 50.0 {
        "优"
    } else if aqi <= 100.0 {
        "中等"
    } else if aqi <= 150.0 {
        "敏感人群不健康"
    } else if aqi <= 200.0 {
        "不健康"
    } else if aqi <= 300.0 {
        "很不健康"
    } else {
        "危险"
    };
    Some(AirData {
        value: (aqi + 0.5).floor() as i32,
        category: Some(category.to_string()),
        standard: "US".to_string(),
        at,
        retrieved_at: false,
        source: "CAMS".to_string(),
        attributions: Vec::new(),
    })
}

pub fn parse_qweather_air(raw: &Value, config: &ScreensaverConfig, epoch: i64) -> Option<AirData> {
    let indexes = raw.get("indexes")?.as_array()?;
    let parsed_at = raw
        .get("updateTime")
        .and_then(|v| v.as_str())
        .and_then(|s| from_timestamp(s, None));
    if let Some(at) = parsed_at {
        if at > epoch + 1800 || day_at(at, config.utc_offset) != day_at(epoch, config.utc_offset) {
            return None;
        }
    }
    for idx in indexes {
        let code = idx.get("code").and_then(|v| v.as_str());
        let val = numeric_in(idx.get("aqi"), 0.0, 10000.0);
        if let (Some(c), Some(v)) = (code, val) {
            if c == "cn-mee" || c == "cn-mee-1h" {
                return Some(AirData {
                    value: (v + 0.5).floor() as i32,
                    category: clean_label(idx.get("category"), 48),
                    standard: if c == "cn-mee" {
                        "国标".to_string()
                    } else {
                        "国标1小时".to_string()
                    },
                    at: parsed_at.unwrap_or(epoch),
                    retrieved_at: parsed_at.is_none(),
                    source: "和风天气".to_string(),
                    attributions: qweather_attributions(raw),
                });
            }
        }
    }
    None
}

pub fn parse_qweather_warning(raw: &Value, epoch: i64) -> Option<WarningData> {
    let alerts = raw.get("alerts")?.as_array()?;
    let mut superseded: Vec<String> = Vec::new();
    let mut candidates: Vec<WarningData> = Vec::new();
    let attrs = qweather_attributions(raw);

    for alert in alerts {
        let message = alert.get("messageType");
        if let Some(sup) = message
            .and_then(|m| m.get("supersedes"))
            .and_then(|s| s.as_array())
        {
            for id in sup {
                if let Some(id_s) = id.as_str() {
                    superseded.push(id_s.to_string());
                }
            }
        }
        let status = message
            .and_then(|m| m.get("code"))
            .and_then(|c| c.as_str());
        if status != Some("alert") && status != Some("update") {
            continue;
        }
        let Some(headline) = clean_label(alert.get("headline"), 220) else {
            continue;
        };
        let Some(from) = alert
            .get("effectiveTime")
            .and_then(|v| v.as_str())
            .and_then(|s| from_timestamp(s, None))
        else {
            continue;
        };
        let Some(expires) = alert
            .get("expireTime")
            .and_then(|v| v.as_str())
            .and_then(|s| from_timestamp(s, None))
        else {
            continue;
        };
        let sent = alert
            .get("issuedTime")
            .and_then(|v| v.as_str())
            .and_then(|s| from_timestamp(s, None));
        if from <= epoch && expires > epoch && sent.map(|t| t <= epoch).unwrap_or(true) {
            candidates.push(WarningData {
                title: headline,
                from,
                expires,
                id: alert.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()),
                source: "和风天气".to_string(),
                day: None,
                attributions: attrs.clone(),
            });
        }
    }

    candidates.sort_by(|a, b| b.from.cmp(&a.from));
    candidates
        .into_iter()
        .find(|w| !w.id.as_deref().map(|id| superseded.iter().any(|s| s == id)).unwrap_or(false))
}

fn is_allowed_host(host: &str) -> bool {
    host == OPEN_METEO_FORECAST_HOST || host == OPEN_METEO_AIR_HOST || valid_qweather_host(host)
}

fn https_get_json(
    agent: &ureq::Agent,
    host: &str,
    path: &str,
    qweather_key: Option<&str>,
) -> Result<Value, (String, String)> {
    if !is_allowed_host(host) {
        return Err(("host".to_string(), "disallowed weather host".to_string()));
    }
    let url = format!("https://{host}:443{path}");
    let mut req = agent
        .get(&url)
        .set("Accept", "application/json")
        .set("Accept-Encoding", "identity");
    if let Some(key) = qweather_key {
        if valid_qweather_host(host) {
            req = req.set("X-QW-Api-Key", key);
        }
    }
    let resp = req.call().map_err(|err| match err {
        ureq::Error::Status(code, _) => (format!("http-{code}"), format!("HTTP {code}")),
        ureq::Error::Transport(t) => {
            let msg = safe_error(&t.to_string(), qweather_key);
            let low = msg.to_lowercase();
            let kind = if low.contains("timed out") || low.contains("timeout") {
                "timeout"
            } else if low.contains("certificate") || low.contains("tls") {
                "certificate"
            } else {
                "connection"
            };
            (kind.to_string(), msg)
        }
    })?;

    let is_gzip = resp
        .header("Content-Encoding")
        .map(|v| v.eq_ignore_ascii_case("gzip"))
        .unwrap_or(false);

    let mut raw = Vec::new();
    resp.into_reader()
        .take((RESPONSE_LIMIT + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|e| ("connection".to_string(), safe_error(&e.to_string(), qweather_key)))?;
    if raw.len() > RESPONSE_LIMIT {
        return Err(("response-too-large".to_string(), "response exceeds 256KB".to_string()));
    }

    let body = if is_gzip || raw.starts_with(&[0x1f, 0x8b]) {
        let decoder = GzDecoder::new(&raw[..]);
        let mut decompressed = Vec::new();
        decoder
            .take((RESPONSE_LIMIT + 1) as u64)
            .read_to_end(&mut decompressed)
            .map_err(|_| ("compression".to_string(), "gzip decode failed".to_string()))?;
        if decompressed.len() > RESPONSE_LIMIT {
            return Err(("compression".to_string(), "decompressed exceeds 256KB".to_string()));
        }
        decompressed
    } else {
        raw
    };

    serde_json::from_slice::<Value>(&body)
        .map_err(|_| ("JSON".to_string(), "invalid JSON".to_string()))
}

fn build_weather_agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .try_proxy_from_env(false)
        .timeout(timeout)
        .build()
}

fn remaining_agent(deadline: Option<std::time::Instant>) -> Option<ureq::Agent> {
    let timeout = match deadline {
        Some(dl) => {
            let rem = dl.saturating_duration_since(std::time::Instant::now());
            if rem < Duration::from_secs(2) {
                return None;
            }
            rem.min(Duration::from_secs(WEATHER_TIMEOUT_SECS))
        }
        None => Duration::from_secs(WEATHER_TIMEOUT_SECS),
    };
    Some(build_weather_agent(timeout))
}

pub fn fetch_weather(
    config: &ScreensaverConfig,
    epoch: i64,
    deadline: Option<std::time::Instant>,
) -> WeatherFetchResult {
    if !is_configured(config) {
        return WeatherFetchResult {
            forecast_status: "credentials".to_string(),
            ..Default::default()
        };
    }

    let mut out = WeatherFetchResult::default();
    let qw_host = config.qweather_host.as_deref();
    let qw_key = config.qweather_key.as_deref();
    let mut forecast_transport_failed = false;

    if config.weather_provider == "qweather" {
        if let (Some(host), Some(key)) = (qw_host, qw_key) {
            let loc = format!("/{:.2}/{:.2}", config.latitude, config.longitude);
            let cur_res = match remaining_agent(deadline) {
                Some(agent) => https_get_json(
                    &agent,
                    host,
                    &format!("/weather/v1/current{loc}?lang=zh"),
                    Some(key),
                ),
                None => Err(("timeout".to_string(), "budget exhausted".to_string())),
            };
            let day_res = match remaining_agent(deadline) {
                Some(agent) => https_get_json(
                    &agent,
                    host,
                    &format!("/weather/v1/daily{loc}?days=1&lang=zh"),
                    Some(key),
                ),
                None => Err(("timeout".to_string(), "budget exhausted".to_string())),
            };
            if cur_res.is_err() && day_res.is_err() {
                forecast_transport_failed = true;
            }
            let (weather, cur_ok, day_ok) = parse_qweather_forecast(
                cur_res.as_ref().ok(),
                day_res.as_ref().ok(),
                config,
                epoch,
            );
            out.weather = weather;
            out.forecast_status = if cur_ok && day_ok {
                "ok".to_string()
            } else if out.weather.is_some() {
                "partial".to_string()
            } else {
                cur_res
                    .as_ref()
                    .err()
                    .or(day_res.as_ref().err())
                    .map(|(k, _)| k.clone())
                    .unwrap_or_else(|| "invalid-date-or-fields".to_string())
            };
            out.forecast_detail = cur_res
                .as_ref()
                .err()
                .or(day_res.as_ref().err())
                .map(|(_, d)| d.clone());
        }
    } else {
        let coords = format!(
            "latitude={:.2}&longitude={:.2}&timezone=auto",
            config.latitude, config.longitude
        );
        let path = format!(
            "/v1/forecast?{coords}&forecast_days=1\
             &current=temperature_2m,apparent_temperature,relative_humidity_2m,weather_code,wind_speed_10m,wind_direction_10m\
             &daily=temperature_2m_max,temperature_2m_min,weather_code,sunrise,sunset"
        );
        let res = match remaining_agent(deadline) {
            Some(agent) => https_get_json(&agent, OPEN_METEO_FORECAST_HOST, &path, None),
            None => Err(("timeout".to_string(), "budget exhausted".to_string())),
        };
        match res {
            Ok(val) => {
                out.weather = parse_open_meteo_forecast(&val, config, epoch);
                out.forecast_status = if out.weather.is_some() {
                    "ok".to_string()
                } else {
                    "invalid-date-or-fields".to_string()
                };
            }
            Err((status, detail)) => {
                forecast_transport_failed = true;
                out.forecast_status = status;
                out.forecast_detail = Some(detail);
            }
        }
    }

    if forecast_transport_failed {
        return out;
    }

    if config.weather_provider == "qweather" {
        if let (Some(host), Some(key)) = (qw_host, qw_key) {
            let loc = format!("/{:.2}/{:.2}?lang=zh", config.latitude, config.longitude);
            if let Some(agent) = remaining_agent(deadline) {
                match https_get_json(&agent, host, &format!("/airquality/v1/current{loc}"), Some(key)) {
                    Ok(val) => {
                        out.air = parse_qweather_air(&val, config, epoch);
                        out.air_status = Some(if out.air.is_some() { "ok" } else { "empty" }.to_string());
                    }
                    Err((status, _)) => out.air_status = Some(status),
                }
            }
            if let Some(agent) = remaining_agent(deadline) {
                if let Ok(val) = https_get_json(
                    &agent,
                    host,
                    &format!("/weatheralert/v1/current{loc}"),
                    Some(key),
                ) {
                    out.warning = parse_qweather_warning(&val, epoch);
                }
            }
        }
    } else if let Some(agent) = remaining_agent(deadline) {
        let coords = format!(
            "latitude={:.2}&longitude={:.2}&timezone=auto",
            config.latitude, config.longitude
        );
        let path = format!("/v1/air-quality?{coords}&forecast_days=1&current=us_aqi");
        match https_get_json(&agent, OPEN_METEO_AIR_HOST, &path, None) {
            Ok(val) => {
                out.air = parse_open_meteo_air(&val, config, epoch);
                out.air_status = Some(if out.air.is_some() { "ok" } else { "empty" }.to_string());
            }
            Err((status, _)) => out.air_status = Some(status),
        }
    }

    out
}

pub fn condition_text(code: Option<i32>) -> Option<&'static str> {
    match code? {
        0 => Some("晴"),
        1 => Some("大部晴朗"),
        2 => Some("局部多云"),
        3 => Some("阴"),
        45 => Some("雾"),
        48 => Some("冻雾"),
        51 => Some("轻毛毛雨"),
        53 => Some("毛毛雨"),
        55 => Some("强毛毛雨"),
        56 => Some("轻冻毛毛雨"),
        57 => Some("冻毛毛雨"),
        61 => Some("小雨"),
        63 => Some("中雨"),
        65 => Some("大雨"),
        66 => Some("小冻雨"),
        67 => Some("强冻雨"),
        71 => Some("小雪"),
        73 => Some("中雪"),
        75 => Some("大雪"),
        77 => Some("雪粒"),
        80 => Some("小阵雨"),
        81 => Some("阵雨"),
        82 => Some("强阵雨"),
        85 => Some("小阵雪"),
        86 => Some("强阵雪"),
        95 => Some("雷雨"),
        96 => Some("雷雨伴冰雹"),
        99 => Some("强雷雨伴冰雹"),
        _ => None,
    }
}

pub fn wind_text(degrees: Option<f64>, speed: Option<f64>) -> Option<String> {
    let speed = speed?;
    if speed <= 1.0 {
        return Some("静风 0级".to_string());
    }
    const WIND_DIRS: [&str; 8] = ["北", "东北", "东", "东南", "南", "西南", "西", "西北"];
    const WIND_UPPER: [f64; 12] = [
        1.0, 5.0, 11.0, 19.0, 28.0, 38.0, 49.0, 61.0, 74.0, 88.0, 102.0, 117.0,
    ];
    let mut level = WIND_UPPER.len();
    for (i, &upper) in WIND_UPPER.iter().enumerate() {
        if speed <= upper {
            level = i;
            break;
        }
    }
    if let Some(deg) = degrees {
        let dir_idx = (((deg + 22.5) / 45.0).floor() as i64).rem_euclid(8) as usize;
        Some(format!("{}风 {level}级", WIND_DIRS[dir_idx]))
    } else {
        Some(format!("{level}级"))
    }
}

pub fn clothing_advice(feels: Option<f64>, low: Option<f64>, high: Option<f64>) -> Option<&'static str> {
    let t = feels.or(low).or(high)?;
    Some(if t <= 0.0 {
        "羽绒服，注意防寒保暖"
    } else if t <= 10.0 {
        "厚外套，视风力加围巾"
    } else if t <= 17.0 {
        "外套，可分层穿着"
    } else if t <= 23.0 {
        "长袖，早晚备薄外套"
    } else if t <= 29.0 {
        "轻薄透气衣物"
    } else {
        "轻薄透气，户外注意遮阳"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn host_and_key_validation() {
        assert!(valid_qweather_host("abc.re.qweatherapi.com"));
        assert!(!valid_qweather_host("qweatherapi.com"));
        assert!(!valid_qweather_host("evil.com"));
        assert!(!valid_qweather_host("BAD.qweatherapi.com"));
    }

    #[test]
    fn qweather_forecast_and_air_parse() {
        let cfg = ScreensaverConfig::default();
        let epoch = from_timestamp("2026-11-30T06:00:00+08:00", None).unwrap();
        let cur = json!({
            "validTime": "2026-11-30T06:00:00+08:00",
            "temperature": { "value": 8, "unit": "°C" },
            "feelsLike": { "value": 2, "unit": "°C" },
            "humidity": 0.28,
            "wind": {
                "speed": { "value": 4.2, "unit": "m/s" },
                "direction": { "degree": 270 }
            },
            "condition": { "code": "100", "text": "晴" },
            "metadata": { "attributions": ["和风天气"] }
        });
        let daily = json!({
            "days": [{
                "forecastStartTime": "2026-11-30T00:00:00+08:00",
                "temperatureMax": { "value": 9, "unit": "°C" },
                "temperatureMin": { "value": -2, "unit": "°C" },
                "astro": {
                    "sunrise": "2026-11-30T07:22:00+08:00",
                    "sunset": "2026-11-30T16:57:00+08:00"
                },
                "daytime": { "condition": { "code": "100", "text": "晴" } }
            }]
        });
        let (w, cok, dok) = parse_qweather_forecast(Some(&cur), Some(&daily), &cfg, epoch);
        assert!(cok && dok);
        let w = w.unwrap();
        assert_eq!(w.temperature, Some(8.0));
        assert!((w.humidity.unwrap() - 28.0).abs() < 1e-6);
        assert_eq!(w.code, Some(0));
        assert_eq!(wind_text(w.wind_dir, w.wind_speed).as_deref(), Some("西风 3级"));
        assert_eq!(clothing_advice(w.feels, w.low, w.high), Some("厚外套，视风力加围巾"));

        let air = json!({
            "updateTime": "2026-11-30T06:00:00+08:00",
            "indexes": [{ "code": "cn-mee", "aqi": 61, "category": "良" }]
        });
        let a = parse_qweather_air(&air, &cfg, epoch).unwrap();
        assert_eq!(a.value, 61);
        assert_eq!(a.category.as_deref(), Some("良"));
        assert_eq!(a.standard, "国标");
    }

    #[test]
    fn open_meteo_parse_and_warning_supersedes() {
        let cfg = ScreensaverConfig::default();
        let epoch = from_timestamp("2026-11-30T06:00:00+08:00", None).unwrap();
        let raw = json!({
            "utc_offset_seconds": 28800,
            "current": {
                "time": "2026-11-30T06:00",
                "temperature_2m": 8.0,
                "apparent_temperature": 2.0,
                "relative_humidity_2m": 28.0,
                "weather_code": 0,
                "wind_speed_10m": 15.0,
                "wind_direction_10m": 270.0
            },
            "daily": {
                "time": ["2026-11-30"],
                "temperature_2m_max": [9.0],
                "temperature_2m_min": [-2.0],
                "weather_code": [0],
                "sunrise": ["2026-11-30T07:22"],
                "sunset": ["2026-11-30T16:57"]
            }
        });
        let w = parse_open_meteo_forecast(&raw, &cfg, epoch).unwrap();
        assert_eq!(w.source, "Open-Meteo");
        assert_eq!(w.high, Some(9.0));
        assert_eq!(w.low, Some(-2.0));

        let alerts = json!({
            "alerts": [
                {
                    "id": "a1",
                    "headline": "大风蓝色预警",
                    "messageType": { "code": "alert" },
                    "effectiveTime": "2026-11-30T05:00:00+08:00",
                    "expireTime": "2026-11-30T18:00:00+08:00"
                },
                {
                    "id": "a2",
                    "headline": "大风黄色预警",
                    "messageType": { "code": "update", "supersedes": ["a1"] },
                    "effectiveTime": "2026-11-30T05:30:00+08:00",
                    "expireTime": "2026-11-30T18:00:00+08:00"
                }
            ]
        });
        let warn = parse_qweather_warning(&alerts, epoch).unwrap();
        assert_eq!(warn.title, "大风黄色预警");
    }

    #[test]
    fn clothing_and_wind_edge_cases() {
        assert_eq!(wind_text(Some(0.0), Some(0.5)).as_deref(), Some("静风 0级"));
        assert_eq!(wind_text(Some(360.0), Some(1.0)).as_deref(), Some("静风 0级"));
        assert_eq!(clothing_advice(Some(-5.0), None, None), Some("羽绒服，注意防寒保暖"));
        assert_eq!(clothing_advice(Some(25.0), None, None), Some("轻薄透气衣物"));
        assert_eq!(condition_text(Some(75)), Some("大雪"));
    }
}
