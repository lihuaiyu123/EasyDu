use crate::display::canvas::{wrap_paragraph_lines, FontSet};
use crate::epub::Paragraph;
use crate::state::LayoutSettings;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedImage {
    pub path: String,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone)]
pub struct RenderedLine {
    pub y: i32,
    pub text: String,
    pub font_size: f32,
    pub line_height: i32,
    pub para_idx: usize,
    /// Byte offset of this line's text inside its paragraph, so a
    /// tapped word can be located exactly (repeated words!).
    pub para_byte_start: usize,
    pub is_heading: bool,
    pub heading_level: u8,
    pub is_last_in_para: bool,
    pub image: Option<RenderedImage>,
}

#[derive(Debug, Clone)]
pub struct Page {
    pub lines: Vec<RenderedLine>,
    pub first_para_idx: usize,
}

#[derive(Debug, Clone)]
pub struct WordHit {
    pub word: String,
    pub line_y: i32,
    pub line_height: i32,
    pub x0: i32,
    pub x1: i32,
    pub sentence: String,
    pub context_before: String,
    pub context_after: String,
    pub excerpt_before: String,
    pub excerpt_after: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub page_idx: usize,
    pub line_idx: usize,
    pub word_idx: usize,
}

#[derive(Debug, Clone)]
pub struct WordBox {
    pub word_idx: usize,
    pub byte_start: usize,
    pub byte_end: usize,
    pub x0: i32,
    pub x1: i32,
}

#[derive(Debug, Clone)]
pub struct VisibleLine {
    pub page_idx: usize,
    pub line_idx: usize,
    pub line: RenderedLine,
}

#[allow(dead_code)]
pub fn paginate_chapter(
    paragraphs: &[Paragraph],
    body_top: i32,
    body_height: i32,
    body_width: i32,
    settings: &LayoutSettings,
    fonts: &FontSet,
) -> Vec<Page> {
    paginate_chapter_with_styled_measure(
        paragraphs,
        body_top,
        body_height,
        body_width,
        settings,
        |s, sz, bold| fonts.measure_text_styled(s, sz, bold),
    )
}

#[allow(dead_code)]
pub fn paginate_chapter_with_measure<F>(
    paragraphs: &[Paragraph],
    body_top: i32,
    body_height: i32,
    body_width: i32,
    settings: &LayoutSettings,
    measure: F,
) -> Vec<Page>
where
    F: Fn(&str, f32) -> f32,
{
    paginate_chapter_with_styled_measure(
        paragraphs,
        body_top,
        body_height,
        body_width,
        settings,
        |s, sz, _bold| measure(s, sz),
    )
}

pub fn paginate_chapter_with_images<G>(
    paragraphs: &[Paragraph],
    body_top: i32,
    body_height: i32,
    body_width: i32,
    settings: &LayoutSettings,
    fonts: &FontSet,
    image_size: G,
) -> Vec<Page>
where
    G: Fn(&str) -> Option<(i32, i32)>,
{
    paginate_chapter_inner(
        paragraphs,
        body_top,
        body_height,
        body_width,
        settings,
        |s, sz, bold| fonts.measure_text_styled(s, sz, bold),
        image_size,
    )
}

pub fn paginate_chapter_with_styled_measure<F>(
    paragraphs: &[Paragraph],
    body_top: i32,
    body_height: i32,
    body_width: i32,
    settings: &LayoutSettings,
    measure: F,
) -> Vec<Page>
where
    F: Fn(&str, f32, bool) -> f32,
{
    paginate_chapter_inner(
        paragraphs,
        body_top,
        body_height,
        body_width,
        settings,
        measure,
        |_| None,
    )
}

pub fn paginate_chapter_with_measure_and_images<F, G>(
    paragraphs: &[Paragraph],
    body_top: i32,
    body_height: i32,
    body_width: i32,
    settings: &LayoutSettings,
    measure: F,
    image_size: G,
) -> Vec<Page>
where
    F: Fn(&str, f32) -> f32,
    G: Fn(&str) -> Option<(i32, i32)>,
{
    paginate_chapter_inner(
        paragraphs,
        body_top,
        body_height,
        body_width,
        settings,
        |s, sz, _bold| measure(s, sz),
        image_size,
    )
}

