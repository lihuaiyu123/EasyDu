use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub const DEFAULT_CACHE_PATH: &str = "/mnt/us/easydu/ai_cache.json";
const MAX_CACHE_ENTRIES: usize = 300;
/// Per-entry cap: a real answer is a few KB; anything huge is
/// not worth persisting (and would bloat every save).
const MAX_CACHE_ENTRY_BYTES: usize = 128 * 1024;
const MAX_CACHE_FILE_BYTES: u64 = 16 * 1024 * 1024;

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
            word.to_lowercase(),
            fnv1a_hex(sentence.trim())
        )
    }

    pub fn load(path: &Path) -> Self {
        if fs::metadata(path)
            .map(|m| m.len() > MAX_CACHE_FILE_BYTES)
            .unwrap_or(false)
        {
            eprintln!("[easydu-ai] cache file too large, starting empty");
            return Self::default();
        }
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut cache: Self = serde_json::from_str(&raw).unwrap_or_default();
        cache
            .entries
            .retain(|_, v| v.len() <= MAX_CACHE_ENTRY_BYTES);
        while cache.entries.len() > MAX_CACHE_ENTRIES {
            let Some(k) = cache.entries.keys().next().cloned() else {
                break;
            };
            cache.entries.remove(&k);
        }
        cache
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create cache dir: {e}"))?;
        }
        let json = serde_json::to_string(self).map_err(|e| format!("serialize cache: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        {
            use std::io::Write;
            let mut file =
                fs::File::create(&tmp).map_err(|e| format!("write temp cache: {e}"))?;
            file.write_all(json.as_bytes())
                .map_err(|e| format!("write temp cache: {e}"))?;
            file.sync_all()
                .map_err(|e| format!("sync temp cache: {e}"))?;
        }
        fs::rename(&tmp, path).map_err(|e| format!("rename cache: {e}"))?;
        crate::state::sync_parent_dir(path);
        Ok(())
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(|s| s.as_str())
    }

    pub fn insert(&mut self, key: String, value: String) {
        if value.len() > MAX_CACHE_ENTRY_BYTES {
            return;
        }
        // Only evict for a genuinely new key; re-inserting an
        // existing key must not shrink the cache.
        if !self.entries.contains_key(&key) {
            while self.entries.len() >= MAX_CACHE_ENTRIES {
                let Some(first_key) = self.entries.keys().next().cloned() else {
                    break;
                };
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

    #[test]
    fn cache_caps_entries_and_entry_size() {
        let mut cache = AiCache::default();
        for i in 0..MAX_CACHE_ENTRIES + 50 {
            cache.insert(format!("k{i}"), "v".to_string());
        }
        assert_eq!(cache.entries.len(), MAX_CACHE_ENTRIES);
        // Re-inserting an existing key evicts nothing.
        let existing = cache.entries.keys().next().unwrap().clone();
        cache.insert(existing, "v2".to_string());
        assert_eq!(cache.entries.len(), MAX_CACHE_ENTRIES);
        // Oversized values are not cached.
        cache.insert("big".to_string(), "x".repeat(MAX_CACHE_ENTRY_BYTES + 1));
        assert!(cache.get("big").is_none());
        // Unicode case folding in keys.
        assert_eq!(
            AiCache::make_key("b", "Café", "s"),
            AiCache::make_key("b", "café", "s")
        );
    }
}
