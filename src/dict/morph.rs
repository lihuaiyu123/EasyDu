/// High-frequency irregular verb/adjective lookup table returning `(lemma, Chinese label)`.
pub fn lookup_irregular(word: &str) -> Option<(&'static str, &'static str)> {
    const TABLE: &[(&str, &str, &str)] = &[
        ("am", "be", "第一人称单数现在式"),
        ("is", "be", "第三人称单数现在式"),
        ("are", "be", "复数现在式"),
        ("was", "be", "过去式"),
        ("were", "be", "过去式"),
        ("been", "be", "过去分词"),
        ("being", "be", "现在分词"),
        ("went", "go", "过去式"),
        ("gone", "go", "过去分词"),
        ("goes", "go", "第三人称单数"),
        ("saw", "see", "过去式"),
        ("seen", "see", "过去分词"),
        ("came", "come", "过去式"),
        ("did", "do", "过去式"),
        ("done", "do", "过去分词"),
        ("does", "do", "第三人称单数"),
        ("had", "have", "过去式 / 过去分词"),
        ("has", "have", "第三人称单数"),
        ("made", "make", "过去式 / 过去分词"),
        ("took", "take", "过去式"),
        ("taken", "take", "过去分词"),
        ("got", "get", "过去式 / 过去分词"),
        ("gotten", "get", "过去分词"),
        ("gave", "give", "过去式"),
        ("given", "give", "过去分词"),
        ("knew", "know", "过去式"),
        ("known", "know", "过去分词"),
        ("thought", "think", "过去式 / 过去分词"),
        ("told", "tell", "过去式 / 过去分词"),
        ("found", "find", "过去式 / 过去分词"),
        ("became", "become", "过去式"),
        ("left", "leave", "过去式 / 过去分词"),
        ("felt", "feel", "过去式 / 过去分词"),
        ("brought", "bring", "过去式 / 过去分词"),
        ("began", "begin", "过去式"),
        ("begun", "begin", "过去分词"),
        ("kept", "keep", "过去式 / 过去分词"),
        ("held", "hold", "过去式 / 过去分词"),
        ("wrote", "write", "过去式"),
        ("written", "write", "过去分词"),
        ("stood", "stand", "过去式 / 过去分词"),
        ("heard", "hear", "过去式 / 过去分词"),
        ("meant", "mean", "过去式 / 过去分词"),
        ("met", "meet", "过去式 / 过去分词"),
        ("ran", "run", "过去式"),
        ("running", "run", "现在分词"),
        ("paid", "pay", "过去式 / 过去分词"),
        ("sat", "sit", "过去式 / 过去分词"),
        ("spoke", "speak", "过去式"),
        ("spoken", "speak", "过去分词"),
        ("lay", "lie", "过去式"),
        ("lain", "lie", "过去分词"),
        ("led", "lead", "过去式 / 过去分词"),
        ("grew", "grow", "过去式"),
        ("grown", "grow", "过去分词"),
        ("lost", "lose", "过去式 / 过去分词"),
        ("fell", "fall", "过去式"),
        ("fallen", "fall", "过去分词"),
        ("sent", "send", "过去式 / 过去分词"),
        ("built", "build", "过去式 / 过去分词"),
        ("understood", "understand", "过去式 / 过去分词"),
        ("drew", "draw", "过去式"),
        ("drawn", "draw", "过去分词"),
        ("broke", "break", "过去式"),
        ("broken", "break", "过去分词"),
        ("spent", "spend", "过去式 / 过去分词"),
        ("rose", "rise", "过去式"),
        ("risen", "rise", "过去分词"),
        ("drove", "drive", "过去式"),
        ("driven", "drive", "过去分词"),
        ("bought", "buy", "过去式 / 过去分词"),
        ("wore", "wear", "过去式"),
        ("worn", "wear", "过去分词"),
        ("chose", "choose", "过去式"),
        ("chosen", "choose", "过去分词"),
        ("ate", "eat", "过去式"),
        ("eaten", "eat", "过去分词"),
        ("caught", "catch", "过去式 / 过去分词"),
        ("taught", "teach", "过去式 / 过去分词"),
        ("sold", "sell", "过去式 / 过去分词"),
        ("fought", "fight", "过去式 / 过去分词"),
        ("slept", "sleep", "过去式 / 过去分词"),
        ("won", "win", "过去式 / 过去分词"),
        ("threw", "throw", "过去式"),
        ("thrown", "throw", "过去分词"),
        ("flew", "fly", "过去式"),
        ("flown", "fly", "过去分词"),
        ("forgot", "forget", "过去式"),
        ("forgotten", "forget", "过去分词"),
        ("hidden", "hide", "过去分词"),
        ("hid", "hide", "过去式"),
        ("shook", "shake", "过去式"),
        ("shaken", "shake", "过去分词"),
        ("stole", "steal", "过去式"),
        ("stolen", "steal", "过去分词"),
        ("struck", "strike", "过去式 / 过去分词"),
        ("sung", "sing", "过去分词"),
        ("sang", "sing", "过去式"),
        ("swam", "swim", "过去式"),
        ("swum", "swim", "过去分词"),
        ("drank", "drink", "过去式"),
        ("drunk", "drink", "过去分词"),
        ("hung", "hang", "过去式 / 过去分词"),
        ("stuck", "stick", "过去式 / 过去分词"),
        ("fed", "feed", "过去式 / 过去分词"),
        ("swept", "sweep", "过去式 / 过去分词"),
        ("sought", "seek", "过去式 / 过去分词"),
        ("bore", "bear", "过去式"),
        ("borne", "bear", "过去分词"),
        ("torn", "tear", "过去分词"),
        ("tore", "tear", "过去式"),
        ("swore", "swear", "过去式"),
        ("sworn", "swear", "过去分词"),
        ("forgave", "forgive", "过去式"),
        ("forgiven", "forgive", "过去分词"),
        ("forbade", "forbid", "过去式"),
        ("forbidden", "forbid", "过去分词"),
        ("froze", "freeze", "过去式"),
        ("frozen", "freeze", "过去分词"),
        ("sank", "sink", "过去式"),
        ("sunk", "sink", "过去分词"),
        ("shrank", "shrink", "过去式"),
        ("shrunk", "shrink", "过去分词"),
        ("clung", "cling", "过去式 / 过去分词"),
        ("flung", "fling", "过去式 / 过去分词"),
        ("wound", "wind", "过去式 / 过去分词"),
        ("bound", "bind", "过去式 / 过去分词"),
        ("dug", "dig", "过去式 / 过去分词"),
        ("lit", "light", "过去式 / 过去分词"),
        ("shone", "shine", "过去式 / 过去分词"),
        ("shot", "shoot", "过去式 / 过去分词"),
        ("slid", "slide", "过去式 / 过去分词"),
        ("dealt", "deal", "过去式 / 过去分词"),
        ("knelt", "kneel", "过去式 / 过去分词"),
        ("bent", "bend", "过去式 / 过去分词"),
        ("lent", "lend", "过去式 / 过去分词"),
        ("better", "good / well", "比较级"),
        ("best", "good / well", "最高级"),
        ("worse", "bad / badly", "比较级"),
        ("worst", "bad / badly", "最高级"),
        ("further", "far", "比较级"),
        ("furthest", "far", "最高级"),
        ("farther", "far", "比较级"),
        ("farthest", "far", "最高级"),
        ("children", "child", "复数"),
        ("men", "man", "复数"),
        ("women", "woman", "复数"),
        ("mice", "mouse", "复数"),
        ("teeth", "tooth", "复数"),
        ("feet", "foot", "复数"),
        ("people", "person", "复数"),
        ("lives", "life", "复数"),
    ];

    let lower = word.to_ascii_lowercase();
    for &(form, lemma, label) in TABLE {
        if form == lower {
            return Some((lemma, label));
        }
    }
    None
}