fn paginate_chapter_inner<F, G>(
    paragraphs: &[Paragraph],
    body_top: i32,
    body_height: i32,
    body_width: i32,
    settings: &LayoutSettings,
    measure: F,
    image_size: G,
) -> Vec<Page>
where
    F: Fn(&str, f32, bool) -> f32,
    G: Fn(&str) -> Option<(i32, i32)>,
{
    let body_size = settings.font_size;
    let h1_size = (body_size * 1.42).round().min(72.0);
    let h2_size = (body_size * 1.20).round().min(62.0);
    let line_step = (body_size * settings.line_height).round().max(body_size) as i32;
    let heading_lh = settings.line_height.min(1.45);
    let h1_step = (h1_size * heading_lh).round().max(h1_size) as i32;
    let h2_step = (h2_size * heading_lh).round().max(h2_size) as i32;
    let para_gap = (body_size * 0.45).round() as i32;
    let h1_pre_gap = (body_size * 0.95).round() as i32;
    let h1_post_gap = (body_size * 0.65).round() as i32;
    let h2_pre_gap = (body_size * 0.70).round() as i32;
    let h2_post_gap = (body_size * 0.50).round() as i32;
    let max_y = body_top + body_height.max(h1_step);
    let max_w = body_width.max(100) as f32;

    let mut pages: Vec<Page> = Vec::new();
    let mut cur_lines: Vec<RenderedLine> = Vec::new();
    let mut cur_first_para: usize = 0;
    let mut cursor_y = body_top;

    for (para_idx, para) in paragraphs.iter().enumerate() {
        if let Some(ref img_path) = para.image_path {
            if let Some((img_w, img_h)) = image_size(img_path) {
                if img_w > 0 && img_h > 0 {
                    if !cur_lines.is_empty() && cursor_y + img_h > max_y {
                        pages.push(Page {
                            lines: std::mem::take(&mut cur_lines),
                            first_para_idx: cur_first_para,
                        });
                        cursor_y = body_top;
                    }
                    if cur_lines.is_empty() {
                        cur_first_para = para_idx;
                    }
                    cur_lines.push(RenderedLine {
                        y: cursor_y,
                        text: String::new(),
                        font_size: body_size,
                        line_height: img_h,
                        para_idx,
                        para_byte_start: 0,
                        is_heading: false,
                        heading_level: 0,
                        is_last_in_para: true,
                        image: Some(RenderedImage {
                            path: img_path.clone(),
                            width: img_w,
                            height: img_h,
                        }),
                    });
                    cursor_y += img_h + para_gap;
                }
            }
            continue;
        }
        let level = if para.heading_level > 0 {
            para.heading_level
        } else if para.is_heading {
            1
        } else {
            0
        };
        let is_bold = level > 0;
        let (size, step, pre_gap, post_gap) = match level {
            1 => (h1_size, h1_step, h1_pre_gap, h1_post_gap),
            2.. => (h2_size, h2_step, h2_pre_gap, h2_post_gap),
            0 => (body_size, line_step, 0, para_gap),
        };

        if level > 0 && !cur_lines.is_empty() {
            if cursor_y + pre_gap + step * 2 > max_y {
                pages.push(Page {
                    lines: std::mem::take(&mut cur_lines),
                    first_para_idx: cur_first_para,
                });
                cursor_y = body_top;
            } else {
                cursor_y += pre_gap;
            }
        }

        let lines = wrap_paragraph_lines(|s| measure(s, size, is_bold), &para.text, max_w);
        let line_count = lines.len();
        // Lines partition the paragraph in order; locate each one
        // sequentially to record its paragraph byte offset.
        let mut search_from = 0usize;
        let line_offsets: Vec<usize> = lines
            .iter()
            .map(|line| {
                if let Some(rel) = para.text.get(search_from..).and_then(|s| s.find(line.as_str())) {
                    let off = search_from + rel;
                    search_from = off + line.len();
                    off
                } else {
                    search_from
                }
            })
            .collect();
        for (idx, line) in lines.into_iter().enumerate() {
            if !cur_lines.is_empty() && cursor_y + size.round() as i32 > max_y {
                pages.push(Page {
                    lines: std::mem::take(&mut cur_lines),
                    first_para_idx: cur_first_para,
                });
                cursor_y = body_top;
            }
            if cur_lines.is_empty() {
                cur_first_para = para_idx;
            }
            cur_lines.push(RenderedLine {
                y: cursor_y,
                text: line,
                font_size: size,
                line_height: step,
                para_idx,
                para_byte_start: line_offsets[idx],
                is_heading: is_bold,
                heading_level: level,
                is_last_in_para: idx + 1 == line_count,
                image: None,
            });
            cursor_y += step;
        }
        cursor_y += post_gap;
    }

    if !cur_lines.is_empty() {
        pages.push(Page {
            lines: cur_lines,
            first_para_idx: cur_first_para,
        });
    }

    if pages.is_empty() {
        pages.push(Page {
            lines: Vec::new(),
            first_para_idx: 0,
        });
    }

    pages
}

pub fn page_for_para(pages: &[Page], para_idx: usize) -> usize {
    if let Some(idx) = pages
        .iter()
        .position(|p| p.lines.iter().any(|l| l.para_idx == para_idx))
    {
        return idx;
    }
    let mut best = 0;
    for (idx, page) in pages.iter().enumerate() {
        if page.first_para_idx < para_idx {
            best = idx;
        } else {
            break;
        }
    }
    best
}

pub fn page_for_para_offset(
    pages: &[Page],
    para_idx: usize,
    para_byte_offset: usize,
) -> usize {
    if para_byte_offset == 0 {
        return page_for_para(pages, para_idx);
    }
    let mut best: Option<usize> = None;
    for (idx, page) in pages.iter().enumerate() {
        for line in &page.lines {
            if line.para_idx == para_idx && line.para_byte_start <= para_byte_offset {
                best = Some(idx);
            }
        }
    }
    best.unwrap_or_else(|| page_for_para(pages, para_idx))
}

