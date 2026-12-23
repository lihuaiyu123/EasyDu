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
        ("struck", "strike", "过去式 / 过去分词"),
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
        if irr_l.starts_with(&l) || l.starts_with(irr_l) {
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
            out.push((stem.to_string(), format!("{stem} 的现在分词")));
            out.push((format!("{stem}e"), format!("{stem}e 的现在分词")));
            let b = stem.as_bytes();
            if b.len() >= 3 && b[b.len() - 1] == b[b.len() - 2] {
                let single = stem[..stem.len() - 1].to_string();
                out.push((single.clone(), format!("{single} 的现在分词")));
            }
            if let Some(y_stem) = stem.strip_suffix("y") {
                if !y_stem.is_empty() {
                    let ie = format!("{y_stem}ie");
                    out.push((ie.clone(), format!("{ie} 的现在分词")));
                }
            }
        }
    }

    if let Some(stem) = w.strip_suffix("ed") {
        if stem.len() >= 2 {
            if let Some(i_stem) = stem.strip_suffix('i') {
                let y = format!("{i_stem}y");
                out.push((y.clone(), format!("{y} 的过去式 / 过去分词")));
            }
            out.push((stem.to_string(), format!("{stem} 的过去式 / 过去分词")));
            out.push((format!("{stem}e"), format!("{stem}e 的过去式 / 过去分词")));
            let b = stem.as_bytes();
            if b.len() >= 3 && b[b.len() - 1] == b[b.len() - 2] {
                let single = stem[..stem.len() - 1].to_string();
                out.push((single.clone(), format!("{single} 的过去式 / 过去分词")));
            }
        }
    }

    if let Some(stem) = w.strip_suffix("ies") {
        if stem.len() >= 2 {
            let y = format!("{stem}y");
            out.push((y.clone(), format!("{y} 的复数 / 三单")));
        }
    } else if let Some(stem) = w.strip_suffix("es") {
        if stem.len() >= 2 {
            out.push((stem.to_string(), format!("{stem} 的复数 / 三单")));
            out.push((format!("{stem}e"), format!("{stem}e 的复数 / 三单")));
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
            out.push((stem.to_string(), format!("{stem} 的最高级")));
            out.push((format!("{stem}e"), format!("{stem}e 的最高级")));
        }
    }

    if let Some(stem) = w.strip_suffix("ier") {
        let y = format!("{stem}y");
        out.push((y.clone(), format!("{y} 的比较级")));
    } else if let Some(stem) = w.strip_suffix("er") {
        if stem.len() >= 2 {
            out.push((stem.to_string(), format!("{stem} 的比较级")));
            out.push((format!("{stem}e"), format!("{stem}e 的比较级")));
        }
    }

    out
}

/// Generates plausible derivational root candidates (must be verified against Oxford 9 `.idx`).
pub fn derivation_candidates(word: &str) -> Vec<String> {
    let w = word.to_ascii_lowercase();
    let mut cands = Vec::new();
    if w.len() < 5 {
        return cands;
    }

    let mut push = |s: String| {
        if s.len() >= 3 && s != w && !cands.contains(&s) {
            cands.push(s);
        }
    };

    // Prefixes
    for prefix in ["un", "dis", "non", "im", "in", "re"] {
        if let Some(rest) = w.strip_prefix(prefix) {
            if rest.len() >= 4 {
                push(rest.to_string());
            }
        }
    }

    // Suffixes (ordered longest first)
    let rules: &[(&str, &[&str])] = &[
        ("ization", &["ize", "ise"]),
        ("isation", &["ise", "ize"]),
        ("ational", &["ate", "ation"]),
        ("ation", &["ate", "e", ""]),
        ("ition", &["ite", ""]),
        ("sion", &["de", "se", "t", "s"]),
        ("tion", &["te", "t", ""]),
        ("ance", &["ate", "ant", "e", ""]),
        ("ence", &["e", "ent", ""]),
        ("ment", &["", "e"]),
        ("ness", &["", "e"]),
        ("ity", &["", "e"]),
        ("ibly", &["ible", ""]),
        ("ably", &["able", ""]),
        ("ily", &["y"]),
        ("ly", &["", "le", "e"]),
        ("ical", &["ic", "y"]),
        ("able", &["", "e"]),
        ("ible", &["", "e"]),
        ("less", &["", "e"]),
        ("ful", &["", "e"]),
        ("ous", &["", "e"]),
        ("ive", &["", "e", "te"]),
        ("al", &["", "e"]),
        ("ic", &["", "e", "y"]),
        ("er", &["", "e"]),
        ("or", &["", "e"]),
    ];

    for &(suffix, replacements) in rules {
        if let Some(stem) = w.strip_suffix(suffix) {
            if stem.len() >= 3 {
                for rep in replacements {
                    push(format!("{stem}{rep}"));
                }
            }
        }
    }

    cands
}
