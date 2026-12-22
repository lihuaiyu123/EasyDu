use crate::display::canvas::{wrap_paragraph_lines, FontSet};
use crate::epub::Paragraph;
use crate::state::LayoutSettings;

#[derive(Debug, Clone)]
pub struct RenderedLine {
    pub y: i32,
    pub text: String,
    pub font_size: f32,
    pub is_heading: bool,
}

#[derive(Debug, Clone)]
pub struct Page {
    pub lines: Vec<RenderedLine>,
    pub first_para_idx: usize,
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

        // Try to avoid leaving a lone heading at the very bottom of a page.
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
}