fn is_combining_mark(ch: char) -> bool {
    matches!(ch as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// Letters of any script (café, naïve), combining marks, and
/// word-internal apostrophes/hyphens.
fn is_word_char(ch: char) -> bool {
    ch.is_alphabetic() || is_combining_mark(ch) || ch == '\'' || ch == '-' || ch == '’'
}

fn strip_word_edges(raw: &str) -> &str {
    raw.trim_matches(|c: char| !c.is_alphabetic() && !is_combining_mark(c))
}

pub fn hit_test_word(
    page: &Page,
    paragraphs: &[Paragraph],
    tap_x: i32,
    tap_y: i32,
    margin: i32,
    body_width: i32,
    fonts: &FontSet,
) -> Option<WordHit> {
    let line = page
        .lines
        .iter()
        .find(|l| tap_y >= l.y - 10 && tap_y <= l.y + l.line_height + 6)?;
    let bold = line.is_heading;
    hit_test_word_with_measure(page, paragraphs, tap_x, tap_y, margin, body_width, |s, sz| {
        fonts.measure_text_styled(s, sz, bold)
    })
}

pub fn hit_test_word_with_measure<F>(
    page: &Page,
    paragraphs: &[Paragraph],
    tap_x: i32,
    tap_y: i32,
    margin: i32,
    body_width: i32,
    measure: F,
) -> Option<WordHit>
where
    F: Fn(&str, f32) -> f32,
{
    let line = page
        .lines
        .iter()
        .find(|l| tap_y >= l.y - 10 && tap_y <= l.y + l.line_height + 6)?;

    let boxes = line_word_boxes_with_measure(line, margin, body_width, &measure);
    // (word, x0, x1, paragraph byte offset of the tapped occurrence)
    let mut found: Option<(String, i32, i32, usize)> = None;
    let mut closest: Option<(f32, String, i32, i32, usize)> = None;

    'outer: for b in boxes {
        let token = &line.text[b.byte_start..b.byte_end];
        let mut cursor_x = b.x0 as f32;
        let chars: Vec<(usize, char)> = token.char_indices().collect();
        let word_runs = {
            let mut runs = 0usize;
            let mut in_run = false;
            for &(_, ch) in &chars {
                if is_word_char(ch) {
                    if !in_run {
                        runs += 1;
                        in_run = true;
                    }
                } else {
                    in_run = false;
                }
            }
            runs
        };
        let mut i = 0;

        while i < chars.len() {
            let (byte_start, ch) = chars[i];
            if !is_word_char(ch) {
                let s = &token[byte_start..byte_start + ch.len_utf8()];
                cursor_x += measure(s, line.font_size);
                i += 1;
                continue;
            }
            let mut j = i;
            while j < chars.len() && is_word_char(chars[j].1) {
                j += 1;
            }
            let byte_end = if j < chars.len() {
                chars[j].0
            } else {
                token.len()
            };
            let raw = &token[byte_start..byte_end];
            let seg_w = measure(raw, line.font_size);
            let x0 = if word_runs == 1 {
                b.x0
            } else {
                cursor_x.round() as i32
            };
            let x1 = if word_runs == 1 {
                b.x1
            } else {
                (cursor_x + seg_w).round() as i32
            };

            let clean = strip_word_edges(raw);
            if !clean.is_empty()
                && clean.chars().all(|c| {
                    c.is_alphabetic() || is_combining_mark(c) || c == '-' || c == '\'' || c == '’'
                })
            {
                let clean_off = raw.len() - raw.trim_start_matches(|c: char| {
                    !c.is_alphabetic() && !is_combining_mark(c)
                }).len();
                let para_off = line.para_byte_start + b.byte_start + byte_start + clean_off;
                if tap_x >= x0 - 12 && tap_x <= x1 + 12 {
                    found = Some((clean.to_string(), x0, x1, para_off));
                    break 'outer;
                }
                let center = (x0 + x1) as f32 * 0.5;
                let dist = (tap_x as f32 - center).abs();
                if dist <= 60.0 {
                    match closest {
                        Some((best_d, _, _, _, _)) if dist >= best_d => {}
                        _ => closest = Some((dist, clean.to_string(), x0, x1, para_off)),
                    }
                }
            }

            cursor_x += seg_w;
            i = j;
        }
    }

    let (word, x0, x1, para_off) =
        found.or_else(|| closest.map(|(_, w, a, b, o)| (w, a, b, o)))?;
    let (sentence, context_before, context_after, excerpt_before, excerpt_after) =
        extract_word_context(paragraphs, line.para_idx, &word, Some(para_off));

    Some(WordHit {
        word,
        line_y: line.y,
        line_height: line.line_height,
        x0,
        x1,
        sentence,
        context_before,
        context_after,
        excerpt_before,
        excerpt_after,
    })
}

#[allow(dead_code)]
fn count_words(s: &str) -> usize {
    s.split_whitespace().count()
}

/// Case-insensitive whole-word search without lowercasing the
/// whole paragraph (length-changing lowercase like İ would shift
/// byte offsets and could panic on slicing).
fn find_word_boundary_ci(text: &str, word: &str) -> Option<(usize, usize)> {
    let word_lower: Vec<char> = word.chars().flat_map(|c| c.to_lowercase()).collect();
    if word_lower.is_empty() {
        return None;
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for start in 0..chars.len() {
        if start > 0 {
            let prev = chars[start - 1].1;
            if prev.is_alphabetic() || is_combining_mark(prev) {
                continue;
            }
        }
        let mut wi = 0usize;
        let mut ti = start;
        while wi < word_lower.len() && ti < chars.len() {
            let mut matched = true;
            for lc in chars[ti].1.to_lowercase() {
                if wi >= word_lower.len() || word_lower[wi] != lc {
                    matched = false;
                    break;
                }
                wi += 1;
            }
            if !matched {
                break;
            }
            ti += 1;
        }
        if wi == word_lower.len() {
            let after_ok = chars
                .get(ti)
                .map(|&(_, c)| !c.is_alphabetic() && !is_combining_mark(c))
                .unwrap_or(true);
            if after_ok {
                let end_byte = chars.get(ti).map(|&(b, _)| b).unwrap_or(text.len());
                return Some((chars[start].0, end_byte));
            }
        }
    }
    None
}

/// Sentence-ending punctuation, sparing abbreviations (Mr., Dr.),
/// initials (J. R. R.), e.g./i.e., and decimals (3.5).
fn is_sentence_end(text: &str, idx: usize, ch: char) -> bool {
    if matches!(ch, '!' | '?' | '。' | '！' | '？') {
        return true;
    }
    if ch != '.' {
        return false;
    }
    let before = &text[..idx];
    let after = &text[idx + 1..];
    let prev = before.chars().last();
    let next = after.chars().next();
    if prev.is_some_and(|c| c.is_ascii_digit()) && next.is_some_and(|c| c.is_ascii_digit()) {
        return false;
    }
    let word_before: String = before
        .chars()
        .rev()
        .take_while(|c| c.is_alphabetic())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let lower = word_before.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "mr" | "mrs" | "ms" | "dr" | "st" | "prof" | "sr" | "jr" | "vs" | "fig" | "vol"
            | "pp" | "ed" | "al" | "etc"
    ) {
        return false;
    }
    if word_before.chars().count() == 1 {
        // Initial (J. Smith) or e.g./i.e. component.
        let before_word = &before[..before.len() - word_before.len()];
        if before_word.is_empty()
            || before_word.ends_with(char::is_whitespace)
            || before_word.ends_with('.')
        {
            return false;
        }
    }
    true
}

fn extract_word_context(
    paragraphs: &[Paragraph],
    para_idx: usize,
    word: &str,
    hint_pos: Option<usize>,
) -> (String, String, String, String, String) {
    let para_text = paragraphs
        .get(para_idx)
        .map(|p| p.text.as_str())
        .unwrap_or(word);

    // Trust the tapped occurrence offset when it really points at
    // the word; otherwise fall back to a whole-word search.
    let hint_ok = hint_pos.is_some_and(|pos| {
        para_text
            .get(pos..pos.saturating_add(word.len()))
            .is_some_and(|slice| slice.eq_ignore_ascii_case(word) || slice == word)
    });
    let (match_pos, match_end) = if hint_ok {
        let p = hint_pos.unwrap();
        (p, p + word.len())
    } else if let Some((s, e)) = find_word_boundary_ci(para_text, word) {
        (s, e)
    } else {
        (0, 0)
    };

    // Find enclosing sentence bounds in paragraph
    let mut sent_start = 0;
    for (idx, ch) in para_text[..match_pos].char_indices().rev() {
        if is_sentence_end(para_text, idx, ch) {
            sent_start = idx + ch.len_utf8();
            break;
        }
    }
    let mut sent_end = para_text.len();
    for (rel, ch) in para_text[match_end..].char_indices() {
        if is_sentence_end(para_text, match_end + rel, ch) {
            sent_end = match_end + rel + ch.len_utf8();
            break;
        }
    }

    let sent_before = para_text[sent_start..match_pos].trim_start();
    let sent_after = para_text[match_end..sent_end].trim_end();
    let sentence = para_text[sent_start..sent_end].trim().to_string();

    // Surrounding context strictly excludes `sentence` itself (up to 50 words each side).
    let mut prev_buf = String::new();
    if para_idx > 0 {
        prev_buf.push_str(&paragraphs[para_idx - 1].text);
        prev_buf.push(' ');
    }
    prev_buf.push_str(&para_text[..sent_start]);
    let prev_words: Vec<&str> = prev_buf.split_whitespace().collect();
    let prev_take = prev_words.len().saturating_sub(50);
    let context_before = prev_words[prev_take..].join(" ");

    let mut next_buf = para_text[sent_end..].to_string();
    if para_idx + 1 < paragraphs.len() {
        next_buf.push(' ');
        next_buf.push_str(&paragraphs[para_idx + 1].text);
    }
    let next_words: Vec<&str> = next_buf.split_whitespace().collect();
    let next_take = next_words.len().min(50);
    let context_after = next_words[..next_take].join(" ");

    let excerpt_before = clip_tail_chars(sent_before, 48);
    let excerpt_after = clip_head_chars(sent_after, 48);

    (sentence, context_before, context_after, excerpt_before, excerpt_after)
}

fn clip_tail_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    let total = trimmed.chars().count();
    if total <= max_chars {
        return trimmed.to_string();
    }
    let skip = total - max_chars;
    let slice: String = trimmed.chars().skip(skip).collect();
    if let Some(sp) = slice.find(' ') {
        slice[sp + 1..].to_string()
    } else {
        slice
    }
}

