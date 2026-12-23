use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub const DEFAULT_CACHE_PATH: &str = "/mnt/us/easydu/ai_cache.json";
const MAX_CACHE_ENTRIES: usize = 300;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AiCache {
    #[serde(default)]
    pub entries: HashMap<String, String>,
}

fn fnv1a_hex(s: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

impl AiCache {
    pub fn make_key(book_key: &str, word: &str, sentence: &str) -> String {
        format!(
            "{}|{}|{}",
            book_key,
            word.to_ascii_lowercase(),
            fnv1a_hex(sentence.trim())
        )
    }

    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create cache dir: {e}"))?;
        }
        let json = serde_json::to_string(self).map_err(|e| format!("serialize cache: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| format!("write temp cache: {e}"))?;
        fs::rename(&tmp, path).map_err(|e| format!("rename cache: {e}"))?;
        Ok(())
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(|s| s.as_str())
    }

    pub fn insert(&mut self, key: String, value: String) {
        if self.entries.len() >= MAX_CACHE_ENTRIES {
            if let Some(first_key) = self.entries.keys().next().cloned() {
                self.entries.remove(&first_key);
            }
        }
        self.entries.insert(key, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_key_and_roundtrip() {
        let path = std::env::temp_dir().join("easydu_ai_cache_test.json");
        let _ = fs::remove_file(&path);

        let key = AiCache::make_key("/books/demo.epub", "Since", "It is not scalable, since...");
        let key2 = AiCache::make_key("/books/demo.epub", "since", "It is not scalable, since...");
        assert_eq!(key, key2);

        let mut cache = AiCache::default();
        cache.insert(key.clone(), "# 含义与用法\n- **字面义**：因为".to_string());
        cache.save(&path).expect("save cache");

        let loaded = AiCache::load(&path);
        assert!(loaded.get(&key).unwrap().contains("字面义"));
        let _ = fs::remove_file(&path);
    }
}
