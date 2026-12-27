pub mod cleaner;
pub mod morph;
pub mod stardict;

use cleaner::{has_chinese_definition, parse_ecdict_plain, parse_oxford_html, ParsedEntry};
use morph::{
    classify_inflection, derivation_candidates, inflection_candidates, DerivationStrength,
};
use stardict::{discover_stardicts, StarDict};

const DICT_ROOTS: &[&str] = &["/mnt/us/easydu/dict", "/mnt/us/koreader/data/dict"];

#[derive(Debug, Clone)]
pub struct LookupResult {
    pub query: String,
    pub headword: String,
    pub source_name: String,
    pub relation_label: Option<String>,
    pub root_word: Option<String>,
    pub root_pos: Option<String>,
    /// Full, un-truncated Chinese definitions of the root word.
    pub root_lines: Vec<String>,
    pub phonetic: Option<String>,
    pub lines: Vec<String>,
    #[allow(dead_code)]
    pub found: bool,
}

pub struct DictEngine {
    oxford: Option<StarDict>,
    ecdict: Option<StarDict>,
}

fn is_combining_mark(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// Fold Latin diacritics to ASCII (café -> cafe, naïve -> naive),
/// dropping combining marks. Case is preserved.
fn fold_diacritics(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    for c in word.chars() {
        if is_combining_mark(c) {
            continue;
        }
        if c.is_ascii() {
            out.push(c);
            continue;
        }
        let lower: String = c.to_lowercase().collect();
        let folded: Option<&str> = match lower.as_str() {
            "à" | "á" | "â" | "ã" | "ä" | "å" | "ā" | "ă" | "ą" => Some("a"),
            "è" | "é" | "ê" | "ë" | "ē" | "ĕ" | "ė" | "ę" | "ě" => Some("e"),
            "ì" | "í" | "î" | "ï" | "ĩ" | "ī" | "ĭ" | "į" | "ı" => Some("i"),
            "ò" | "ó" | "ô" | "õ" | "ö" | "ø" | "ō" | "ŏ" | "ő" => Some("o"),
            "ù" | "ú" | "û" | "ü" | "ũ" | "ū" | "ŭ" | "ů" | "ű" | "ų" => Some("u"),
            "ý" | "ÿ" | "ŷ" => Some("y"),
            "ñ" | "ŋ" => Some("n"),
            "ç" | "ć" | "ĉ" | "ċ" | "č" => Some("c"),
            "ś" | "ŝ" | "ş" | "š" => Some("s"),
            "ź" | "ż" | "ž" => Some("z"),
            "ŕ" | "ř" => Some("r"),
            "ĺ" | "ľ" | "ł" => Some("l"),
            "ĝ" | "ğ" => Some("g"),
            "ĥ" => Some("h"),
            "ĵ" => Some("j"),
            "ŵ" => Some("w"),
            "đ" | "ð" => Some("d"),
            "þ" => Some("th"),
            "ß" => Some("ss"),
            "æ" => Some("ae"),
            "œ" => Some("oe"),
            _ => None,
        };
        match folded {
            Some(f) if c.is_uppercase() => out.push_str(&f.to_ascii_uppercase()),
            Some(f) => out.push_str(f),
            None => out.push(c),
        }
    }
    out
}

/// Query forms to try, best first: the word as written (curly
/// apostrophes normalized), then its diacritic-folded form.
fn query_variants(raw_word: &str) -> Vec<String> {
    let trimmed = raw_word.trim_matches(|c: char| !c.is_alphabetic() && !is_combining_mark(c));
    let normalized: String = trimmed
        .chars()
        .map(|c| if c == '\u{2019}' || c == '\u{2018}' { '\'' } else { c })
        .collect();
    if normalized.is_empty() {
        return Vec::new();
    }
    let mut variants = vec![normalized.clone()];
    let folded = fold_diacritics(&normalized);
    if folded != normalized && !folded.is_empty() {
        variants.push(folded);
    }
    // Possessive: teacher's -> teacher. Only as a fallback
    // variant, so an exact dictionary entry still wins.
    // (teachers' already trims to teachers, which inflects.)
    let stripped = normalized
        .strip_suffix("'s")
        .or_else(|| normalized.strip_suffix("'S"))
        .map(str::to_string);
    if let Some(stripped) = stripped {
        if stripped.chars().count() >= 2 {
            if !variants.contains(&stripped) {
                variants.push(stripped.clone());
            }
            let stripped_folded = fold_diacritics(&stripped);
            if !stripped_folded.is_empty()
                && stripped_folded != stripped
                && !variants.contains(&stripped_folded)
            {
                variants.push(stripped_folded);
            }
        }
    }
    variants
}

/// Relation label for a `.syn` hit: inflection classification
/// first (studies -> study 的复数 / 三单）, agent nouns for verb
/// roots (teacher -> teach 的施动者）, comparatives for adjective
/// roots; `None` when it is a plain derivation (派生自）.
fn syn_relation_label(query: &str, root_word: &str, root_pos: Option<&str>) -> Option<String> {
    let label = classify_inflection(query, root_word);
    if label.starts_with("原型") {
        return None;
    }
    let lower = query.to_ascii_lowercase();
    let pos = root_pos.unwrap_or("");
    if (lower.ends_with("er") || lower.ends_with("or")) && pos.contains("v.") {
        return Some(format!("{root_word} 的施动者"));
    }
    if lower.ends_with("er") && pos.contains("adj") {
        return Some(format!("{root_word} 的比较级"));
    }
    Some(label)
}

impl DictEngine {
    pub fn open_default() -> Self {
        let infos = discover_stardicts(DICT_ROOTS);
        let mut oxford = None;
        let mut ecdict = None;

        for info in infos {
            let key = format!(
                "{} {}",
                info.name.to_lowercase(),
                info.base_path.to_string_lossy().to_lowercase()
            );
            if oxford.is_none() && (key.contains("牛津") || key.contains("oxford")) {
                // Lazy: idx/syn anchors load on first lookup, not at
                // startup, so the bookshelf shows sooner.
                eprintln!("[easydu-dict] registered lazy oxford: {}", info.name);
                oxford = Some(StarDict::lazy(info));
            } else if ecdict.is_none() && key.contains("ecdict") {
                eprintln!("[easydu-dict] registered lazy fallback: {}", info.name);
                ecdict = Some(StarDict::lazy(info));
            }
        }

        Self { oxford, ecdict }
    }

    pub fn lookup(&mut self, raw_word: &str) -> LookupResult {
        let variants = query_variants(raw_word);
        if variants.is_empty() {
            return Self::not_found(raw_word);
        }
        let mut last = None;
        for variant in &variants {
            let result = self.lookup_one(variant.clone());
            if result.found {
                return result;
            }
            last = Some(result);
        }
        last.unwrap_or_else(|| Self::not_found(raw_word))
    }

    fn lookup_one(&mut self, query: String) -> LookupResult {

        // 1. Oxford 9 exact match
        if let Some(ref mut ox) = self.oxford {
            if let Some(entry) = ox.lookup_exact_ci(&query) {
                let parsed = parse_oxford_html(&entry.body, &entry.word);

                // Case 1A: Derivative stub in Oxford 9 (e.g. `gratification`, `randomness`
                // containing only phonetic/POS + `See main entry at <bword://...>`)
                if !has_chinese_definition(&parsed) {
                    let main_info = Self::resolve_oxford_main_entry(ox, &parsed);
                    let ec_parsed = self
                        .ecdict
                        .as_mut()
                        .and_then(|ec| ec.lookup_exact_ci(&query))
                        .map(|e| parse_ecdict_plain(&e.body))
                        .filter(has_chinese_definition);

                    if let Some(ec) = ec_parsed {
                        let (rw, rpos, rlines, rel) = match main_info {
                            Some((w, p)) if !w.eq_ignore_ascii_case(&query) => {
                                let pos_label = p
                                    .pos_summary
                                    .as_deref()
                                    .map(|x| format!(" ({x})"))
                                    .unwrap_or_default();
                                (
                                    Some(w.clone()),
                                    p.pos_summary,
                                    p.lines,
                                    Some(format!("派生自 {w}{pos_label}")),
                                )
                            }
                            _ => {
                                let (rw, rel, rpos, rlines) = Self::find_derivation_root(ox, &query);
                                (rw, rpos, rlines, rel)
                            }
                        };
                        return LookupResult {
                            query,
                            headword: entry.word,
                            source_name: "牛津9 + ECDICT".to_string(),
                            relation_label: rel,
                            root_word: rw,
                            root_pos: rpos,
                            root_lines: rlines,
                            phonetic: parsed.phonetic.or(ec.phonetic),
                            lines: ec.lines,
                            found: true,
                        };
                    }

                    // No ECDICT definition: promote Oxford main entry's full Chinese definitions
                    // so a card NEVER displays empty definitions.
                    if let Some((main_word, main_parsed)) = main_info {
                        if has_chinese_definition(&main_parsed) {
                            let pos_label = main_parsed
                                .pos_summary
                                .as_deref()
                                .map(|x| format!(" ({x})"))
                                .unwrap_or_default();
                            return LookupResult {
                                query,
                                headword: main_word.clone(),
                                source_name: "牛津9".to_string(),
                                relation_label: Some(format!("派生自 {main_word}{pos_label}")),
                                root_word: None,
                                root_pos: None,
                                root_lines: Vec::new(),
                                phonetic: parsed.phonetic.or(main_parsed.phonetic),
                                lines: main_parsed.lines,
                                found: true,
                            };
                        }
                    }
                    // Fall through to syn / rules / ECDICT below!
                } else {
                    // Case 1B: Full Oxford 9 entry (e.g. `tolerance`, `principally`, `aesthetic`)
                    let (root_word, relation_label, root_pos, root_lines) =
                        Self::find_syn_or_derivation_root(ox, &query);
                    return LookupResult {
                        query,
                        headword: entry.word,
                        source_name: "牛津9".to_string(),
                        relation_label,
                        root_word,
                        root_pos,
                        root_lines,
                        phonetic: parsed.phonetic,
                        lines: parsed.lines,
                        found: true,
                    };
                }
            }

            // 2. Oxford 9 .syn inflection index
            if let Some(entry) = ox.lookup_syn(&query) {
                let parsed = parse_oxford_html(&entry.body, &entry.word);
                if has_chinese_definition(&parsed) {
                    let label = syn_relation_label(&query, &entry.word, parsed.pos_summary.as_deref())
                        .unwrap_or_else(|| format!("派生自 {}", entry.word));
                    return LookupResult {
                        query,
                        headword: entry.word,
                        source_name: "牛津9".to_string(),
                        relation_label: Some(label),
                        root_word: None,
                        root_pos: None,
                        root_lines: Vec::new(),
                        phonetic: parsed.phonetic,
                        lines: parsed.lines,
                        found: true,
                    };
                }
            }

            // 3. Rule-based / irregular fallback verified against Oxford 9
            for (cand, label) in inflection_candidates(&query) {
                if let Some(entry) = ox.lookup_exact_ci(&cand) {
                    let parsed = parse_oxford_html(&entry.body, &entry.word);
                    if has_chinese_definition(&parsed) {
                        return LookupResult {
                            query,
                            headword: entry.word,
                            source_name: "牛津9".to_string(),
                            relation_label: Some(label),
                            root_word: None,
                            root_pos: None,
                            root_lines: Vec::new(),
                            phonetic: parsed.phonetic,
                            lines: parsed.lines,
                            found: true,
                        };
                    }
                }
            }
        }

        // 4. ECDICT lazy fallback (3.4M entries)
        if let Some(ref mut ec) = self.ecdict {
            if let Some(entry) = ec.lookup_exact_ci(&query) {
                let parsed = parse_ecdict_plain(&entry.body);
                if has_chinese_definition(&parsed) {
                    return self.build_ecdict_result(query, entry.word, parsed, None);
                }
            }
            for (cand, label) in inflection_candidates(&query) {
                if let Some(entry) = ec.lookup_exact_ci(&cand) {
                    let parsed = parse_ecdict_plain(&entry.body);
                    if has_chinese_definition(&parsed) {
                        return self.build_ecdict_result(query, entry.word, parsed, Some(label));
                    }
                }
            }
        }

        Self::not_found(&query)
    }

    fn resolve_oxford_main_entry(
        ox: &mut StarDict,
        stub: &ParsedEntry,
    ) -> Option<(String, ParsedEntry)> {
        if let Some(ref target) = stub.main_entry_ref {
            if let Some(ref inline_html) = stub.main_entry_html {
                let parsed = parse_oxford_html(inline_html, target);
                if has_chinese_definition(&parsed) {
                    return Some((target.clone(), parsed));
                }
            }
            if let Some(entry) = ox.lookup_exact_ci(target) {
                let parsed = parse_oxford_html(&entry.body, &entry.word);
                if has_chinese_definition(&parsed) {
                    return Some((entry.word, parsed));
                }
            }
        }
        None
    }

    fn build_ecdict_result(
        &mut self,
        query: String,
        headword: String,
        parsed: ParsedEntry,
        relation_label: Option<String>,
    ) -> LookupResult {
        let (root_word, der_label, root_pos, root_lines) = if relation_label.is_none() {
            if let Some(ref mut ox) = self.oxford {
                Self::find_syn_or_derivation_root(ox, &query)
            } else {
                (None, None, None, Vec::new())
            }
        } else {
            (None, relation_label, None, Vec::new())
        };

        LookupResult {
            query,
            headword,
            source_name: "ECDICT".to_string(),
            relation_label: der_label,
            root_word,
            root_pos,
            root_lines,
            phonetic: parsed.phonetic,
            lines: parsed.lines,
            found: true,
        }
    }

    fn find_syn_or_derivation_root(
        ox: &mut StarDict,
        word: &str,
    ) -> (Option<String>, Option<String>, Option<String>, Vec<String>) {
        if let Some(syn_entry) = ox.lookup_syn(word) {
            if !syn_entry.word.eq_ignore_ascii_case(word) {
                let parsed = parse_oxford_html(&syn_entry.body, &syn_entry.word);
                if has_chinese_definition(&parsed) {
                    // Inflection/agent/comparative labels win over a
                    // generic 派生自； only plain derivations keep
                    // the root section.
                    match syn_relation_label(word, &syn_entry.word, parsed.pos_summary.as_deref()) {
                        Some(label) if label.ends_with("的施动者") => {
                            return (
                                Some(syn_entry.word),
                                Some(label),
                                parsed.pos_summary,
                                parsed.lines,
                            );
                        }
                        Some(label) => return (None, Some(label), None, Vec::new()),
                        None => {
                            let pos_label = parsed
                                .pos_summary
                                .as_deref()
                                .map(|p| format!(" ({p})"))
                                .unwrap_or_default();
                            let rel = format!("派生自 {}{}", syn_entry.word, pos_label);
                            return (
                                Some(syn_entry.word),
                                Some(rel),
                                parsed.pos_summary,
                                parsed.lines,
                            );
                        }
                    }
                }
            }
        }
        Self::find_derivation_root(ox, word)
    }

    fn find_derivation_root(
        ox: &mut StarDict,
        word: &str,
    ) -> (Option<String>, Option<String>, Option<String>, Vec<String>) {
        // Dictionary evidence for weak affixes: a .syn entry
        // pointing at the candidate, or the candidate's own
        // `Phr & Deriv:` list naming this word.
        let syn_root = ox.lookup_syn(word).map(|e| e.word);
        for (cand, strength) in derivation_candidates(word) {
            let Some(root_entry) = ox.lookup_exact_ci(&cand) else {
                continue;
            };
            let parsed = parse_oxford_html(&root_entry.body, &root_entry.word);
            if !has_chinese_definition(&parsed) {
                continue;
            }
            let has_evidence = strength == DerivationStrength::Strong
                || syn_root
                    .as_deref()
                    .is_some_and(|r| r.eq_ignore_ascii_case(&root_entry.word))
                || parsed
                    .deriv_words
                    .iter()
                    .any(|w| w.eq_ignore_ascii_case(word));
            if !has_evidence {
                continue;
            }
            let lower = word.to_ascii_lowercase();
            let pos = parsed.pos_summary.as_deref().unwrap_or("");
            let rel = if (lower.ends_with("er") || lower.ends_with("or")) && pos.contains("v.") {
                format!("{} 的施动者", root_entry.word)
            } else {
                let pos_label = parsed
                    .pos_summary
                    .as_deref()
                    .map(|p| format!(" ({p})"))
                    .unwrap_or_default();
                format!("派生自 {}{}", root_entry.word, pos_label)
            };
            return (
                Some(root_entry.word),
                Some(rel),
                parsed.pos_summary,
                parsed.lines,
            );
        }
        (None, None, None, Vec::new())
    }

    fn not_found(query: &str) -> LookupResult {
        LookupResult {
            query: query.to_string(),
            headword: query.to_string(),
            source_name: "本地词库".to_string(),
            relation_label: None,
            root_word: None,
            root_pos: None,
            root_lines: Vec::new(),
            phonetic: None,
            lines: vec!["本地词库未收录该词，可点击下方「AI 解释」查询。".to_string()],
            found: false,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::io::Write;
    use stardict::StarDictInfo;

    fn write_stardict(
        dir: &std::path::Path,
        prefix: &str,
        entries: &[(&str, &str)],
        syns: &[(&str, u32)],
        seq: &str,
    ) -> StarDictInfo {
        let _ = fs::create_dir_all(dir);
        let base = dir.join(prefix);
        let mut dict_buf = Vec::new();
        let mut idx_buf = Vec::new();

        let mut sorted: Vec<(&str, &str)> = entries.to_vec();
        sorted.sort_by(|a, b| stardict::stardict_cmp(a.0.as_bytes(), b.0.as_bytes()));

        for (word, body) in &sorted {
            let off = dict_buf.len() as u32;
            dict_buf.extend_from_slice(body.as_bytes());
            let sz = body.len() as u32;
            idx_buf.extend_from_slice(word.as_bytes());
            idx_buf.push(0);
            idx_buf.extend_from_slice(&off.to_be_bytes());
            idx_buf.extend_from_slice(&sz.to_be_bytes());
        }

        let has_syn = !syns.is_empty();
        if has_syn {
            let mut syn_sorted = syns.to_vec();
            syn_sorted.sort_by(|a, b| stardict::stardict_cmp(a.0.as_bytes(), b.0.as_bytes()));
            let mut syn_buf = Vec::new();
            for (word, idx_num) in syn_sorted {
                syn_buf.extend_from_slice(word.as_bytes());
                syn_buf.push(0);
                syn_buf.extend_from_slice(&idx_num.to_be_bytes());
            }
            File::create(base.with_extension("syn"))
                .unwrap()
                .write_all(&syn_buf)
                .unwrap();
        }

        File::create(base.with_extension("dict"))
            .unwrap()
            .write_all(&dict_buf)
            .unwrap();
        File::create(base.with_extension("idx"))
            .unwrap()
            .write_all(&idx_buf)
            .unwrap();
        File::create(base.with_extension("ifo"))
            .unwrap()
            .write_all(
                format!("StarDict's dict ifo file\nversion=3.0.0\nbookname={prefix}\nsametypesequence={seq}\n")
                    .as_bytes(),
            )
            .unwrap();

        StarDictInfo {
            name: prefix.to_string(),
            base_path: base,
            same_type_seq: seq.to_string(),
            has_syn,
        }
    }

    pub fn make_real_sample_engine(tag: &str) -> (DictEngine, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("easydu_test_real4_{tag}"));
        let _ = fs::remove_dir_all(&dir);

        let ox_entries: Vec<(&str, &str)> = vec![
            (
                "aesthetic",
                r#"<a ></a><span> <span><b>aesthetic</b></span></span><span> <span>/i:sˈθetik, es-/ <b>adj.</b> &amp; <b>n.</b> (US also [美亦] <b>esthetic</b>)</span></span><div><span><i><b>adj.</b></i> <span><div><b>1.</b> <span>concerned with beauty or the appreciation of beauty 美学的；审美的</span></div><div><b>2.</b> <span>having such appreciation; sensitive to beauty 具有美感的，有品位的</span></div><div><b>3.</b> <span>in accordance with the principles of good taste 符合美学原理的</span></div></span></span></div><div><span><i><b>n.</b></i> <span><div><b>1.</b> <i>(in <b>pl.</b> 用复数)</i> <span>the philosophy of the beautiful, esp. in art 美学</span></div><div><b>2.</b> <span>a set of principles of good taste and the appreciation of beauty （审）美学原理</span></div></span></span></div><div><b>Phr &amp; Deriv:</b><div><span><b>aesthetically</b></span></div></div>"#,
            ),
            (
                "gratification",
                r#"<div><span><b>gratification</b></span> <span> <i>/-fiˈkeiʃ(ə)n/ <b>n.</b></i> </span></div> <span>See main entry at <a href="bword://gratify">gratify</a></span><br/><span>----> </span><span> <span><b>gratify</b></span></span><span> /ˈɡrætifai/</span><div><span><i><b>v. tr.</b> (<b>-fies</b>, <b>-fied</b>)</i> <span><div><b>1.</b> <span><b>a.</b> <span>please, delight 使高兴；使喜悦</span></span><span><br/><b>b.</b> <span>please by compliance; assent to the wish of 使满意；满足…愿望</span></span></div><div><b>2.</b> <span>indulge in or yield to (a feeling or desire) <span>(对感情、要求）纵容；屈从</span></span></div></span></span></div>"#,
            ),
            (
                "gratify",
                r#"<span><b>gratify</b></span><span> /ˈɡrætifai/</span><div><span><i><b>v. tr.</b></i> <span><div><b>1.</b> <span><b>a.</b> <span>please, delight 使高兴；使喜悦</span></span><span><br/><b>b.</b> <span>please by compliance 使满意；满足…愿望</span></span></div><div><b>2.</b> <span>indulge in <span>(对感情、要求）纵容；屈从</span></span></div></span></span></div>"#,
            ),
            (
                "principal",
                r#"<a ></a><span> <span><b>principal</b></span></span><span> <span>/ˈprinsip(ə)l/ <b>adj.</b> &amp; <b>n.</b></span></span><div><span><i><b>adj.</b></i> <span><div><b>1.</b> <i>(usu. 通常作 <b>attrib.</b>)</i> <span>first in rank or importance; chief <span>第一的；首要的；主要的</span></span></div><div><b>2.</b> <span>main, leading <span>首要的；领头的</span></span></div><div><b>3.</b> <span>constituting the original sum invested or lent （钱）本金的</span></div></span></span></div><div><span><i><b>n.</b></i> <span><div><b>1.</b> <span>a head, ruler, or superior 为首的人；首领；长官</span></div><div><b>2.</b> <span>the head of some schools (学校、学院、大学的）校长</span></div><div><b>3.</b> <span>the leading performer 主角，主要演员</span></div></span></span></div>"#,
            ),
            (
                "principally",
                r#"<span> <span><b>principally</b></span></span><span> /ˈprinsip(ə)li/</span><div><span><i><b>adv.</b></i> <span>for the most part; chiefly 大部分；主要地</span></span></div>"#,
            ),
            (
                "random",
                r#"<a ></a><span> <span><b>random</b></span></span><span> /ˈrændəm/</span><div><span><i><b>adj.</b></i> <span><div><b>1.</b> <span>made without method <span>任意的</span></span></div><div><b>2.</b> <i><b>Statistics </b> <span><b>【统计学】</b></span></i> <span><b>a.</b> <span>with equal chances 随机的</span></span><span><br/><b>b.</b> <span>given by a random process 通过随机处理得到的</span></span></div><div><b>3.</b> <span>of masonry （石料建筑等）石块形状和大小不规则的</span></div></span></span></div>"#,
            ),
            (
                "randomness",
                r#"<div><span><b>randomness</b></span> <span> <i><b>n.</b></i> </span></div> <span>See main entry at <a href="bword://random">random</a></span><br/><span>----> </span><span> <span><b>random</b></span></span><span> /ˈrændəm/</span><div><span><i><b>adj.</b></i> <span><div><b>1.</b> <span>made without method <span>任意的</span></span></div><div><b>2.</b> <span>with equal chances 随机的</span></div><div><b>3.</b> <span>of masonry （石料建筑等）石块形状和大小不规则的</span></div></span></span></div>"#,
            ),
        ];

        // Sorted order: 0=aesthetic, 1=gratification, 2=gratify, 3=principal, 4=principally, 5=random, 6=randomness
        let ox_syns: Vec<(&str, u32)> = vec![
            ("gratification", 2),
            ("principally", 3),
            ("randomness", 5),
        ];

        let ec_entries: Vec<(&str, &str)> = vec![
            (
                "gratification",
                "音标：.grætifi'keiʃәn\n中文释义：n. 令人满足的事(或物), 满足, 喜悦\n[医] 愿望满足, 满意\n英文释义：n. state of being gratified or satisfied\nn. the act or an instance of satisfying\n词性分布：n:100\n词汇标签：gre\nBNC 词频：14594\n当代语料库词频：12309\n词形变化：s:gratifications",
            ),
            (
                "randomness",
                "中文释义：[计] 随机性\n英文释义：n. the quality of lacking any predictable order or plan\n词性分布：n:100\nBNC 词频：25643\n当代语料库词频：21370\n词形变化：s:randomnesses",
            ),
        ];

        let ox_info = write_stardict(&dir.join("ox"), "Oxford9", &ox_entries, &ox_syns, "h");
        let ec_info = write_stardict(&dir.join("ec"), "ECDICT", &ec_entries, &[], "m");

        let engine = DictEngine {
            oxford: Some(StarDict::open_eager(ox_info).unwrap()),
            ecdict: Some(StarDict::lazy(ec_info)),
        };
        (engine, dir)
    }

    fn make_derivation_engine(tag: &str) -> (DictEngine, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("easydu_test_deriv_{tag}"));
        let _ = fs::remove_dir_all(&dir);
        let entry = |word: &str, pos: &str, zh: &str, deriv: &str| {
            (
                word.to_string(),
                format!(
                    "<span><b>{word}</b></span><span> /x/ <b>{pos}</b></span><div><span>{zh}</span></div>{deriv}"
                ),
            )
        };
        let owned: Vec<(String, String)> = vec![
            entry("moth", "n.", "飞蛾", ""),
            entry("mother", "n.", "母亲", ""),
            entry("come", "v.", "来", ""),
            entry("income", "n.", "收入", ""),
            entry(
                "teach",
                "v.",
                "教；教授",
                "<div><b>Phr &amp; Deriv:</b><div><span><b>teacher</b></span></div></div>",
            ),
            entry("teacher", "n.", "教师", ""),
            entry("happy", "adj.", "快乐的", ""),
            entry("unhappy", "adj.", "不快乐的", ""),
            entry("study", "v.", "学习", ""),
            entry("studies", "n.", "研究（复数）", ""),
            entry("cafe", "n.", "咖啡馆", ""),
            entry("naive", "adj.", "天真的", ""),
            entry("don't", "v.", "不要（do not 的缩略）", ""),
        ];
        let refs: Vec<(&str, &str)> = owned
            .iter()
            .map(|(w, b)| (w.as_str(), b.as_str()))
            .collect();
        // Sorted: cafe, come, don't, happy, income, moth, mother,
        // naive, studies, study, teach, teacher, unhappy
        let syns: Vec<(&str, u32)> = vec![("studies", 9)];
        let ox_info = write_stardict(&dir.join("ox"), "Oxford9", &refs, &syns, "h");
        let engine = DictEngine {
            oxford: Some(StarDict::open_eager(ox_info).unwrap()),
            ecdict: None,
        };
        (engine, dir)
    }

    #[test]
    fn weak_derivation_needs_dictionary_evidence() {
        let (mut engine, dir) = make_derivation_engine("weak");
        // mother != moth + er, income != in + come: no 派生行.
        let m = engine.lookup("mother");
        assert!(m.found);
        assert_eq!(m.root_word, None, "mother must not derive from moth: {:?}", m.relation_label);
        assert_eq!(m.relation_label, None);
        let i = engine.lookup("income");
        assert!(i.found);
        assert_eq!(i.root_word, None, "income must not derive from come");
        assert_eq!(i.relation_label, None);
        // teacher: Phr & Deriv evidence on teach -> 施动者 label.
        let t = engine.lookup("teacher");
        assert_eq!(t.root_word.as_deref(), Some("teach"));
        assert_eq!(t.relation_label.as_deref(), Some("teach 的施动者"));
        // unhappy: strong un- prefix labels automatically.
        let u = engine.lookup("unhappy");
        assert_eq!(u.root_word.as_deref(), Some("happy"));
        assert!(u.relation_label.as_deref().unwrap().starts_with("派生自 happy"));
        // studies: syn label is inflection, not 派生自.
        let st = engine.lookup("studies");
        assert_eq!(st.relation_label.as_deref(), Some("study 的复数 / 三单"));
        assert_eq!(st.root_word, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn diacritic_and_curly_apostrophe_queries() {
        let (mut engine, dir) = make_derivation_engine("fold");
        assert_eq!(engine.lookup("café").headword, "cafe");
        assert!(engine.lookup("café").found);
        assert_eq!(engine.lookup("naïve").headword, "naive");
        assert_eq!(engine.lookup("don’t").headword, "don't");
        assert!(engine.lookup("don’t").found);
        // Combining acute accent form also folds.
        assert_eq!(engine.lookup("cafe\u{301}").headword, "cafe");
        assert_eq!(query_variants("café"), vec!["café", "cafe"]);
        assert_eq!(query_variants("don’t"), vec!["don't"]);
        assert_eq!(query_variants("teacher's"), vec!["teacher's", "teacher"]);
        assert_eq!(query_variants("teachers'"), vec!["teachers"]);
        assert_eq!(engine.lookup("teacher's").headword, "teacher");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tests_four_real_words_no_empty_no_truncation() {
        let (mut engine, dir) = make_real_sample_engine("unit");

        let g = engine.lookup("gratification");
        assert!(g.found);
        assert!(g.lines.iter().any(|l| l.contains("满足")));
        for bad in [
            "英文释义",
            "state of being gratified",
            "词性分布",
            "词汇标签",
            "词形变化",
            "BNC",
            "柯林斯星级",
            "当代语料库词频",
        ] {
            assert!(!g.lines.iter().any(|l| l.contains(bad)));
        }
        assert_eq!(g.root_word.as_deref(), Some("gratify"));
        assert!(g.root_lines.iter().any(|l| l.contains("使高兴；使喜悦")));
        assert!(g.root_lines.iter().any(|l| l.contains("纵容；屈从")));
        assert!(!g.root_lines.iter().any(|l| l.ends_with('…')));

        let r = engine.lookup("randomness");
        assert!(r.found);
        assert!(r.lines.iter().any(|l| l.contains("随机性")));
        for bad in [
            "英文释义",
            "lacking any predictable order",
            "词性分布",
            "词汇标签",
            "词形变化",
            "BNC",
            "柯林斯星级",
            "当代语料库词频",
        ] {
            assert!(!r.lines.iter().any(|l| l.contains(bad)));
        }
        assert_eq!(r.root_word.as_deref(), Some("random"));
        assert!(r.root_lines.iter().any(|l| l.contains("任意的")));
        assert!(r.root_lines.iter().any(|l| l.contains("不规则的")));

        let p = engine.lookup("principally");
        assert!(p.found);
        assert!(p.lines.iter().any(|l| l.contains("大部分；主要地")));
        assert_eq!(p.root_word.as_deref(), Some("principal"));
        assert!(p.root_lines.iter().any(|l| l.contains("校长")));
        assert!(p.root_lines.iter().any(|l| l.contains("主要演员")));

        let a = engine.lookup("aesthetic");
        assert!(a.found);
        assert!(a.lines.iter().any(|l| l.contains("美学的；审美的")));
        assert!(a.lines.iter().any(|l| l.contains("美学原理")));

        let _ = fs::remove_dir_all(&dir);
    }
}