fn clip_head_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let slice: String = trimmed.chars().take(max_chars).collect();
    if let Some(sp) = slice.rfind(' ') {
        slice[..sp].to_string()
    } else {
        slice
    }
}

pub fn line_word_boxes(
    line: &RenderedLine,
    margin: i32,
    body_width: i32,
    fonts: &FontSet,
) -> Vec<WordBox> {
    line_word_boxes_with_measure(line, margin, body_width, |s, sz| {
        fonts.measure_text_styled(s, sz, line.is_heading)
    })
}

pub fn line_word_boxes_with_measure<F>(
    line: &RenderedLine,
    margin: i32,
    body_width: i32,
    measure: F,
) -> Vec<WordBox>
where
    F: Fn(&str, f32) -> f32,
{
    let chars: Vec<(usize, char)> = line.text.char_indices().collect();
    let mut i = 0;
    let mut tokens: Vec<(usize, usize, f32)> = Vec::new();

    while i < chars.len() {
        while i < chars.len() && chars[i].1.is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let start = chars[i].0;
        while i < chars.len() && !chars[i].1.is_whitespace() {
            i += 1;
        }
        let end = if i < chars.len() {
            chars[i].0
        } else {
            line.text.len()
        };
        let w = measure(&line.text[start..end], line.font_size);
        tokens.push((start, end, w));
    }

    let count = tokens.len();
    if count == 0 {
        return Vec::new();
    }

    let base_space = measure(" ", line.font_size);
    let sum_w: f32 = tokens.iter().map(|t| t.2).sum();
    let justify_eligible = !line.is_heading && !line.is_last_in_para && count >= 2;
    let (space_w, justified) = if justify_eligible {
        let natural_w = sum_w + base_space * (count - 1) as f32;
        let extra = body_width as f32 - natural_w;
        if extra > 0.0 && extra / (count - 1) as f32 <= line.font_size * 0.9 {
            (base_space + extra / (count - 1) as f32, true)
        } else {
            (base_space, false)
        }
    } else {
        (base_space, false)
    };

    let mut boxes = Vec::with_capacity(count);
    let mut cursor_x = margin as f32;
    for (word_idx, (byte_start, byte_end, w)) in tokens.into_iter().enumerate() {
        let x0 = if justified && word_idx + 1 == count {
            ((margin + body_width) as f32 - w).round() as i32
        } else {
            cursor_x.round() as i32
        };
        let x1 = if justified && word_idx + 1 == count {
            margin + body_width
        } else {
            (cursor_x + w).round() as i32
        };
        boxes.push(WordBox {
            word_idx,
            byte_start,
            byte_end,
            x0,
            x1,
        });
        cursor_x += w + space_w;
    }

    boxes
}

pub fn page_visible_lines(pages: &[Page], page_idx: usize) -> Vec<VisibleLine> {
    let Some(page) = pages.get(page_idx) else {
        return Vec::new();
    };
    page.lines
        .iter()
        .enumerate()
        .map(|(line_idx, line)| VisibleLine {
            page_idx,
            line_idx,
            line: line.clone(),
        })
        .collect()
}

pub fn build_scrolled_lines(
    pages: &[Page],
    start_page_idx: usize,
    scroll_y_px: i32,
    body_top: i32,
    body_bottom: i32,
    para_gap: i32,
) -> (Vec<VisibleLine>, i32) {
    if pages.is_empty() || start_page_idx >= pages.len() {
        return (Vec::new(), 0);
    }

    let end_page = (start_page_idx + 8).min(pages.len());
    let mut laid_out: Vec<VisibleLine> = Vec::new();
    let mut cursor_y: i32 = 0;
    let mut prev_para: Option<usize> = None;
    let mut prev_page: Option<usize> = None;

    for (p_idx, page) in pages.iter().enumerate().take(end_page).skip(start_page_idx) {
        if let Some(pp) = prev_page {
            if pp != p_idx {
                cursor_y += 14;
            }
        }
        prev_page = Some(p_idx);
        for (line_idx, orig) in page.lines.iter().enumerate() {
            if let Some(pp) = prev_para {
                if pp != orig.para_idx {
                    cursor_y += para_gap;
                }
            }
            let mut line = orig.clone();
            line.y = cursor_y;
            cursor_y += line.line_height;
            prev_para = Some(line.para_idx);
            laid_out.push(VisibleLine {
                page_idx: p_idx,
                line_idx,
                line,
            });
        }
    }

    let view_h = (body_bottom - body_top).max(1);
    let max_scroll = (cursor_y - view_h).max(0);
    let scroll = scroll_y_px.clamp(0, max_scroll);

    let visible = laid_out
        .into_iter()
        .filter_map(|mut vl| {
            let y = body_top + vl.line.y - scroll;
            if y >= body_top - 4 && y + vl.line.line_height <= body_bottom + 4 {
                vl.line.y = y;
                Some(vl)
            } else {
                None
            }
        })
        .collect();

    (visible, max_scroll)
}

