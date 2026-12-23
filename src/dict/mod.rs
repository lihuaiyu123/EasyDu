pub mod cleaner;
pub mod morph;
pub mod stardict;

use cleaner::{has_chinese_definition, parse_ecdict_plain, parse_oxford_html, ParsedEntry};
use morph::{classify_inflection, derivation_candidates, inflection_candidates};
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
                match StarDict::open_eager(info) {
                    Ok(d) => oxford = Some(d),
                    Err(err) => eprintln!("[easydu-dict] open oxford failed: {err}"),
                }
            } else if ecdict.is_none() && key.contains("ecdict") {
                eprintln!("[easydu-dict] registered lazy fallback: {}", info.name);
                ecdict = Some(StarDict::lazy(info));
            }
        }

        Self { oxford, ecdict }
    }

    pub fn lookup(&mut self, raw_word: &str) -> LookupResult {
        let query = raw_word
            .trim_matches(|c: char| !c.is_ascii_alphabetic())
            .to_string();
        if query.is_empty() {
            return Self::not_found(raw_word);
        }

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
                    let label = classify_inflection(&query, &entry.word);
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
        Self::find_derivation_root(ox, word)
    }

    fn find_derivation_root(
        ox: &mut StarDict,
        word: &str,
    ) -> (Option<String>, Option<String>, Option<String>, Vec<String>) {
        for cand in derivation_candidates(word) {
            if ox.contains_ci(&cand) {
                if let Some(root_entry) = ox.lookup_exact_ci(&cand) {
                    let parsed = parse_oxford_html(&root_entry.body, &root_entry.word);
                    if has_chinese_definition(&parsed) {
                        let pos_label = parsed
                            .pos_summary
                            .as_deref()
                            .map(|p| format!(" ({p})"))
                            .unwrap_or_default();
                        let rel = format!("派生自 {}{}", root_entry.word, pos_label);
                        return (
                            Some(root_entry.word),
                            Some(rel),
                            parsed.pos_summary,
                            parsed.lines,
                        );
                    }
                }
            }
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
