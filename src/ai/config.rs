use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

pub const DEFAULT_CONFIG_PATH: &str = "/mnt/us/easydu/config.json";
pub const DEFAULT_KEY_PATH: &str = "/mnt/us/easydu/deepseek-api-key.txt";
pub const FALLBACK_KEY_PATH: &str = "/mnt/us/koreader/settings/deepseek-api-key.txt";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiConfig {
    #[serde(default = "default_provider")]
    pub provider: String,
    #[serde(default = "default_base_url")]
    pub base_url: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default = "default_temperature")]
    pub temperature: f32,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default = "default_key_file")]
    pub api_key_file: String,
}

fn default_provider() -> String {
    "deepseek".to_string()
}
fn default_base_url() -> String {
    "https://api.deepseek.com/v1".to_string()
}
fn default_model() -> String {
    "deepseek-flash".to_string()
}
fn default_temperature() -> f32 {
    0.2
}
fn default_max_tokens() -> u32 {
    2048
}
fn default_timeout_secs() -> u64 {
    25
}
fn default_key_file() -> String {
    DEFAULT_KEY_PATH.to_string()
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            provider: default_provider(),
            base_url: default_base_url(),
            model: default_model(),
            temperature: default_temperature(),
            max_tokens: default_max_tokens(),
            timeout_secs: default_timeout_secs(),
            api_key_file: default_key_file(),
        }
    }
}

impl AiConfig {
    /// Clamp numeric fields to sane ranges regardless of config file values.
    pub fn clamped(mut self) -> Self {
        self.timeout_secs = self.timeout_secs.clamp(5, 120);
        self.max_tokens = self.max_tokens.clamp(256, 8192);
        self.temperature = if self.temperature.is_finite() {
            self.temperature.clamp(0.0, 2.0)
        } else {
            default_temperature()
        };
        self
    }

    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str::<AiConfig>(&raw)
            .map(|cfg| cfg.clamped())
            .unwrap_or_else(|err| {
                eprintln!("[easydu-ai] warning: invalid config {}: {err}", path.display());
                Self::default()
            })
    }

    /// Reads API key from local file ONLY. Never prints, logs, or persists the key.
    pub fn read_api_key(&self) -> Option<String> {
        let candidates = [self.api_key_file.as_str(), FALLBACK_KEY_PATH];
        for path in candidates {
            if let Ok(raw) = fs::read_to_string(path) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_numbers_are_clamped_on_load() {
        let path = std::env::temp_dir().join(format!(
            "easydu_ai_config_test_{}.json",
            std::process::id()
        ));
        fs::write(
            &path,
            r#"{"timeout_secs": 99999, "max_tokens": 1000000, "temperature": 99.0}"#,
        )
        .unwrap();
        let cfg = AiConfig::load(&path);
        assert_eq!(cfg.timeout_secs, 120);
        assert_eq!(cfg.max_tokens, 8192);
        assert_eq!(cfg.temperature, 2.0);

        fs::write(
            &path,
            r#"{"timeout_secs": 0, "max_tokens": 1, "temperature": -5.0}"#,
        )
        .unwrap();
        let cfg = AiConfig::load(&path);
        assert_eq!(cfg.timeout_secs, 5);
        assert_eq!(cfg.max_tokens, 256);
        assert_eq!(cfg.temperature, 0.0);

        // In-range values pass through unchanged.
        fs::write(
            &path,
            r#"{"timeout_secs": 25, "max_tokens": 2048, "temperature": 0.2}"#,
        )
        .unwrap();
        let cfg = AiConfig::load(&path);
        assert_eq!(cfg.timeout_secs, 25);
        assert_eq!(cfg.max_tokens, 2048);
        assert_eq!(cfg.temperature, 0.2);
        let _ = fs::remove_file(&path);
    }
}