pub fn hit_test_visible_pos(
    lines: &[VisibleLine],
    x: i32,
    y: i32,
    margin: i32,
    body_width: i32,
    fonts: &FontSet,
) -> Option<TextPos> {
    if lines.is_empty() {
        return None;
    }
    let picked = lines
        .iter()
        .find(|vl| y >= vl.line.y - 10 && y <= vl.line.y + vl.line.line_height + 6)
        .unwrap_or_else(|| {
            lines
                .iter()
                .min_by_key(|vl| (y - (vl.line.y + vl.line.line_height / 2)).abs())
                .unwrap()
        });
    let bold = picked.line.is_heading;
    hit_test_visible_pos_with_measure(lines, x, y, margin, body_width, |s, sz| {
        fonts.measure_text_styled(s, sz, bold)
    })
}

pub fn hit_test_visible_pos_with_measure<F>(
    lines: &[VisibleLine],
    x: i32,
    y: i32,
    margin: i32,
    body_width: i32,
    measure: F,
) -> Option<TextPos>
where
    F: Fn(&str, f32) -> f32,
{
    if lines.is_empty() {
        return None;
    }

    let picked = lines
        .iter()
        .find(|vl| y >= vl.line.y - 10 && y <= vl.line.y + vl.line.line_height + 6)
        .unwrap_or_else(|| {
            lines
                .iter()
                .min_by_key(|vl| (y - (vl.line.y + vl.line.line_height / 2)).abs())
                .unwrap()
        });

    let boxes = line_word_boxes_with_measure(&picked.line, margin, body_width, measure);
    if boxes.is_empty() {
        return None;
    }

    let chosen = boxes
        .iter()
        .find(|b| x >= b.x0 - 8 && x <= b.x1 + 8)
        .unwrap_or_else(|| {
            boxes
                .iter()
                .min_by_key(|b| {
                    if x < b.x0 {
                        b.x0 - x
                    } else if x > b.x1 {
                        x - b.x1
                    } else {
                        0
                    }
                })
                .unwrap()
        });

    Some(TextPos {
        page_idx: picked.page_idx,
        line_idx: picked.line_idx,
        word_idx: chosen.word_idx,
    })
}

pub fn extract_text_range(pages: &[Page], start: TextPos, end: TextPos) -> String {
    let (a, b) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    if pages.is_empty() {
        return String::new();
    }

    let mut out = String::new();
    let mut prev_para: Option<usize> = None;

    for p_idx in a.page_idx..=b.page_idx.min(pages.len() - 1) {
        let page = &pages[p_idx];
        let l_start = if p_idx == a.page_idx { a.line_idx } else { 0 };
        let l_end = if p_idx == b.page_idx {
            b.line_idx.min(page.lines.len().saturating_sub(1))
        } else {
            page.lines.len().saturating_sub(1)
        };
        if l_start >= page.lines.len() {
            continue;
        }
        for l_idx in l_start..=l_end {
            let line = &page.lines[l_idx];
            let tokens: Vec<&str> = line.text.split_whitespace().collect();
            if tokens.is_empty() {
                continue;
            }
            let w_start = if p_idx == a.page_idx && l_idx == a.line_idx {
                a.word_idx.min(tokens.len() - 1)
            } else {
                0
            };
            let w_end = if p_idx == b.page_idx && l_idx == b.line_idx {
                b.word_idx.min(tokens.len() - 1)
            } else {
                tokens.len() - 1
            };
            if w_start > w_end {
                continue;
            }
            let seg = tokens[w_start..=w_end].join(" ");
            if !out.is_empty() {
                if let Some(pp) = prev_para {
                    if pp != line.para_idx {
                        out.push('\n');
                    } else {
                        out.push(' ');
                    }
                } else {
                    out.push(' ');
                }
            }
            out.push_str(&seg);
            prev_para = Some(line.para_idx);
        }
    }

    out.trim().to_string()
}

fn clamp_char_boundary(s: &str, mut byte_idx: usize) -> usize {
    byte_idx = byte_idx.min(s.len());
    while byte_idx > 0 && !s.is_char_boundary(byte_idx) {
        byte_idx -= 1;
    }
    byte_idx
}

fn word_byte_span_in_line(line_text: &str, word_idx: usize) -> Option<(usize, usize)> {
    let mut count = 0usize;
    let mut in_word = false;
    let mut start = 0usize;
    for (byte_idx, ch) in line_text.char_indices() {
        if ch.is_whitespace() {
            if in_word {
                if count == word_idx {
                    return Some((start, byte_idx));
                }
                count += 1;
                in_word = false;
            }
        } else if !in_word {
            start = byte_idx;
            in_word = true;
        }
    }
    if in_word && count == word_idx {
        return Some((start, line_text.len()));
    }
    None
}

fn take_last_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_string();
    }
    s.chars().skip(total - max_chars).collect()
}

fn take_first_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    s.chars().take(max_chars).collect()
}