/// Classifies the morphological relationship between `surface` and `lemma` (from `.syn` or rules).
pub fn classify_inflection(surface: &str, lemma: &str) -> String {
    let s = surface.to_ascii_lowercase();
    let l = lemma.to_ascii_lowercase();
    if let Some((irr_l, label)) = lookup_irregular(&s) {
        if irr_l.split(" / ").any(|p| p == l) {
            return format!("{lemma} 的{label}");
        }
    }
    if s.ends_with("ing") && !l.ends_with("ing") {
        return format!("{lemma} 的现在分词");
    }
    if s.ends_with("ed") && !l.ends_with("ed") {
        return format!("{lemma} 的过去式 / 过去分词");
    }
    if s.ends_with("est") && !l.ends_with("est") {
        return format!("{lemma} 的最高级");
    }
    if s.ends_with("er") && !l.ends_with("er") {
        return format!("{lemma} 的比较级或施动者");
    }
    if s.ends_with('s') && !l.ends_with('s') {
        return format!("{lemma} 的复数 / 三单");
    }
    format!("原型：{lemma}")
}

/// Generates candidate inflectional lemmas with Chinese relation labels.
pub fn inflection_candidates(word: &str) -> Vec<(String, String)> {
    let w = word.to_ascii_lowercase();
    let mut out = Vec::new();
    if w.len() < 3 {
        return out;
    }

    if let Some((lemma, label)) = lookup_irregular(&w) {
        let base = lemma.split(" / ").next().unwrap_or(lemma);
        out.push((base.to_string(), format!("{base} 的{label}")));
    }

    if let Some(stem) = w.strip_suffix("ing") {
        if stem.len() >= 2 {
            // consonant+y stem is ie -> y respelling: dying -> die
            // (before dye), lying -> lie, tying -> tie.
            let ie_form = stem
                .strip_suffix('y')
                .filter(|y_stem| {
                    !y_stem.is_empty()
                        && !y_stem.ends_with(|c: char| "aeiou".contains(c))
                })
                .map(|y_stem| format!("{y_stem}ie"));
            if let Some(ie) = &ie_form {
                out.push((ie.clone(), format!("{ie} 的现在分词")));
            }
            if stem.ends_with("ng") {
                // singing -> sing before singe.
                out.push((stem.to_string(), format!("{stem} 的现在分词")));
                out.push((format!("{stem}e"), format!("{stem}e 的现在分词")));
            } else {
                // stem+e first: hoping -> hope before hop.
                out.push((format!("{stem}e"), format!("{stem}e 的现在分词")));
                out.push((stem.to_string(), format!("{stem} 的现在分词")));
            }
            let b = stem.as_bytes();
            if b.len() >= 3 && b[b.len() - 1].is_ascii_alphabetic() && b[b.len() - 1] == b[b.len() - 2] {
                let single = stem[..stem.len() - 1].to_string();
                out.push((single.clone(), format!("{single} 的现在分词")));
            }
        }
    }

    if let Some(stem) = w.strip_suffix("ed") {
        if stem.len() >= 2 {
            // Short consonant+i stem is ie -> i: died -> die before
            // dy; longer stems are y -> i: studied -> study.
            let y_form = stem.strip_suffix('i').map(|i_stem| (i_stem, format!("{i_stem}y")));
            match &y_form {
                Some((i_stem, y)) if i_stem.len() >= 2 => {
                    out.push((y.clone(), format!("{y} 的过去式 / 过去分词")));
                    out.push((format!("{stem}e"), format!("{stem}e 的过去式 / 过去分词")));
                }
                Some((_, y)) => {
                    out.push((format!("{stem}e"), format!("{stem}e 的过去式 / 过去分词")));
                    out.push((y.clone(), format!("{y} 的过去式 / 过去分词")));
                }
                None => {
                    out.push((format!("{stem}e"), format!("{stem}e 的过去式 / 过去分词")));
                }
            }
            out.push((stem.to_string(), format!("{stem} 的过去式 / 过去分词")));
            let b = stem.as_bytes();
            if b.len() >= 3 && b[b.len() - 1].is_ascii_alphabetic() && b[b.len() - 1] == b[b.len() - 2] {
                let single = stem[..stem.len() - 1].to_string();
                out.push((single.clone(), format!("{single} 的过去式 / 过去分词")));
            }
        }
    }

    if let Some(stem) = w.strip_suffix("ies") {
        if stem.len() >= 2 {
            // studies -> study; movies/cookies/calories -> movie/cookie/calorie.
            let y = format!("{stem}y");
            out.push((y.clone(), format!("{y} 的复数 / 三单")));
            let ie = format!("{stem}ie");
            out.push((ie.clone(), format!("{ie} 的复数 / 三单")));
        } else if stem.len() == 1 {
            // dies / lies / ties -> die / lie / tie (strip only -s).
            let ie = format!("{stem}ie");
            out.push((ie.clone(), format!("{ie} 的复数 / 三单")));
        }
    } else if let Some(stem) = w.strip_suffix("es") {
        if stem.len() >= 2 {
            out.push((format!("{stem}e"), format!("{stem}e 的复数 / 三单")));
            out.push((stem.to_string(), format!("{stem} 的复数 / 三单")));
        }
    } else if let Some(stem) = w.strip_suffix('s') {
        if !w.ends_with("ss") && stem.len() >= 2 {
            out.push((stem.to_string(), format!("{stem} 的复数 / 三单")));
        }
    }

    if let Some(stem) = w.strip_suffix("iest") {
        let y = format!("{stem}y");
        out.push((y.clone(), format!("{y} 的最高级")));
    } else if let Some(stem) = w.strip_suffix("est") {
        if stem.len() >= 2 {
            out.push((format!("{stem}e"), format!("{stem}e 的最高级")));
            out.push((stem.to_string(), format!("{stem} 的最高级")));
            let b = stem.as_bytes();
            if b.len() >= 3 && b[b.len() - 1].is_ascii_alphabetic() && b[b.len() - 1] == b[b.len() - 2] {
                let single = stem[..stem.len() - 1].to_string();
                out.push((single.clone(), format!("{single} 的最高级")));
            }
        }
    }

    if let Some(stem) = w.strip_suffix("ier") {
        let y = format!("{stem}y");
        out.push((y.clone(), format!("{y} 的比较级")));
    } else if let Some(stem) = w.strip_suffix("er") {
        if stem.len() >= 2 {
            out.push((format!("{stem}e"), format!("{stem}e 的比较级")));
            out.push((stem.to_string(), format!("{stem} 的比较级")));
            let b = stem.as_bytes();
            if b.len() >= 3 && b[b.len() - 1].is_ascii_alphabetic() && b[b.len() - 1] == b[b.len() - 2] {
                let single = stem[..stem.len() - 1].to_string();
                out.push((single.clone(), format!("{single} 的比较级")));
            }
        }
    }

    // Dedupe by lemma, keeping the highest-priority (first) occurrence.
    let mut seen = std::collections::HashSet::new();
    out.retain(|(lemma, _)| seen.insert(lemma.clone()));

    out
}

