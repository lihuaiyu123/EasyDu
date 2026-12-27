use quick_xml::events::Event;
use quick_xml::Reader;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedEntry {
    pub phonetic: Option<String>,
    pub pos_summary: Option<String>,
    pub lines: Vec<String>,
    /// Extracted from `See main entry at <a href="bword://...">`
    pub main_entry_ref: Option<String>,
    /// Inline HTML after `---->` inside derivative stub entries
    pub main_entry_html: Option<String>,
    /// Words listed under `Phr & Deriv:` (dictionary evidence that
    /// a weak-affix derivative really derives from this entry).
    pub deriv_words: Vec<String>,
}

#[inline]
pub fn is_cjk_char(c: char) -> bool {
    matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF)
}

pub fn has_cjk(s: &str) -> bool {
    s.chars().any(is_cjk_char)
}

/// Returns true only when `entry.lines` contains at least one real Chinese definition line
/// (ignoring bare POS labels like `n.` or `v.`).
pub fn has_chinese_definition(entry: &ParsedEntry) -> bool {
    entry.lines.iter().any(|l| {
        let t = l.trim();
        !t.is_empty() && !is_pos_header(t) && has_cjk(t)
    })
}

fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';').filter(|&semi| semi <= 32) {
            let ent = &after[..semi];
            if let Some(rep) = resolve_ent(ent) {
                out.push_str(&rep);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn resolve_ent(ent: &str) -> Option<String> {
    if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
        let code = u32::from_str_radix(hex, 16).ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    if let Some(dec) = ent.strip_prefix('#') {
        let code = dec.parse::<u32>().ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    let s = match ent {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "mdash" => "—",
        "ndash" => "–",
        "hellip" => "…",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        _ => return None,
    };
    Some(s.to_string())
}

fn extract_bword_ref(tail: &str) -> Option<String> {
    let idx = tail.find("bword://")?;
    let rest = &tail[idx + "bword://".len()..];
    let end = rest
        .find(|c: char| matches!(c, '"' | '\'' | '<' | '>' | ' ' | '#'))
        .unwrap_or(rest.len());
    let target = decode_entities(&rest[..end]).trim().to_string();
    if target.is_empty() {
        None
    } else {
        Some(target)
    }
}

fn split_oxford_main_ref(html: &str) -> (&str, Option<String>, Option<String>) {
    let Some(pos) = html.find("See main entry at") else {
        return (html, None, None);
    };
    let head = &html[..pos];
    let tail = &html[pos..];
    let main_ref = extract_bword_ref(tail);
    let main_html = tail
        .find("----&gt;")
        .map(|i| &tail[i + "----&gt;".len()..])
        .or_else(|| tail.find("---->").map(|i| &tail[i + "---->".len()..]))
        .map(|s| {
            let trimmed = s.trim_start();
            let after_close = trimmed.strip_prefix("</span>").unwrap_or(trimmed);
            after_close.trim().to_string()
        })
        .filter(|s| !s.is_empty());
    (head, main_ref, main_html)
}

fn strip_html_to_lines(html: &str) -> Vec<String> {
    let mut reader = Reader::from_str(html);
    reader.config_mut().trim_text(false);
    reader.config_mut().check_end_names = false;

    let mut lines: Vec<String> = Vec::new();
    let mut buf = String::new();
    let flush = |buf: &mut String, lines: &mut Vec<String>| {
        let collapsed = buf.split_whitespace().collect::<Vec<_>>().join(" ");
        buf.clear();
        if !collapsed.is_empty() {
            lines.push(collapsed);
        }
    };

    let mut elements = 0usize;
    loop {
        let event = reader.read_event();
        if matches!(event, Ok(Event::Start(_)) | Ok(Event::Empty(_))) {
            elements += 1;
            if elements > 200_000 {
                eprintln!("[easydu-dict] entry HTML element count exceeds cap, truncating");
                break;
            }
        }
        match event {
            Ok(Event::Start(ref e)) => {
                let qn = e.name();
                let name = qn.as_ref();
                if name.eq_ignore_ascii_case(b"div")
                    || name.eq_ignore_ascii_case(b"br")
                    || name.eq_ignore_ascii_case(b"p")
                {
                    flush(&mut buf, &mut lines);
                }
            }
            Ok(Event::Empty(ref e)) => {
                let qn = e.name();
                let name = qn.as_ref();
                if name.eq_ignore_ascii_case(b"br") || name.eq_ignore_ascii_case(b"div") {
                    flush(&mut buf, &mut lines);
                }
            }
            Ok(Event::End(ref e)) => {
                let qn = e.name();
                let name = qn.as_ref();
                if name.eq_ignore_ascii_case(b"div") || name.eq_ignore_ascii_case(b"p") {
                    flush(&mut buf, &mut lines);
                }
            }
            Ok(Event::Text(ref e)) => {
                if let Ok(raw) = std::str::from_utf8(e.as_ref()) {
                    buf.push_str(&decode_entities(raw));
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                eprintln!("[easydu-dict] entry HTML parse error: {err}");
                return fallback_strip_tags(html);
            }
            _ => {}
        }
    }
    flush(&mut buf, &mut lines);
    lines
}

fn fallback_strip_tags(html: &str) -> Vec<String> {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let decoded = decode_entities(&out);
    decoded
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect()
}

fn extract_phonetic(text: &str) -> Option<String> {
    let start = text.find('/')?;
    let rest = &text[start + 1..];
    let end = rest.find('/')?;
    let inner = rest[..end].trim();
    if inner.is_empty() || inner.len() > 60 {
        return None;
    }
    if has_cjk(inner) {
        return None;
    }
    Some(format!("/{inner}/"))
}

const MAX_OXFORD_EXAMPLES: usize = 2;

fn extract_oxford_example(line: &str) -> Option<String> {
    let after_diamond = line.trim_start().strip_prefix('◊')?;
    let seg = after_diamond.split('◊').next()?.trim();
    if seg.is_empty() {
        return None;
    }
    let mut split_pos = find_first_cjk_or_fullwidth(seg)?;
    if split_pos > 0 {
        if let Some(prev) = seg[..split_pos].chars().last() {
            if matches!(prev, '(' | '（') {
                split_pos -= prev.len_utf8();
            }
        }
    }
    let en = seg[..split_pos].trim().trim_end_matches(['.', ';', ',']);
    let zh = seg[split_pos..].trim();
    if zh.is_empty() {
        return None;
    }
    if !en.is_empty() {
        Some(format!("例：{en} — {zh}"))
    } else {
        Some(format!("例：{zh}"))
    }
}

fn extract_chinese_part(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.starts_with('◊') {
        return None;
    }

    let (prefix, body) = split_sense_prefix(trimmed);

    if is_pos_header(body) {
        return Some(clean_pos_header(body));
    }

    // Handle `1. a. remove ... 脱去`
    let (sub_prefix, sub_body) = split_sense_prefix(body);
    let (full_prefix, target_body) = if !prefix.is_empty() && !sub_prefix.is_empty() {
        (format!("{prefix} {sub_prefix}"), sub_body)
    } else {
        (prefix.to_string(), body)
    };

    // Scan parentheticals appearing before the first CJK/fullwidth character so
    // leading English POS markers like `intr. ` or `tr. ` do not hide usage notes
    // such as `(foll. by 后跟 in)`, and pure-English parens do not leak through.
    let mut after_tag = target_body;
    let mut tag_prefix = String::new();
    loop {
        let paren = after_tag
            .find('(')
            .map(|i| (i, '('.len_utf8()))
            .into_iter()
            .chain(after_tag.find('（').map(|i| (i, '（'.len_utf8())))
            .min_by_key(|(i, _)| *i);
        let Some((paren_idx, open_len)) = paren else {
            break;
        };
        if find_first_cjk_or_fullwidth(&after_tag[..paren_idx]).is_some() {
            break;
        }
        let open = &after_tag[paren_idx + open_len..];
        let close = open
            .find(')')
            .map(|i| (i, ')'.len_utf8()))
            .into_iter()
            .chain(open.find('）').map(|i| (i, '）'.len_utf8())))
            .min_by_key(|(i, _)| *i);
        let Some((close_idx, close_len)) = close else {
            break;
        };
        let inner = &open[..close_idx];
        let rest = open[close_idx + close_len..].trim_start();
        if !rest.is_empty() && find_first_cjk_or_fullwidth(rest).is_some() {
            if let Some(note) = clean_usage_note(inner) {
                tag_prefix.push_str(&note);
                after_tag = rest;
                continue;
            }
            if !has_cjk(inner) {
                after_tag = rest;
                continue;
            }
        }
        break;
    }

    if let Some(mut pos) = find_first_cjk_or_fullwidth(after_tag) {
        // Keep a matching opening parenthesis immediately before the first CJK character
        if pos > 0 {
            let prev = after_tag[..pos].chars().last();
            if matches!(prev, Some('(' | '（')) {
                pos -= prev.unwrap().len_utf8();
            }
        }
        let zh = after_tag[pos..].trim();
        if !zh.is_empty() {
            return if full_prefix.is_empty() {
                Some(format!("{tag_prefix}{zh}"))
            } else {
                Some(format!("{full_prefix} {tag_prefix}{zh}"))
            };
        }
    }
    None
}

fn find_first_cjk_or_fullwidth(s: &str) -> Option<usize> {
    for (idx, ch) in s.char_indices() {
        if is_cjk_char(ch) || matches!(ch, '（' | '［' | '【' | '「') {
            return Some(idx);
        }
        if ch == '“' {
            let rest = &s[idx + ch.len_utf8()..];
            let next_is_zh = rest
                .chars()
                .take(4)
                .any(|c| is_cjk_char(c) && !rest.chars().take_while(|&x| x != c).any(|x| x.is_ascii_alphabetic()));
            if next_is_zh {
                return Some(idx);
            }
        }
    }
    None
}

fn split_sense_prefix(s: &str) -> (&str, &str) {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i > 0 && i < bytes.len() && bytes[i] == b'.' {
        return (&s[..=i], s[i + 1..].trim_start());
    }
    // Match sub-sense letters `a. `..`h. ` (never confuse with POS headers `n.` / `v.`)
    if bytes.len() > 2
        && (b'a'..=b'h').contains(&bytes[0])
        && bytes[1] == b'.'
        && bytes[2] == b' '
    {
        return (&s[..2], s[2..].trim_start());
    }
    ("", s)
}

pub fn is_pos_header(s: &str) -> bool {
    let t = s.trim();
    if t.chars().count() >= 56 {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    let starts_pos = [
        "n.", "v.", "adj.", "adv.", "prep.", "conj.", "pron.", "int.", "det.", "aux.",
    ]
    .iter()
    .any(|p| lower == *p || lower.strip_prefix(p).is_some_and(|rest| rest.starts_with(' ')));
    if !starts_pos {
        return false;
    }
    // Strip parenthetical usage notes like `(often foll. by 常后跟 as)` or `(-fies, -fied)`.
    // If any CJK or long English definition remains outside parentheses, it is a definition line,
    // NOT a pure POS header!
    let mut outside = String::new();
    let mut depth = 0i32;
    for ch in t.chars() {
        match ch {
            '(' | '（' => depth += 1,
            ')' | '）' => depth = (depth - 1).max(0),
            _ if depth == 0 => outside.push(ch),
            _ => {}
        }
    }
    if has_cjk(&outside) {
        return false;
    }
    let words: Vec<&str> = outside.split_whitespace().collect();
    words.len() <= 3
        && words.iter().all(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "n." | "v." | "adj." | "adv." | "prep." | "conj." | "pron." | "int."
                    | "det." | "aux." | "tr." | "intr." | "pl." | "sing." | "usu." | "&" | "and"
            )
        })
}

fn clean_usage_note(inner: &str) -> Option<String> {
    let t = inner.trim();
    let is_note = t.contains("常后跟")
        || t.contains("后跟")
        || t.contains("foll. by")
        || t.contains("通常作")
        || t.contains("usu.")
        || t.contains("用复数")
        || t.contains("in pl.")
        || t.contains("尤指")
        || t.contains("esp.")
        || t.contains("亦作")
        || t.contains("also")
        || (t.contains('与') && t.contains("连用"))
        || t.contains("否定")
        || t.contains("常用于");
    if !is_note {
        return None;
    }
    if t.contains("用复数") {
        return Some("[复数] ".to_string());
    }
    if t.contains("通常作") && t.contains("attrib.") {
        return Some("[定语] ".to_string());
    }
    let cleaned = t
        .replace("often foll. by ", "")
        .replace("foll. by ", "")
        .replace("usu. ", "")
        .replace("esp. ", "")
        .replace("also ", "")
        .replace("in pl. ", "")
        .replace("often ", "")
        .replace("常后跟", "常搭配")
        .replace("后跟", "搭配");
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if !collapsed.is_empty() && has_cjk(&collapsed) {
        Some(format!("({collapsed}) "))
    } else {
        None
    }
}

fn clean_pos_header(s: &str) -> String {
    s.replace("often foll. by 常后跟 ", "常搭配 ")
        .replace("foll. by 常后跟 ", "常搭配 ")
        .replace("foll. by 后跟 ", "搭配 ")
        .replace("often foll. by ", "")
        .replace("foll. by ", "")
        .replace("常后跟", "常搭配")
        .replace("后跟", "搭配")
        .replace("(usu. 通常作 attrib.)", "(通常作定语)")
        .replace("(in pl. 用复数)", "(用复数)")
        .replace("(also 亦作 ", "(亦作 ")
        .trim()
        .to_string()
}

pub fn parse_oxford_html(html: &str, headword: &str) -> ParsedEntry {
    let (head_html, main_entry_ref, main_entry_html) = split_oxford_main_ref(html);
    let raw_lines = strip_html_to_lines(head_html);
    let mut phonetic: Option<String> = None;
    let mut pos_summary: Option<String> = None;
    let mut out_lines: Vec<String> = Vec::new();
    let mut example_count: usize = 0;
    let mut deriv_words: Vec<String> = Vec::new();
    let mut in_deriv = false;
    let head_lower = headword.to_ascii_lowercase();

    for raw in raw_lines {
        if raw.starts_with("Phr & Deriv:") || raw.starts_with("Phr &amp; Deriv:") {
            in_deriv = true;
            let tail = raw
                .split_once(':')
                .map(|(_, t)| t)
                .unwrap_or("")
                .to_string();
            collect_deriv_words(&tail, &mut deriv_words);
            continue;
        }
        if in_deriv {
            collect_deriv_words(&raw, &mut deriv_words);
            continue;
        }
        if raw.eq_ignore_ascii_case(&head_lower) {
            continue;
        }
        if phonetic.is_none() && out_lines.is_empty() && split_sense_prefix(&raw).0.is_empty() {
            if let Some(p) = extract_phonetic(&raw) {
                phonetic = Some(p);
                if let Some(slash_end) = raw.rfind('/') {
                    let after = raw[slash_end + 1..].trim();
                    if !after.is_empty() && !has_cjk(after) && after.len() <= 24 {
                        pos_summary = Some(after.to_string());
                    }
                }
                continue;
            }
        }
        if raw.trim_start().starts_with('◊') {
            if example_count < MAX_OXFORD_EXAMPLES {
                if let Some(ex) = extract_oxford_example(&raw) {
                    if out_lines.last().map(|l| l.as_str()) != Some(ex.as_str()) {
                        out_lines.push(ex);
                        example_count += 1;
                    }
                }
            }
            continue;
        }
        if let Some(clean) = extract_chinese_part(&raw) {
            if pos_summary.is_none() && is_pos_header(&clean) {
                pos_summary = Some(clean.split_whitespace().next().unwrap_or("").to_string());
            }
            if out_lines.last().map(|l| l.as_str()) != Some(clean.as_str()) {
                out_lines.push(clean);
            }
        }
    }

    ParsedEntry {
        phonetic,
        pos_summary,
        lines: out_lines,
        main_entry_ref,
        main_entry_html,
        deriv_words,
    }
}

fn collect_deriv_words(text: &str, out: &mut Vec<String>) {
    for tok in text.split(|c: char| !(c.is_ascii_alphabetic() || c == '-' || c == '\'')) {
        let tok = tok.trim_matches(|c| c == '-' || c == '\'');
        if tok.len() >= 2
            && out.len() < 32
            && !out.iter().any(|w| w.eq_ignore_ascii_case(tok))
        {
            out.push(tok.to_string());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EcdictSection {
    Chinese,
    Ignored,
}

fn split_ecdict_header(line: &str) -> Option<(&str, &str, bool)> {
    let fw = line.find('：').map(|i| (i, '：'.len_utf8(), true));
    let ascii = line.find(':').map(|i| (i, ':'.len_utf8(), false));
    let (idx, sep_len, is_fullwidth) = match (fw, ascii) {
        (Some(a), Some(b)) => {
            if a.0 <= b.0 {
                a
            } else {
                b
            }
        }
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    let key = line[..idx].trim();
    let val = line[idx + sep_len..].trim();
    if key.is_empty() {
        return None;
    }
    Some((key, val, is_fullwidth))
}

fn is_ecdict_ignored_header(key: &str, is_fullwidth: bool) -> bool {
    const KNOWN_IGNORED: &[&str] = &[
        "词性分布",
        "柯林斯星级",
        "词汇标签",
        "BNC 词频",
        "BNC词频",
        "当代语料库词频",
        "词形变化",
        "牛津三千核心词汇",
        "牛津核心词",
        "详细释义",
        "参考",
    ];
    if KNOWN_IGNORED.contains(&key) {
        return true;
    }
    // Fallback for any other fullwidth metadata header (<= 12 CJK/ASCII letters/spaces)
    is_fullwidth
        && key.chars().count() <= 12
        && key
            .chars()
            .all(|c| is_cjk_char(c) || c.is_ascii_alphabetic() || c == ' ')
}

fn format_ecdict_phonetic(raw: &str) -> Option<String> {
    let v = raw.trim();
    if v.is_empty() {
        return None;
    }
    if v.starts_with('/') && v.ends_with('/') && v.len() >= 2 {
        return Some(v.to_string());
    }
    if let Some(inner) = v.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let inner = inner.trim();
        return if inner.is_empty() {
            None
        } else {
            Some(format!("/{inner}/"))
        };
    }
    Some(format!("/{v}/"))
}

fn try_extract_pos_summary(pos_summary: &mut Option<String>, text: &str) {
    if pos_summary.is_some() {
        return;
    }
    if let Some(dot) = text.find('.') {
        if dot > 0 && dot <= 6 && text[..dot].chars().all(|c| c.is_ascii_alphabetic()) {
            *pos_summary = Some(text[..=dot].to_string());
        }
    }
}

pub fn parse_ecdict_plain(body: &str) -> ParsedEntry {
    let mut phonetic: Option<String> = None;
    let mut pos_summary: Option<String> = None;
    let mut zh_lines: Vec<String> = Vec::new();
    let mut section: Option<EcdictSection> = None;

    for line in body.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }

        if let Some((key, val, is_fullwidth)) = split_ecdict_header(t) {
            match key {
                "音标" => {
                    if phonetic.is_none() {
                        phonetic = format_ecdict_phonetic(val);
                    }
                    section = Some(EcdictSection::Ignored);
                    continue;
                }
                "中文释义" => {
                    section = Some(EcdictSection::Chinese);
                    if !val.is_empty() {
                        try_extract_pos_summary(&mut pos_summary, val);
                        zh_lines.push(val.to_string());
                    }
                    continue;
                }
                "英文释义" => {
                    section = Some(EcdictSection::Ignored);
                    continue;
                }
                _ if is_ecdict_ignored_header(key, is_fullwidth) => {
                    section = Some(EcdictSection::Ignored);
                    continue;
                }
                _ => {}
            }
        }

        match section {
            Some(EcdictSection::Chinese) => {
                try_extract_pos_summary(&mut pos_summary, t);
                zh_lines.push(t.to_string());
            }
            Some(EcdictSection::Ignored) => {}
            None => {
                if phonetic.is_none() && (t.starts_with('/') || t.starts_with('[')) {
                    if let Some(p) = extract_phonetic(t) {
                        phonetic = Some(p);
                        continue;
                    }
                }
                if has_cjk(t) {
                    try_extract_pos_summary(&mut pos_summary, t);
                    zh_lines.push(t.to_string());
                }
            }
        }
    }

    ParsedEntry {
        phonetic,
        pos_summary,
        lines: zh_lines,
        main_entry_ref: None,
        main_entry_html: None,
        deriv_words: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_real_oxford_tolerance_sample() {
        let raw = r#"<span> <span><b>tolerance</b></span></span><span> /ˈtɒl(ə)r(ə)ns/</span><div><span><i><b>n.</b></i> <span><div><b>1.</b> <span>a willingness or ability to tolerate; forbearance 忍受；容忍；宽容</span></div><div><b>2.</b> <span>the capacity to tolerate something, esp. a drug, transplant, antigen, environmental condition, etc., without adverse reaction <span>忍耐力；耐受性（尤指对药品、移植、抗原、环境条件等不会产生负面反应的耐性)</span></span></div><div><b>3.</b> <span>an allowable variation in any measurable property （指定量的）允许变量</span></div><div><b>4.</b> <span>diminution in response to a drug after continued use （指连续服药后的）药减量</span></div></span></span></div>"#;
        let parsed = parse_oxford_html(raw, "tolerance");
        assert_eq!(parsed.phonetic.as_deref(), Some("/ˈtɒl(ə)r(ə)ns/"));
        assert!(has_chinese_definition(&parsed));
        assert!(parsed.lines.iter().any(|l| l == "n."));
        assert!(parsed.lines.iter().any(|l| l == "1. 忍受；容忍；宽容"));
        assert!(!parsed.lines.iter().any(|l| l.contains("willingness")));
    }

    #[test]
    fn detects_oxford_derivative_stub_gratification() {
        let raw = r#"<div><span><b>gratification</b></span> <span> <i>/-fiˈkeiʃ(ə)n/ <b>n.</b></i> </span></div> <span>See main entry at <a href="bword://gratify">gratify</a></span><br/><span>----> </span><span> <span><b>gratify</b></span></span><span> /ˈɡrætifai/</span><div><span><i><b>v. tr.</b> (<b>-fies</b>, <b>-fied</b>)</i> <span><div><b>1.</b> <span><b>a.</b> <span>please, delight 使高兴；使喜悦</span></span><span><br/><b>b.</b> <span>please by compliance; assent to the wish of 使满意；满足…愿望</span></span></div><div><b>2.</b> <span>indulge in or yield to (a feeling or desire) <span>(对感情、要求）纵容；屈从</span></span></div></span></span></div><div><b>Phr &amp; Deriv:</b><div><span><b>gratification</b></span></div></div>"#;
        let parsed = parse_oxford_html(raw, "gratification");
        assert_eq!(parsed.phonetic.as_deref(), Some("/-fiˈkeiʃ(ə)n/"));
        assert!(!has_chinese_definition(&parsed));
        assert_eq!(parsed.main_entry_ref.as_deref(), Some("gratify"));
        let main_html = parsed.main_entry_html.as_deref().expect("inline main html");
        let main = parse_oxford_html(main_html, "gratify");
        assert!(has_chinese_definition(&main));
        assert!(main.lines.iter().any(|l| l.contains("使高兴；使喜悦")));
        assert!(main.lines.iter().any(|l| l.contains("纵容；屈从")));
    }

    #[test]
    fn cleans_real_ecdict_original_metadata() {
        let raw_gratification = "\
音标：.grætifi'keiʃәn
中文释义：n. 令人满足的事(或物), 满足, 喜悦
[医] 愿望满足, 满意
英文释义：n. state of being gratified or satisfied
n. the act or an instance of satisfying
词性分布：n:100
词汇标签：gre
BNC 词频：14594
当代语料库词频：12309
词形变化：s:gratifications";

        let g = parse_ecdict_plain(raw_gratification);
        assert_eq!(g.phonetic.as_deref(), Some("/.grætifi'keiʃәn/"));
        assert_eq!(g.pos_summary.as_deref(), Some("n."));
        assert!(has_chinese_definition(&g));
        assert!(g.lines.iter().any(|l| l == "n. 令人满足的事(或物), 满足, 喜悦"));
        assert!(g.lines.iter().any(|l| l == "[医] 愿望满足, 满意"));
        for bad in [
            "音标：",
            "中文释义：",
            "英文释义",
            "state of being gratified",
            "the act or an instance",
            "词性分布",
            "柯林斯星级",
            "词汇标签",
            "BNC",
            "当代语料库词频",
            "词形变化",
        ] {
            assert!(!g.lines.iter().any(|l| l.contains(bad)), "unexpected field leaked: {bad}");
        }

        let raw_tolerance = "\
音标：'tɒlәrәns
中文释义：n. 宽容, 忍受, 容忍, 容许量, 公差
[计] 允许误差
英文释义：n. the power or capacity of an organism to tolerate unfavorable environmental conditions
n. the act of tolerating something
n. willingness to recognize and respect the beliefs or practices of others
词性分布：n:100
柯林斯星级：2
词汇标签：cet4 cet6 ky toefl ielts gre
BNC 词频：6381
当代语料库词频：4670
词形变化：s:tolerances";

        let t = parse_ecdict_plain(raw_tolerance);
        assert_eq!(t.phonetic.as_deref(), Some("/'tɒlәrәns/"));
        assert!(has_chinese_definition(&t));
        assert!(t.lines.iter().any(|l| l.contains("宽容, 忍受")));
        assert!(t.lines.iter().any(|l| l == "[计] 允许误差"));
        for bad in [
            "音标：",
            "中文释义：",
            "英文释义",
            "willingness to recognize",
            "词性分布",
            "柯林斯星级",
            "词汇标签",
            "BNC",
            "当代语料库词频",
            "词形变化",
        ] {
            assert!(!t.lines.iter().any(|l| l.contains(bad)), "unexpected field leaked: {bad}");
        }
    }

    #[test]
    fn cleans_oxford_collocation_tags_without_leaking_english() {
        assert_eq!(
            extract_chinese_part("1. (often foll. by 常后跟 to) give attention to; deal with 注意；处理"),
            Some("1. (常搭配 to) 注意；处理".to_string())
        );
        assert_eq!(
            extract_chinese_part("2. (foll. by 后跟 of) capable of doing something 能做某事的"),
            Some("2. (搭配 of) 能做某事的".to_string())
        );
        assert_eq!(
            extract_chinese_part("3. (esp. 尤指 in negative) tolerate 容忍"),
            Some("3. (尤指 in negative) 容忍".to_string())
        );
        assert_eq!(
            extract_chinese_part("v. tr. (often foll. by 常后跟 as)"),
            Some("v. tr. (常搭配 as)".to_string())
        );
        assert_eq!(
            extract_chinese_part("3. （指定量的）允许变量"),
            Some("3. （指定量的）允许变量".to_string())
        );
        assert_eq!(
            extract_chinese_part("2. indulge in or yield to (a feeling or desire) (对感情、要求）纵容；屈从"),
            Some("2. (对感情、要求）纵容；屈从".to_string())
        );
        assert_eq!(
            extract_chinese_part("8. intr. (foll. by 后跟 in) live or be socially active in (a specified place or group etc.) 社交；（在一定场所及社团等内）进行社交圈内活动"),
            Some("8. (搭配 in) 社交；（在一定场所及社团等内）进行社交圈内活动".to_string())
        );
        assert_eq!(
            extract_chinese_part("10. tr. (foll. by 后跟 in) stimulate (laughter, anger, etc., in a person) 引起（某人笑声、愤怒等）"),
            Some("10. (搭配 in) 引起（某人笑声、愤怒等）".to_string())
        );
        assert_eq!(
            extract_chinese_part("11. tr. (foll. by 后跟 to, or to + infin.) prompt or incline (a person to a feeling or action) 打动（某人情感）；驱使（某人作某事）"),
            Some("11. (搭配 to, or to + infin.) 打动（某人情感）；驱使（某人作某事）".to_string())
        );
    }

    #[test]
    fn keeps_at_most_two_bilingual_oxford_examples() {
        let raw = r#"<span><b>move</b></span><span> /muːv/</span><div><i><b>v.</b></i><div><b>1.</b> <span>社交</span></div><div>◊ move in high society 在上层社交圈内活动</div><div>◊ move house 搬家</div><div>◊ move the chair 移动椅子</div><div>◊ move forward 向前移动</div></div>"#;
        let parsed = parse_oxford_html(raw, "move");
        let examples: Vec<&str> = parsed
            .lines
            .iter()
            .filter(|l| l.starts_with("例："))
            .map(String::as_str)
            .collect();
        assert_eq!(
            examples,
            vec![
                "例：move in high society — 在上层社交圈内活动",
                "例：move house — 搬家"
            ]
        );
    }
}