/// Extracts `before_context` (up to `max_chars` immediately preceding `start`)
/// and `after_context` (up to `max_chars` immediately following `end`), strictly
/// excluding the selected text itself and cutting only on Unicode char boundaries.
pub fn extract_before_after_context(
    paragraphs: &[Paragraph],
    pages: &[Page],
    start: TextPos,
    end: TextPos,
    max_chars: usize,
) -> (String, String) {
    if paragraphs.is_empty() || max_chars == 0 {
        return (String::new(), String::new());
    }
    let (a, b) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };

    let Some(line_a) = pages.get(a.page_idx).and_then(|p| p.lines.get(a.line_idx)) else {
        return (String::new(), String::new());
    };
    let Some(line_b) = pages.get(b.page_idx).and_then(|p| p.lines.get(b.line_idx)) else {
        return (String::new(), String::new());
    };
    let first_para = line_a.para_idx.min(paragraphs.len() - 1);
    let last_para = line_b.para_idx.min(paragraphs.len() - 1);

    let start_in_line = word_byte_span_in_line(&line_a.text, a.word_idx)
        .map(|(s, _)| s)
        .unwrap_or(0);
    let start_byte = clamp_char_boundary(
        &paragraphs[first_para].text,
        line_a.para_byte_start.saturating_add(start_in_line),
    );

    let end_in_line = word_byte_span_in_line(&line_b.text, b.word_idx)
        .map(|(_, e)| e)
        .unwrap_or(line_b.text.len());
    let end_byte = clamp_char_boundary(
        &paragraphs[last_para].text,
        line_b.para_byte_start.saturating_add(end_in_line),
    );

    let mut before_parts: Vec<&str> = Vec::new();
    let mut before_chars = 0usize;
    let head = paragraphs[first_para].text[..start_byte].trim_end();
    if !head.is_empty() {
        before_chars += head.chars().count();
        before_parts.push(head);
    }
    let mut idx = first_para;
    while idx > 0 && before_chars < max_chars {
        idx -= 1;
        let t = paragraphs[idx].text.trim();
        if !t.is_empty() {
            before_chars += t.chars().count() + usize::from(!before_parts.is_empty());
            before_parts.push(t);
        }
    }
    before_parts.reverse();
    let before_joined = before_parts.join("\n");
    let before_context = take_last_chars(&before_joined, max_chars).trim().to_string();

    let mut after_parts: Vec<&str> = Vec::new();
    let mut after_chars = 0usize;
    let tail = paragraphs[last_para].text[end_byte..].trim_start();
    if !tail.is_empty() {
        after_chars += tail.chars().count();
        after_parts.push(tail);
    }
    for para in paragraphs.iter().skip(last_para + 1) {
        if after_chars >= max_chars {
            break;
        }
        let t = para.text.trim();
        if !t.is_empty() {
            after_chars += t.chars().count() + usize::from(!after_parts.is_empty());
            after_parts.push(t);
        }
    }
    let after_joined = after_parts.join("\n");
    let after_context = take_first_chars(&after_joined, max_chars).trim().to_string();

    (before_context, after_context)
}

