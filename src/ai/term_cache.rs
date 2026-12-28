use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

#[allow(dead_code)]
pub const DEFAULT_TERM_CACHE_PATH: &str = "/mnt/us/easydu/term_cache.json";
const MAX_TERM_CACHE_ENTRIES: usize = 3000;
const MAX_TERM_CACHE_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MEM_ENTRIES_PER_RESPONSE: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermEntry {
    pub term: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book_key: Option<String>,
    pub meaning: String,
    #[serde(default)]
    pub hits: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TermCache {
    #[serde(default)]
    pub entries: HashMap<String, TermEntry>,
}

fn replace_curly_quotes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '‘' | '’' | '′' => out.push('\''),
            '“' | '”' => out.push('"'),
            _ => out.push(c),
        }
    }
    out
}

fn is_edge_trim_char(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '`' | '*'
                | '\''
                | '"'
                | ','
                | '.'
                | ';'
                | ':'
                | '!'
                | '?'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | '，'
                | '。'
                | '；'
                | '：'
                | '！'
                | '？'
                | '（'
                | '）'
                | '【'
                | '】'
                | '《'
                | '》'
                | '「'
                | '」'
                | '『'
                | '』'
                | '—'
                | '–'
                | '…'
        )
}

pub fn normalize_term_key(raw: &str) -> String {
    let replaced = replace_curly_quotes(raw);
    let stripped: String = replaced
        .chars()
        .filter(|c| !matches!(c, '`' | '*'))
        .collect();
    let lower = stripped.to_lowercase();
    let collapsed = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .trim_matches(is_edge_trim_char)
        .trim()
        .to_string()
}

pub fn make_term_key(scope: &str, book_key: Option<&str>, norm_term: &str) -> String {
    if scope == "b" {
        format!("b|{}|{norm_term}", book_key.unwrap_or(""))
    } else {
        format!("g|{norm_term}")
    }
}

