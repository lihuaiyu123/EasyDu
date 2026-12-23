use crate::display::canvas::{wrap_paragraph_lines, FontSet};
use crate::epub::Paragraph;
use crate::state::LayoutSettings;

#[derive(Debug, Clone)]
pub struct RenderedLine {
    pub y: i32,
    pub text: String,
    pub font_size: f32,
    pub line_height: i32,
    pub para_idx: usize,
    #[allow(dead_code)]
    pub is_heading: bool,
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
    pub excerpt_before: String,
    pub excerpt_after: String,
}

pub fn paginate_chapter(
    paragraphs: &[Paragraph],
    body_top: i32,
    body_height: i32,
    body_width: i32,
    settings: &LayoutSettings,
    fonts: &FontSet,
) -> Vec<Page> {
    paginate_chapter_with_measure(
        paragraphs,
        body_top,
        body_height,
        body_width,
        settings,
        |s, sz| fonts.measure_text(s, sz),
    )
}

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
    let body_size = settings.font_size;
    let heading_size = (body_size * 1.18).min(60.0);
    let line_step = (body_size * settings.line_height).round().max(body_size) as i32;
    let heading_step = (heading_size * settings.line_height).round().max(heading_size) as i32;
    let para_gap = (body_size * 0.45).round() as i32;
    let max_y = body_top + body_height.max(heading_step);
    let max_w = body_width.max(100) as f32;

    let mut pages: Vec<Page> = Vec::new();
    let mut cur_lines: Vec<RenderedLine> = Vec::new();
    let mut cur_first_para: usize = 0;
    let mut cursor_y = body_top;

    for (para_idx, para) in paragraphs.iter().enumerate() {
        let size = if para.is_heading {
            heading_size
        } else {
            body_size
        };
        let step = if para.is_heading {
            heading_step
        } else {
            line_step
        };

        if para.is_heading && !cur_lines.is_empty() && cursor_y + step * 2 > max_y {
            pages.push(Page {
                lines: std::mem::take(&mut cur_lines),
                first_para_idx: cur_first_para,
            });
            cursor_y = body_top;
        }

        let lines = wrap_paragraph_lines(|s| measure(s, size), &para.text, max_w);
        for line in lines {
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
                is_heading: para.is_heading,
            });
            cursor_y += step;
        }
        cursor_y += para_gap;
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
    let mut best = 0;
    for (idx, page) in pages.iter().enumerate() {
        if page.first_para_idx <= para_idx {
            best = idx;
        } else {
            break;
        }
    }
    best
}

fn is_word_char(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '\'' || ch == '-' || ch == '’'
}

fn strip_word_edges(raw: &str) -> &str {
    raw.trim_matches(|c: char| !c.is_ascii_alphabetic())
}

pub fn hit_test_word(
    page: &Page,
    paragraphs: &[Paragraph],
    tap_x: i32,
    tap_y: i32,
    margin: i32,
    fonts: &FontSet,
) -> Option<WordHit> {
    hit_test_word_with_measure(page, paragraphs, tap_x, tap_y, margin, |s, sz| {
        fonts.measure_text(s, sz)
    })
}

pub fn hit_test_word_with_measure<F>(
    page: &Page,
    paragraphs: &[Paragraph],
    tap_x: i32,
    tap_y: i32,
    margin: i32,
    measure: F,
) -> Option<WordHit>
where
    F: Fn(&str, f32) -> f32,
{
    let line = page
        .lines
        .iter()
        .find(|l| tap_y >= l.y - 10 && tap_y <= l.y + l.line_height + 6)?;

    let mut cursor_x = margin as f32;
    let chars: Vec<(usize, char)> = line.text.char_indices().collect();
    let mut i = 0;
    let mut found: Option<(String, i32, i32)> = None;
    let mut closest: Option<(f32, String, i32, i32)> = None;

    while i < chars.len() {
        let (byte_start, ch) = chars[i];
        if !is_word_char(ch) {
            let s = &line.text[byte_start..byte_start + ch.len_utf8()];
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
            line.text.len()
        };
        let raw = &line.text[byte_start..byte_end];
        let seg_w = measure(raw, line.font_size);
        let x0 = cursor_x.round() as i32;
        let x1 = (cursor_x + seg_w).round() as i32;

        let clean = strip_word_edges(raw);
        if !clean.is_empty() && clean.chars().all(|c| c.is_ascii_alphabetic() || c == '-' || c == '\'') {
            if tap_x >= x0 - 12 && tap_x <= x1 + 12 {
                found = Some((clean.to_string(), x0, x1));
                break;
            }
            let center = (x0 + x1) as f32 * 0.5;
            let dist = (tap_x as f32 - center).abs();
            if dist <= 60.0 {
                match closest {
                    Some((best_d, _, _, _)) if dist >= best_d => {}
                    _ => closest = Some((dist, clean.to_string(), x0, x1)),
                }
            }
        }

        cursor_x += seg_w;
        i = j;
    }

    let (word, x0, x1) = found.or_else(|| closest.map(|(_, w, a, b)| (w, a, b)))?;
    let (sentence, excerpt_before, excerpt_after) =
        extract_word_context(paragraphs, line.para_idx, &word);

    Some(WordHit {
        word,
        line_y: line.y,
        line_height: line.line_height,
        x0,
        x1,
        sentence,
        excerpt_before,
        excerpt_after,
    })
}