pub fn extract_passage_context(
    paragraphs: &[Paragraph],
    pages: &[Page],
    start: TextPos,
    end: TextPos,
) -> String {
    let (a, b) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    let first_para = pages
        .get(a.page_idx)
        .and_then(|p| p.lines.get(a.line_idx))
        .map(|l| l.para_idx)
        .unwrap_or(0);
    let last_para = pages
        .get(b.page_idx)
        .and_then(|p| p.lines.get(b.line_idx))
        .map(|l| l.para_idx)
        .unwrap_or(first_para);
    let lo = first_para.saturating_sub(1);
    let hi = (last_para + 1).min(paragraphs.len().saturating_sub(1));
    paragraphs
        .iter()
        .enumerate()
        .filter(|(idx, _)| *idx >= lo && *idx <= hi)
        .map(|(_, p)| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paginate_and_reflow_preserves_paragraph() {
        let paras: Vec<Paragraph> = (0..12)
            .map(|i| Paragraph {
                text: format!("Paragraph {i} with enough words to wrap across multiple lines cleanly."),
                is_heading: i == 0,
                heading_level: if i == 0 { 1 } else { 0 },
                anchors: Vec::new(),
                image_path: None,
            })
            .collect();

        let small = LayoutSettings {
            font_size: 32.0,
            line_height: 1.4,
            side_margin: 60,
        };
        let large = LayoutSettings {
            font_size: 52.0,
            line_height: 1.8,
            side_margin: 120,
        };

        let pages_small = paginate_chapter_with_measure(
            &paras,
            60,
            1000,
            1264 - 120,
            &small,
            |s, sz| s.chars().count() as f32 * sz * 0.55,
        );
        let pages_large = paginate_chapter_with_measure(
            &paras,
            60,
            1000,
            1264 - 240,
            &large,
            |s, sz| s.chars().count() as f32 * sz * 0.55,
        );

        assert!(pages_large.len() > pages_small.len());
        let target_para = 6;
        let idx = page_for_para(&pages_large, target_para);
        assert!(pages_large[idx].first_para_idx <= target_para);
    }

    #[test]
    fn hit_test_extracts_exact_word_and_context() {
        let paras = vec![Paragraph {
            text: "It is not scalable, since the older we get, the less likely we are to live.".to_string(),
            is_heading: false,
            heading_level: 0,
            anchors: Vec::new(),
            image_path: None,
        }];
        let settings = LayoutSettings::default();
        let pages = paginate_chapter_with_measure(
            &paras,
            60,
            1200,
            1100,
            &settings,
            |s, sz| s.chars().count() as f32 * sz * 0.55,
        );
        // "It is not scalable, " is 20 chars * 38 * 0.55 = 418 px from margin=84 => x ≈ 502..600
        let hit = hit_test_word_with_measure(&pages[0], &paras, 540, 75, 84, 1100, |s, sz| {
            s.chars().count() as f32 * sz * 0.55
        })
        .expect("should hit word");
        assert_eq!(hit.word, "since");
        assert!(hit.sentence.contains("scalable"));
    }

    fn para(text: &str) -> Paragraph {
        Paragraph {
            text: text.to_string(),
            is_heading: false,
            heading_level: 0,
            anchors: Vec::new(),
            image_path: None,
        }
    }

    #[test]
    fn repeated_word_context_uses_tapped_occurrence() {
        // Second "bank" (river) must not resolve to the first (money).
        let text = "He kept money in the bank downtown. Later they sat by the bank of the river and watched the water flow past slowly.";
        let paras = vec![para(text)];
        let second = text.rfind("bank").unwrap();
        let (ctx, ctx_before, ctx_after, before, after) =
            extract_word_context(&paras, 0, "bank", Some(second));
        assert!(before.contains("sat by the"), "before={before}");
        assert!(after.contains("of the river"), "after={after}");
        assert!(ctx.contains("river"));
        assert!(!ctx.contains("downtown"));
        assert!(ctx_before.contains("downtown"));
        assert!(!ctx_before.contains("river"));
        assert!(ctx_after.is_empty());
        // Whole-word fallback skips "banking".
        assert_eq!(
            find_word_boundary_ci("banking bank", "bank"),
            Some(("banking ".len(), "banking bank".len()))
        );
        // Length-changing lowercase (İ) must not shift offsets/panic.
        let text2 = "İstanbul is far. The bank there is old.";
        let pos = text2.rfind("bank").unwrap();
        let (_, _, _, before2, _) = extract_word_context(&[para(text2)], 0, "bank", Some(pos));
        assert!(before2.contains("The"), "before2={before2}");
        assert_eq!(find_word_boundary_ci(text2, "bank"), Some((pos, pos + 4)));
    }

    #[test]
    fn sentence_bounds_spare_abbreviations() {
        let text = "Mr. Smith met Dr. Lee, e.g. at noon. The bank was closed by then. It reopened later.";
        let paras = vec![para(text)];
        let pos = text.find("bank").unwrap();
        let (sent, ctx_before, ctx_after, before, after) =
            extract_word_context(&paras, 0, "bank", Some(pos));
        assert_eq!(sent, "The bank was closed by then.");
        assert_eq!(ctx_before, "Mr. Smith met Dr. Lee, e.g. at noon.");
        assert_eq!(ctx_after, "It reopened later.");
        assert_eq!(before, "The");
        assert!(after.contains("was closed by then"), "after={after}");
        // Word inside the abbreviation sentence keeps it whole.
        let pos2 = text.find("noon").unwrap();
        let (_, _, _, before2, _) = extract_word_context(&paras, 0, "noon", Some(pos2));
        assert!(before2.contains("Mr. Smith"), "before2={before2}");
        assert!(before2.contains("Dr. Lee"), "before2={before2}");
    }

    #[test]
    fn hit_test_keeps_accented_and_apostrophe_words() {
        let paras = vec![para("At the café she said don’t order the naïve dish today please.")];
        let settings = LayoutSettings::default();
        let pages = paginate_chapter_with_measure(&paras, 60, 1200, 1100, &settings, |s, sz| {
            s.chars().count() as f32 * sz * 0.55
        });
        let measure = |s: &str, sz: f32| s.chars().count() as f32 * sz * 0.55;
        // "At the " = 7 chars, café starts at margin 84 + 7*38*0.55 ≈ 230.
        let hit = hit_test_word_with_measure(&pages[0], &paras, 260, 75, 84, 1100, measure)
            .expect("café hit");
        assert_eq!(hit.word, "café");
        // don’t further along the line.
        let line = &pages[0].lines[0];
        let boxes = line_word_boxes_with_measure(line, 84, 1100, measure);
        let dont = boxes
            .iter()
            .find(|b| &line.text[b.byte_start..b.byte_end] == "don’t")
            .expect("don’t box");
        let hit2 = hit_test_word_with_measure(
            &pages[0],
            &paras,
            (dont.x0 + dont.x1) / 2,
            75,
            84,
            1100,
            measure,
        )
        .expect("don’t hit");
        assert_eq!(hit2.word, "don’t");
    }

    #[test]
    fn full_justification_aligns_right_edge_except_last_line() {
        let paras = vec![Paragraph {
            text: "Reading books on an e-ink screen should feel calm, balanced, and effortless across every paragraph and every single line.".to_string(),
            is_heading: false,
            heading_level: 0,
            anchors: Vec::new(),
            image_path: None,
        }];
        let settings = LayoutSettings {
            font_size: 38.0,
            line_height: 1.5,
            side_margin: 80,
        };
        let body_w = 800;
        let measure = |s: &str, sz: f32| s.chars().count() as f32 * sz * 0.52;
        let pages = paginate_chapter_with_measure(&paras, 50, 1200, body_w, &settings, measure);
        assert!(pages[0].lines.len() >= 2);
        let first = &pages[0].lines[0];
        let last = pages[0].lines.last().unwrap();
        assert!(!first.is_last_in_para);
        assert!(last.is_last_in_para);

        let first_boxes = line_word_boxes_with_measure(first, 80, body_w, measure);
        assert_eq!(first_boxes.last().unwrap().x1, 80 + body_w);
    }

    #[test]
    fn selection_extracts_single_and_cross_page_text() {
        let paras: Vec<Paragraph> = (0..10)
            .map(|i| Paragraph {
                text: format!("Alpha beta gamma delta epsilon zeta {i}."),
                is_heading: false,
                heading_level: 0,
                anchors: Vec::new(),
                image_path: None,
            })
            .collect();
        let settings = LayoutSettings {
            font_size: 40.0,
            line_height: 1.5,
            side_margin: 80,
        };
        let pages = paginate_chapter_with_measure(
            &paras,
            50,
            260,
            900,
            &settings,
            |s, sz| s.chars().count() as f32 * sz * 0.55,
        );
        assert!(pages.len() >= 2);

        let last_line_p0 = pages[0].lines.len() - 1;
        let single = extract_text_range(
            &pages,
            TextPos {
                page_idx: 0,
                line_idx: 0,
                word_idx: 1,
            },
            TextPos {
                page_idx: 0,
                line_idx: 0,
                word_idx: 3,
            },
        );
        assert_eq!(single, "beta gamma delta");

        let (scrolled, max_scroll) = build_scrolled_lines(&pages, 0, 120, 50, 310, 18);
        assert!(max_scroll > 0);
        assert!(scrolled.iter().any(|vl| vl.page_idx == 0));
        assert!(scrolled.iter().any(|vl| vl.page_idx == 1));

        let cross = extract_text_range(
            &pages,
            TextPos {
                page_idx: 0,
                line_idx: last_line_p0,
                word_idx: 0,
            },
            TextPos {
                page_idx: 1,
                line_idx: 0,
                word_idx: 2,
            },
        );
        assert!(cross.contains("Alpha"));
        assert!(cross.contains('\n'));
    }

    #[test]
    fn review_regression_context_and_hit_test() {
        // CJK paragraph with unmatched English word must not panic on UTF-8 slice.
        let paras = vec![para("这是一段中文测试内容。")];
        let (ctx, _, _, _, _) = extract_word_context(&paras, 0, "unmatched", None);
        assert!(!ctx.is_empty());

        // Paragraph gap hit test should pick nearest line, not last line.
        let lines = vec![
            VisibleLine {
                page_idx: 0,
                line_idx: 0,
                line: RenderedLine {
                    y: 100,
                    text: "first line".to_string(),
                    font_size: 38.0,
                    line_height: 46,
                    para_idx: 0,
                    para_byte_start: 0,
                    is_heading: false,
                    heading_level: 0,
                    is_last_in_para: true,
                    image: None,
                },
            },
            VisibleLine {
                page_idx: 0,
                line_idx: 1,
                line: RenderedLine {
                    y: 180,
                    text: "second line".to_string(),
                    font_size: 38.0,
                    line_height: 46,
                    para_idx: 1,
                    para_byte_start: 0,
                    is_heading: false,
                    heading_level: 0,
                    is_last_in_para: true,
                    image: None,
                },
            },
            VisibleLine {
                page_idx: 0,
                line_idx: 2,
                line: RenderedLine {
                    y: 500,
                    text: "third line".to_string(),
                    font_size: 38.0,
                    line_height: 46,
                    para_idx: 2,
                    para_byte_start: 0,
                    is_heading: false,
                    heading_level: 0,
                    is_last_in_para: true,
                    image: None,
                },
            },
        ];
        let pos = hit_test_visible_pos_with_measure(&lines, 120, 160, 84, 1100, |s, sz| {
            s.chars().count() as f32 * sz * 0.55
        })
        .expect("should pick nearest line");
        assert_eq!(pos.line_idx, 0);

        // page_for_para returns the FIRST page containing a multi-page paragraph.
        let pages = vec![
            Page {
                first_para_idx: 0,
                lines: vec![lines[0].line.clone()],
            },
            Page {
                first_para_idx: 0,
                lines: vec![lines[0].line.clone()],
            },
        ];
        assert_eq!(page_for_para(&pages, 0), 0);
    }

    #[test]
    fn page_for_para_offset_restores_exact_page_and_mid_line_offset() {
        let long_text = (0..120)
            .map(|i| format!("word{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let paras = vec![para(&long_text)];
        let settings = LayoutSettings {
            font_size: 40.0,
            line_height: 1.5,
            side_margin: 80,
        };
        let pages = paginate_chapter_with_measure(&paras, 50, 260, 500, &settings, |s, sz| {
            s.chars().count() as f32 * sz * 0.55
        });
        assert!(
            pages.len() >= 2,
            "expected multi-page paragraph, got {} pages",
            pages.len()
        );
        let p1_start = pages[1].lines[0].para_byte_start;
        assert!(p1_start > 0);
        assert_eq!(page_for_para_offset(&pages, 0, 0), 0);
        assert_eq!(page_for_para_offset(&pages, 0, p1_start), 1);
        // Simulate a reflow offset strictly between the first line start and second line start of page 1.
        if let Some(second_line) = pages[1].lines.get(1) {
            let mid = (p1_start + second_line.para_byte_start) / 2;
            assert_eq!(page_for_para_offset(&pages, 0, mid), 1);
        }
    }

    #[test]
    fn paginate_with_images_wraps_to_next_page_when_tall() {
        let paras = vec![
            para("Intro paragraph."),
            Paragraph {
                text: String::new(),
                is_heading: false,
                heading_level: 0,
                anchors: Vec::new(),
                image_path: Some("images/fig1.png".to_string()),
            },
            para("Outro paragraph."),
        ];
        let settings = LayoutSettings {
            font_size: 40.0,
            line_height: 1.5,
            side_margin: 80,
        };
        let pages = paginate_chapter_with_measure_and_images(
            &paras,
            50,
            260,
            900,
            &settings,
            |s, sz| s.chars().count() as f32 * sz * 0.55,
            |path| (path == "images/fig1.png").then_some((400, 220)),
        );
        // Page 1: Intro; Page 2: tall image; Page 3: Outro
        assert_eq!(pages.len(), 3);
        let img_line = pages[1]
            .lines
            .iter()
            .find(|l| l.image.is_some())
            .expect("image line on page 2");
        assert_eq!(img_line.image.as_ref().unwrap().width, 400);
        assert_eq!(img_line.image.as_ref().unwrap().height, 220);
        assert_eq!(pages[2].lines[0].text, "Outro paragraph.");
    }

    #[test]
    fn extract_before_after_context_excludes_selection_and_is_utf8_safe() {
        let paras = vec![
            para("前文“中文测试”😊 end-of-prev."),
            para("alpha TARGET_ONE TARGET_TWO omega"),
            para("后文“继续测试”🚀 tail-of-next."),
        ];
        let settings = LayoutSettings {
            font_size: 32.0,
            line_height: 1.4,
            side_margin: 60,
        };
        let pages = paginate_chapter_with_measure(&paras, 0, 1200, 1200, &settings, |s, sz| {
            s.chars().count() as f32 * sz * 0.55
        });
        let start = TextPos {
            page_idx: 0,
            line_idx: 1,
            word_idx: 1,
        };
        let end = TextPos {
            page_idx: 0,
            line_idx: 1,
            word_idx: 2,
        };
        let selected = extract_text_range(&pages, start, end);
        assert_eq!(selected, "TARGET_ONE TARGET_TWO");

        let (before, after) = extract_before_after_context(&paras, &pages, start, end, 700);
        assert!(!before.contains("TARGET_ONE"));
        assert!(!before.contains("TARGET_TWO"));
        assert!(!after.contains("TARGET_ONE"));
        assert!(!after.contains("TARGET_TWO"));
        assert!(before.contains("前文“中文测试”😊 end-of-prev."));
        assert!(before.ends_with("alpha"));
        assert!(after.starts_with("omega"));
        assert!(after.contains("后文“继续测试”🚀 tail-of-next."));

        // Tight char cap on multi-byte UTF-8 text must never panic and must respect cap.
        let (b_cap, a_cap) = extract_before_after_context(&paras, &pages, start, end, 12);
        assert!(b_cap.chars().count() <= 12);
        assert!(a_cap.chars().count() <= 12);
    }
}