/// How much a derivational rule can be trusted on its own.
/// Weak affixes (er/or/al/ic/ive/ous, in/im/re/dis) occur inside
/// plenty of non-derived words (mother, income), so they need
/// dictionary evidence before a 派生自 label is shown; strong
/// affixes (ness, ly, un-, ...) may label automatically once the
/// root itself is verified in the dictionary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DerivationStrength {
    Weak,
    Strong,
}

/// Generates plausible derivational root candidates (must be verified against Oxford 9 `.idx`).
pub fn derivation_candidates(word: &str) -> Vec<(String, DerivationStrength)> {
    use DerivationStrength::{Strong, Weak};
    let w = word.to_ascii_lowercase();
    let mut cands: Vec<(String, DerivationStrength)> = Vec::new();
    if w.len() < 5 {
        return cands;
    }

    let mut push = |s: String, strength: DerivationStrength| {
        if s.len() >= 3 && s != w && !cands.iter().any(|(c, _)| *c == s) {
            cands.push((s, strength));
        }
    };

    // Prefixes: un-/non- are reliable; dis-/in-/im-/re- are weak.
    for (prefix, strength) in [
        ("un", Strong),
        ("non", Strong),
        ("dis", Weak),
        ("im", Weak),
        ("in", Weak),
        ("re", Weak),
    ] {
        if let Some(rest) = w.strip_prefix(prefix) {
            if rest.len() >= 4 {
                push(rest.to_string(), strength);
            }
        }
    }

    // Suffixes (ordered longest first) with strength tags.
    let rules: &[(&str, &[&str], DerivationStrength)] = &[
        ("ization", &["ize", "ise"], Strong),
        ("isation", &["ise", "ize"], Strong),
        ("ational", &["ate", "ation"], Strong),
        ("ation", &["ate", "e", ""], Strong),
        ("ition", &["ite", ""], Strong),
        ("sion", &["de", "se", "t", "s"], Strong),
        ("tion", &["te", "t", ""], Strong),
        ("ance", &["ate", "ant", "e", ""], Strong),
        ("ence", &["e", "ent", ""], Strong),
        ("ment", &["", "e"], Strong),
        ("ness", &["", "e"], Strong),
        ("ity", &["", "e"], Strong),
        ("ibly", &["ible", ""], Strong),
        ("ably", &["able", ""], Strong),
        ("ily", &["y"], Strong),
        ("ly", &["", "le", "e"], Strong),
        ("ical", &["ic", "y"], Strong),
        ("able", &["", "e"], Strong),
        ("ible", &["", "e"], Strong),
        ("less", &["", "e"], Strong),
        ("ful", &["", "e"], Strong),
        ("ous", &["", "e"], Weak),
        ("ive", &["", "e", "te"], Weak),
        ("al", &["", "e"], Weak),
        ("ic", &["", "e", "y"], Weak),
        ("er", &["", "e"], Weak),
        ("or", &["", "e"], Weak),
    ];

    for &(suffix, replacements, strength) in rules {
        if let Some(stem) = w.strip_suffix(suffix) {
            if stem.len() >= 3 {
                for rep in replacements {
                    push(format!("{stem}{rep}"), strength);
                }
            }
        }
    }

    cands
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lemmas(word: &str) -> Vec<String> {
        inflection_candidates(word)
            .into_iter()
            .map(|(lemma, _)| lemma)
            .collect()
    }

    #[test]
    fn stem_plus_e_before_bare_stem() {
        let hoping = lemmas("hoping");
        assert_eq!(hoping.first().map(String::as_str), Some("hope"));
        assert!(hoping.iter().position(|l| l == "hope") < hoping.iter().position(|l| l == "hop"));

        assert_eq!(lemmas("making").first().map(String::as_str), Some("make"));
        assert_eq!(lemmas("loved").first().map(String::as_str), Some("love"));
        assert_eq!(lemmas("makes").first().map(String::as_str), Some("make"));
        assert_eq!(lemmas("largest").first().map(String::as_str), Some("large"));
        assert_eq!(lemmas("larger").first().map(String::as_str), Some("large"));
    }

    #[test]
    fn ie_and_ng_candidate_ordering() {
        assert_eq!(lemmas("dying").first().map(String::as_str), Some("die"));
        assert_eq!(lemmas("lying").first().map(String::as_str), Some("lie"));
        assert_eq!(lemmas("tying").first().map(String::as_str), Some("tie"));
        assert_eq!(lemmas("singing").first().map(String::as_str), Some("sing"));
        assert!(lemmas("singing").contains(&"singe".to_string()));
        assert_eq!(lemmas("dies").first().map(String::as_str), Some("die"));
        assert_eq!(lemmas("lies").first().map(String::as_str), Some("lie"));
        assert_eq!(lemmas("ties").first().map(String::as_str), Some("tie"));
        assert_eq!(lemmas("died").first().map(String::as_str), Some("die"));
        assert_eq!(lemmas("studied").first().map(String::as_str), Some("study"));
        assert_eq!(lemmas("studies").first().map(String::as_str), Some("study"));
    }

    #[test]
    fn derivation_strength_tags() {
        use DerivationStrength::{Strong, Weak};
        let has = |word: &str, cand: &str, strength: DerivationStrength| {
            derivation_candidates(word)
                .iter()
                .any(|(c, s)| c == cand && *s == strength)
        };
        assert!(has("teacher", "teach", Weak));
        assert!(has("mother", "moth", Weak));
        assert!(has("income", "come", Weak));
        assert!(has("unhappy", "happy", Strong));
        assert!(has("randomness", "random", Strong));
        assert!(has("principally", "principal", Strong));
    }

    #[test]
    fn candidates_are_deduped() {
        for word in ["running", "stopped", "hoping", "studies", "being", "went"] {
            let cands = lemmas(word);
            let mut uniq = cands.clone();
            uniq.sort();
            uniq.dedup();
            assert_eq!(cands.len(), uniq.len(), "duplicates for {word}: {cands:?}");
        }
        // Irregular "run" plus rule-derived "run" collapse to one.
        assert_eq!(lemmas("running").iter().filter(|l| *l == "run").count(), 1);
        assert!(lemmas("stopped").contains(&"stop".to_string()));
    }

    #[test]
    fn review_regression_utf8_and_inflections() {
        // Multi-byte UTF-8 letters with equal trailing bytes must not panic.
        let _ = inflection_candidates("丸ing");
        let _ = inflection_candidates("丸ed");
        let _ = inflection_candidates("aắed");
        let _ = inflection_candidates("aắing");

        assert!(lemmas("movies").contains(&"movie".to_string()));
        assert!(lemmas("cookies").contains(&"cookie".to_string()));
        assert!(lemmas("bigger").contains(&"big".to_string()));
        assert!(lemmas("biggest").contains(&"big".to_string()));
        assert_eq!(classify_inflection("better", "well"), "well 的比较级");
    }
}