fn count_words(s: &str) -> usize {
    s.split_whitespace().count()
}

fn extract_word_context(
    paragraphs: &[Paragraph],
    para_idx: usize,
    word: &str,
) -> (String, String, String) {
    let para_text = paragraphs
        .get(para_idx)
        .map(|p| p.text.as_str())
        .unwrap_or(word);

    let lower_para = para_text.to_lowercase();
    let lower_word = word.to_lowercase();
    let match_pos = lower_para.find(&lower_word).unwrap_or(0);
    let match_end = (match_pos + lower_word.len()).min(para_text.len());

    // Find enclosing sentence bounds in paragraph
    let mut sent_start = 0;
    for (idx, ch) in para_text[..match_pos].char_indices().rev() {
        if matches!(ch, '.' | '!' | '?' | '。' | '！' | '？') {
            sent_start = idx + ch.len_utf8();
            break;
        }
    }
    let mut sent_end = para_text.len();
    for (rel, ch) in para_text[match_end..].char_indices() {
        if matches!(ch, '.' | '!' | '?' | '。' | '！' | '？') {
            sent_end = match_end + rel + ch.len_utf8();
            break;
        }
    }

    let sent_before = para_text[sent_start..match_pos].trim_start();
    let sent_after = para_text[match_end..sent_end].trim_end();
    let sentence = para_text[sent_start..sent_end].trim().to_string();

    // If sentence is short on both sides (< 50 words), match Assistant plugin behavior:
    // expand context up to 50 words before + word + 50 words after from adjacent paragraphs.
    let context = if count_words(sent_before) < 50 && count_words(sent_after) < 50 {
        let mut prev_buf = String::new();
        if para_idx > 0 {
            prev_buf.push_str(&paragraphs[para_idx - 1].text);
            prev_buf.push(' ');
        }
        prev_buf.push_str(&para_text[..match_pos]);

        let mut next_buf = para_text[match_end..].to_string();
        if para_idx + 1 < paragraphs.len() {
            next_buf.push(' ');
            next_buf.push_str(&paragraphs[para_idx + 1].text);
        }

        let prev_words: Vec<&str> = prev_buf.split_whitespace().collect();
        let prev_take = prev_words.len().saturating_sub(50);
        let before_50 = prev_words[prev_take..].join(" ");

        let next_words: Vec<&str> = next_buf.split_whitespace().collect();
        let next_take = next_words.len().min(50);
        let after_50 = next_words[..next_take].join(" ");

        format!("{before_50} {word} {after_50}").trim().to_string()
    } else {
        sentence
    };

    let excerpt_before = clip_tail_chars(sent_before, 48);
    let excerpt_after = clip_head_chars(sent_after, 48);

    (context, excerpt_before, excerpt_after)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paginate_and_reflow_preserves_paragraph() {
        let paras: Vec<Paragraph> = (0..12)
            .map(|i| Paragraph {
                text: format!("Paragraph {i} with enough words to wrap across multiple lines cleanly."),
                is_heading: i == 0,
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
        let hit = hit_test_word_with_measure(&pages[0], &paras, 540, 75, 84, |s, sz| {
            s.chars().count() as f32 * sz * 0.55
        })
        .expect("should hit word");
        assert_eq!(hit.word, "since");
        assert!(hit.sentence.contains("scalable"));
    }
}