fn strip_mem_prefix(line: &str) -> Option<&str> {
    let mut s = line.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("- ") {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix("* ") {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix("+ ") {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix("**") {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix('*') {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix('`') {
            s = rest.trim_start();
        } else {
            break;
        }
    }
    let bytes = s.as_bytes();
    if bytes.len() >= 4 && bytes[..4].eq_ignore_ascii_case(b"MEM:") {
        Some(s[4..].trim())
    } else {
        None
    }
}

fn clean_display_field(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, '`' | '*'))
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Strips all `MEM:` lines from `raw` and extracts up to 2 valid `TermEntry` items.
/// Tolerates accidental leading `- `, `* `, `+ `, `**`, `*`, or `` ` `` prefixes.
pub fn parse_and_strip_mem_lines(raw: &str, book_key: &str) -> (String, Vec<TermEntry>) {
    let mut kept_lines = Vec::new();
    let mut extracted = Vec::new();
    let mut seen = HashSet::new();

    for line in raw.lines() {
        let Some(payload) = strip_mem_prefix(line) else {
            kept_lines.push(line);
            continue;
        };
        if extracted.len() >= MAX_MEM_ENTRIES_PER_RESPONSE {
            continue;
        }
        let mut parts = payload.splitn(3, '|');
        let Some(raw_term) = parts.next() else {
            continue;
        };
        let Some(raw_scope) = parts.next() else {
            continue;
        };
        let Some(raw_meaning) = parts.next() else {
            continue;
        };

        let term = clean_display_field(raw_term);
        let scope = clean_display_field(raw_scope).to_lowercase();
        let meaning = clean_display_field(raw_meaning);

        if scope != "g" && scope != "b" {
            continue;
        }
        let norm = normalize_term_key(&term);
        if norm.is_empty() || meaning.is_empty() {
            continue;
        }
        if !seen.insert((scope.clone(), norm)) {
            continue;
        }
        let entry_book_key = if scope == "b" {
            Some(book_key.to_string())
        } else {
            None
        };
        extracted.push(TermEntry {
            term,
            scope,
            book_key: entry_book_key,
            meaning,
            hits: 0,
        });
    }

    let cleaned = kept_lines.join("\n").trim_end().to_string();
    (cleaned, extracted)
}

fn tokenize_for_match(text: &str) -> Vec<String> {
    let lower = replace_curly_quotes(text).to_lowercase();
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, tokens: &mut Vec<String>| {
        let trimmed = cur.trim_matches(|c: char| c == '\'' || c == '-');
        if !trimmed.is_empty() {
            tokens.push(trimmed.to_string());
        }
        cur.clear();
    };

    for c in lower.chars() {
        if c.is_alphanumeric() || c == '\'' || c == '-' {
            cur.push(c);
        } else if !cur.is_empty() {
            flush(&mut cur, &mut tokens);
        }
    }
    if !cur.is_empty() {
        flush(&mut cur, &mut tokens);
    }
    tokens
}

fn token_matches(pattern: &str, text_tok: &str) -> bool {
    if pattern == "one's" {
        if matches!(
            text_tok,
            "my" | "your" | "his" | "her" | "its" | "our" | "their" | "one's"
        ) {
            return true;
        }
        if let Some(stem) = text_tok.strip_suffix("'s") {
            return stem.chars().any(|c| c.is_alphanumeric());
        }
        return false;
    }
    pattern == text_tok
}

impl TermCache {
    pub fn load(path: &Path) -> Self {
        if fs::metadata(path)
            .map(|m| m.len() > MAX_TERM_CACHE_FILE_BYTES)
            .unwrap_or(false)
        {
            eprintln!("[easydu-ai] term cache file too large, starting empty");
            return Self::default();
        }
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut cache: Self = match serde_json::from_str(&raw) {
            Ok(c) => c,
            Err(err) => {
                eprintln!(
                    "[easydu-ai] warning: corrupted term cache {}: {err}",
                    path.display()
                );
                return Self::default();
            }
        };
        cache.evict_to_budget();
        cache
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| format!("create term cache dir: {e}"))?;
            }
        }
        let json = serde_json::to_string(self).map_err(|e| format!("serialize term cache: {e}"))?;
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let write_res = (|| -> Result<(), String> {
            use std::io::Write;
            let mut file =
                fs::File::create(&tmp).map_err(|e| format!("write temp term cache: {e}"))?;
            file.write_all(json.as_bytes())
                .map_err(|e| format!("write temp term cache: {e}"))?;
            file.sync_all()
                .map_err(|e| format!("sync temp term cache: {e}"))?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        if let Err(err) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("rename term cache: {err}"));
        }
        crate::state::sync_parent_dir(path);
        Ok(())
    }

    fn evict_to_budget(&mut self) {
        while self.entries.len() > MAX_TERM_CACHE_ENTRIES {
            let victim = self
                .entries
                .iter()
                .min_by(|(ka, va), (kb, vb)| va.hits.cmp(&vb.hits).then_with(|| ka.cmp(kb)))
                .map(|(k, _)| k.clone());
            match victim {
                Some(k) => {
                    self.entries.remove(&k);
                }
                None => break,
            }
        }
    }

    /// Inserts or updates an entry, preserving existing `hits` count on update.
    pub fn upsert(&mut self, mut entry: TermEntry) -> bool {
        let norm = normalize_term_key(&entry.term);
        if norm.is_empty() || entry.meaning.trim().is_empty() {
            return false;
        }
        if entry.scope != "g" && entry.scope != "b" {
            return false;
        }
        if entry.scope == "g" {
            entry.book_key = None;
        }
        let key = make_term_key(&entry.scope, entry.book_key.as_deref(), &norm);
        if let Some(existing) = self.entries.get(&key) {
            entry.hits = existing.hits.max(entry.hits);
            if existing == &entry {
                return false;
            }
        }
        self.entries.insert(key, entry);
        self.evict_to_budget();
        true
    }

    pub fn increment_hit(&mut self, key: &str) -> bool {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.hits = entry.hits.saturating_add(1);
            return true;
        }
        false
    }

    /// Exact normalized lookup: prefers current book's `"b"` scope over global `"g"`.
    pub fn get_exact_term(&self, book_key: &str, text: &str) -> Option<(String, TermEntry)> {
        let norm = normalize_term_key(text);
        if norm.is_empty() {
            return None;
        }
        let b_key = make_term_key("b", Some(book_key), &norm);
        if let Some(entry) = self.entries.get(&b_key) {
            return Some((b_key, entry.clone()));
        }
        let g_key = make_term_key("g", None, &norm);
        self.entries
            .get(&g_key)
            .map(|entry| (g_key, entry.clone()))
    }

    /// Scans `text` for cached terms visible to `book_key` (`"g"` or matching `"b"`).
    /// Matches longest phrases first with word boundaries and supports `one's` wildcard.
    pub fn find_cached_terms(&self, book_key: &str, text: &str) -> Vec<(String, TermEntry)> {
        let text_tokens = tokenize_for_match(text);
        if text_tokens.is_empty() {
            return Vec::new();
        }

        let mut candidates: Vec<(String, &str, &TermEntry, Vec<String>)> = self
            .entries
            .iter()
            .filter_map(|(k, e)| {
                let visible = e.scope == "g"
                    || (e.scope == "b" && e.book_key.as_deref() == Some(book_key));
                if !visible {
                    return None;
                }
                let norm = normalize_term_key(&e.term);
                let pat_tokens = tokenize_for_match(&norm);
                if pat_tokens.is_empty() {
                    return None;
                }
                Some((norm, k.as_str(), e, pat_tokens))
            })
            .collect();

        // Longest phrase first; on tie prefer book-scoped `"b"` over `"g"`, then key.
        candidates.sort_by(|a, b| {
            b.0.len()
                .cmp(&a.0.len())
                .then_with(|| b.3.len().cmp(&a.3.len()))
                .then_with(|| (a.2.scope != "b").cmp(&(b.2.scope != "b")))
                .then_with(|| a.1.cmp(b.1))
        });

        let mut used = vec![false; text_tokens.len()];
        let mut seen_norm = HashSet::new();
        let mut matched = Vec::new();

        for (norm, key, entry, pat_tokens) in candidates {
            if pat_tokens.len() > text_tokens.len() {
                continue;
            }
            if seen_norm.contains(&norm) {
                continue;
            }
            let plen = pat_tokens.len();
            let mut found = false;
            for start in 0..=(text_tokens.len() - plen) {
                if (start..start + plen).any(|idx| used[idx]) {
                    continue;
                }
                let ok = pat_tokens
                    .iter()
                    .enumerate()
                    .all(|(i, pat)| token_matches(pat, &text_tokens[start + i]));
                if ok {
                    for slot in &mut used[start..start + plen] {
                        *slot = true;
                    }
                    found = true;
                    break;
                }
            }
            if found {
                seen_norm.insert(norm);
                matched.push((key.to_string(), entry.clone()));
            }
        }

        matched
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_term_key_handles_quotes_markdown_and_spacing() {
        assert_eq!(normalize_term_key("  **One’s**   `hand`! "), "one's hand");
        assert_eq!(normalize_term_key("“Self-evident,”"), "self-evident");
        assert_eq!(normalize_term_key("  (turn\t\nover)  "), "turn over");
        assert_eq!(normalize_term_key("***"), "");
    }

    #[test]
    fn parse_and_strip_mem_lines_tolerates_prefixes_and_caps_at_two() {
        let raw = "\
# 直译
直译内容。

# 解读
- **它到底在说什么**：核心意思。
- **特殊词与用语**：**bite the bullet** 硬着头皮。

MEM: bite the bullet | g | 硬着头皮扛下去
- MEM: **cold shoulder** | b | 冷淡对待（本书语境）
* **MEM:** bad line without pipes
MEM: foo | x | invalid scope
MEM: third valid | g | 超过两条应被忽略";

        let (cleaned, entries) = parse_and_strip_mem_lines(raw, "book_a");
        assert!(!cleaned.contains("MEM:"));
        assert!(cleaned.contains("# 直译"));
        assert!(cleaned.contains("硬着头皮。"));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].term, "bite the bullet");
        assert_eq!(entries[0].scope, "g");
        assert_eq!(entries[0].book_key, None);
        assert_eq!(entries[1].term, "cold shoulder");
        assert_eq!(entries[1].scope, "b");
        assert_eq!(entries[1].book_key.as_deref(), Some("book_a"));
    }

    #[test]
    fn find_cached_terms_respects_boundaries_priority_wildcard_and_scope() {
        let mut cache = TermCache::default();
        cache.upsert(TermEntry {
            term: "in".to_string(),
            scope: "g".to_string(),
            book_key: None,
            meaning: "在里面".to_string(),
            hits: 0,
        });
        cache.upsert(TermEntry {
            term: "break a leg".to_string(),
            scope: "g".to_string(),
            book_key: None,
            meaning: "祝好运".to_string(),
            hits: 0,
        });
        cache.upsert(TermEntry {
            term: "break".to_string(),
            scope: "g".to_string(),
            book_key: None,
            meaning: "打破".to_string(),
            hits: 0,
        });
        cache.upsert(TermEntry {
            term: "make up one's mind".to_string(),
            scope: "g".to_string(),
            book_key: None,
            meaning: "下定决心".to_string(),
            hits: 0,
        });
        cache.upsert(TermEntry {
            term: "irony".to_string(),
            scope: "g".to_string(),
            book_key: None,
            meaning: "通用反讽义".to_string(),
            hits: 0,
        });
        cache.upsert(TermEntry {
            term: "irony".to_string(),
            scope: "b".to_string(),
            book_key: Some("book_a".to_string()),
            meaning: "本书特指反讽".to_string(),
            hits: 0,
        });
        cache.upsert(TermEntry {
            term: "secret".to_string(),
            scope: "b".to_string(),
            book_key: Some("book_b".to_string()),
            meaning: "仅 B 书可见".to_string(),
            hits: 0,
        });

        let text = "Inside the room, she decided to break a leg and make up author's mind about irony and secret.";
        let hits_a = cache.find_cached_terms("book_a", text);
        let terms_a: Vec<&str> = hits_a.iter().map(|(_, e)| e.term.as_str()).collect();
        // Word boundary prevents "in" matching "inside".
        assert!(!terms_a.contains(&"in"));
        // Longest phrase wins over "break".
        assert!(terms_a.contains(&"break a leg"));
        assert!(!terms_a.contains(&"break"));
        // `one's` matches possessive `author's`.
        assert!(terms_a.contains(&"make up one's mind"));
        // Book "b" overrides global "g" for book_a.
        let irony = hits_a.iter().find(|(_, e)| e.term == "irony").unwrap();
        assert_eq!(irony.1.meaning, "本书特指反讽");
        // Book B's entry must not leak into book_a.
        assert!(!terms_a.contains(&"secret"));

        // `one's` also matches pronouns like `his` / `their`.
        let hits_pron = cache.find_cached_terms("book_a", "He finally made up his mind.");
        assert!(hits_pron.is_empty());
        let hits_pron2 = cache.find_cached_terms("book_a", "They make up their mind.");
        assert!(hits_pron2
            .iter()
            .any(|(_, e)| e.term == "make up one's mind"));
    }

    #[test]
    fn exact_term_prefers_book_scope_and_roundtrips_with_eviction() {
        let mut cache = TermCache::default();
        cache.upsert(TermEntry {
            term: "Crown".to_string(),
            scope: "g".to_string(),
            book_key: None,
            meaning: "王冠".to_string(),
            hits: 1,
        });
        cache.upsert(TermEntry {
            term: "crown".to_string(),
            scope: "b".to_string(),
            book_key: Some("book_a".to_string()),
            meaning: "王室权力".to_string(),
            hits: 2,
        });
        let (_, hit_a) = cache.get_exact_term("book_a", "“Crown”").unwrap();
        assert_eq!(hit_a.meaning, "王室权力");
        let (_, hit_b) = cache.get_exact_term("book_b", "crown").unwrap();
        assert_eq!(hit_b.meaning, "王冠");

        let path = std::env::temp_dir().join(format!(
            "easydu_term_cache_test_{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        cache.save(&path).expect("save term cache");
        let loaded = TermCache::load(&path);
        assert_eq!(loaded.entries.len(), 2);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn upsert_evicts_lowest_hit_entry_when_over_cap() {
        let mut cache = TermCache::default();
        cache.upsert(TermEntry {
            term: "coldterm".to_string(),
            scope: "g".to_string(),
            book_key: None,
            meaning: "low hits".to_string(),
            hits: 0,
        });
        for i in 0..MAX_TERM_CACHE_ENTRIES {
            cache.upsert(TermEntry {
                term: format!("term-{i}"),
                scope: "g".to_string(),
                book_key: None,
                meaning: "m".to_string(),
                hits: 5,
            });
        }
        assert_eq!(cache.entries.len(), MAX_TERM_CACHE_ENTRIES);
        assert!(cache.get_exact_term("any", "coldterm").is_none());
    }
}
