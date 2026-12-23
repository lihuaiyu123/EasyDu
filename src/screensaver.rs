use crate::device::LocalDateTime;
use crate::display::canvas::{Canvas, FontSet};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

pub const DEFAULT_THOUGHT_LIB_PATH: &str =
    "/mnt/us/koreader/plugins/calendarsleep.koplugin/library/phase1.json";
pub const DEFAULT_THOUGHT_HISTORY_PATH: &str = "/mnt/us/easydu/thought-history.json";

const COLOR_WHITE: u8 = 255;
const COLOR_BLACK: u8 = 0;
const COLOR_DARK: u8 = 44;
const COLOR_GRAY: u8 = 115;
const COLOR_LIGHT_GRAY: u8 = 205;
const COLOR_TRACK: u8 = 222;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct ThoughtItem {
    pub id: String,
    pub zh: String,
    pub en: String,
    pub author: String,
    pub work: String,
    #[serde(default)]
    pub section: String,
}

#[derive(Debug, Deserialize)]
struct ThoughtLibraryFile {
    items: Vec<ThoughtItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ThoughtHistory {
    #[serde(default)]
    last_date: String,
    #[serde(default)]
    current_id: String,
    #[serde(default)]
    shown_ids: Vec<String>,
}

fn fallback_thoughts() -> Vec<ThoughtItem> {
    vec![
        ThoughtItem {
            id: "builtin-rochefoucauld-119".to_string(),
            zh: "我们太习惯对别人伪装，到最后连自己也看不清自己。".to_string(),
            en: "We become so accustomed to disguise ourselves to others that at last we are disguised to ourselves.".to_string(),
            author: "拉罗什富科".to_string(),
            work: "箴言集".to_string(),
            section: "第119则".to_string(),
        },
        ThoughtItem {
            id: "builtin-seneca-13".to_string(),
            zh: "我们受想象之苦，甚于受现实之苦。".to_string(),
            en: "We suffer more often in imagination than in reality.".to_string(),
            author: "塞涅卡".to_string(),
            work: "道德书简".to_string(),
            section: "第13封".to_string(),
        },
        ThoughtItem {
            id: "builtin-epictetus-ench-1".to_string(),
            zh: "有些事在我们掌控之中，有些事不在。".to_string(),
            en: "Some things are in our control and others not.".to_string(),
            author: "爱比克泰德".to_string(),
            work: "手册".to_string(),
            section: "第1节".to_string(),
        },
    ]
}

fn load_library(lib_path: &Path) -> Vec<ThoughtItem> {
    let Ok(raw) = fs::read_to_string(lib_path) else {
        return fallback_thoughts();
    };
    if raw.len() > 2 * 1024 * 1024 {
        return fallback_thoughts();
    }
    let Ok(lib) = serde_json::from_str::<ThoughtLibraryFile>(&raw) else {
        return fallback_thoughts();
    };
    let items: Vec<ThoughtItem> = lib
        .items
        .into_iter()
        .filter(|it| !it.id.is_empty() && !it.zh.is_empty())
        .collect();
    if items.is_empty() {
        fallback_thoughts()
    } else {
        items
    }
}

fn load_history(path: &Path) -> ThoughtHistory {
    let Ok(raw) = fs::read_to_string(path) else {
        return ThoughtHistory::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_history(path: &Path, history: &ThoughtHistory) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(history) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }
}

fn stable_hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

pub fn pick_daily_thought(today: &str, lib_path: &Path, history_path: &Path) -> ThoughtItem {
    let items = load_library(lib_path);
    let mut history = load_history(history_path);

    if history.last_date == today && !history.current_id.is_empty() {
        if let Some(found) = items.iter().find(|it| it.id == history.current_id) {
            return found.clone();
        }
    }

    let shown: HashSet<&str> = history.shown_ids.iter().map(|s| s.as_str()).collect();
    let mut candidates: Vec<&ThoughtItem> =
        items.iter().filter(|it| !shown.contains(it.id.as_str())).collect();

    if candidates.is_empty() {
        history.shown_ids.clear();
        candidates = items
            .iter()
            .filter(|it| items.len() == 1 || it.id != history.current_id)
            .collect();
    }

    let idx = (stable_hash(today) as usize) % candidates.len();
    let chosen = candidates[idx].clone();

    history.last_date = today.to_string();
    history.current_id = chosen.id.clone();
    if !history.shown_ids.iter().any(|id| id == &chosen.id) {
        history.shown_ids.push(chosen.id.clone());
    }
    save_history(history_path, &history);
    chosen
}

fn is_cjk_closing_punct(ch: char) -> bool {
    matches!(
        ch,
        '。' | '，' | '、' | '；' | '：' | '！' | '？' | '）' | '”' | '’' | '》' | '」' | '』' | '.' | ',' | ';' | ':' | '!' | '?'
    )
}

fn wrap_cjk_centered(text: &str, font_size: f32, max_w: f32, fonts: &FontSet) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for ch in text.trim().chars() {
        if ch == '\n' {
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            continue;
        }
        let candidate = format!("{cur}{ch}");
        if !cur.is_empty()
            && fonts.measure_text(&candidate, font_size) > max_w
            && !is_cjk_closing_punct(ch)
        {
            lines.push(std::mem::take(&mut cur));
            cur.push(ch);
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

fn wrap_english_centered(text: &str, font_size: f32, max_w: f32, fonts: &FontSet) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let candidate = if cur.is_empty() {
            word.to_string()
        } else {
            format!("{cur} {word}")
        };
        if !cur.is_empty() && fonts.measure_text(&candidate, font_size) > max_w {
            lines.push(std::mem::take(&mut cur));
            cur.push_str(word);
        } else {
            cur = candidate;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

fn draw_battery_icon(canvas: &mut Canvas, x: i32, y: i32, percent: u8) {
    let w = 64;
    let h = 32;
    canvas.draw_rect_border(x, y, w, h, 3, COLOR_BLACK);
    // Battery terminal nub
    canvas.fill_rect(x + w, y + 9, 6, 14, COLOR_BLACK);
    let inner_w = w - 10;
    let fill_w = ((percent.min(100) as f32 / 100.0) * inner_w as f32).round() as i32;
    if fill_w > 0 {
        canvas.fill_rect(x + 5, y + 5, fill_w.min(inner_w), h - 10, COLOR_BLACK);
    }
}

pub fn render_screensaver(
    canvas: &mut Canvas,
    fonts: &FontSet,
    dt: &LocalDateTime,
    battery: Option<u8>,
    thought: &ThoughtItem,
) {
    let w = canvas.width as i32;
    let h = canvas.height as i32;
    canvas.clear(COLOR_WHITE);

    let pad_x = 80;

    // 1. Top date + weekday
    let date_text = format!("{}月{}日", dt.month, dt.day);
    let date_sz = 92.0;
    canvas.draw_text_line_bold(fonts, pad_x, 96, &date_text, date_sz, COLOR_BLACK);
    let date_w = fonts.measure_text(&date_text, date_sz).round() as i32;

    let div_x = pad_x + date_w + 28;
    canvas.fill_rect(div_x, 108, 3, 72, COLOR_LIGHT_GRAY);
    canvas.draw_text_line(fonts, div_x + 28, 122, dt.weekday_zh(), 46.0, COLOR_DARK);

    // 2. Year progress bar
    let bar_row_y = 258;
    let year_label = format!("{}年", dt.year);
    canvas.draw_text_line(fonts, pad_x, bar_row_y, &year_label, 38.0, COLOR_BLACK);
    let year_w = fonts.measure_text(&year_label, 38.0).round() as i32;

    let pct = dt.year_progress_percent();
    let pct_label = format!("{pct:.1}%");
    let pct_w = fonts.measure_text(&pct_label, 38.0).round() as i32;
    canvas.draw_text_line(fonts, w - pad_x - pct_w, bar_row_y, &pct_label, 38.0, COLOR_BLACK);

    let bar_x0 = pad_x + year_w + 30;
    let bar_x1 = w - pad_x - pct_w - 30;
    let bar_w = (bar_x1 - bar_x0).max(80);
    let bar_h = 26;
    let bar_y = bar_row_y + 8;
    canvas.fill_rect(bar_x0, bar_y, bar_w, bar_h, COLOR_TRACK);
    let fill_w = ((pct / 100.0) * bar_w as f32).round() as i32;
    if fill_w > 0 {
        canvas.fill_rect(bar_x0, bar_y, fill_w.min(bar_w), bar_h, COLOR_BLACK);
    }

    let rem_label = format!("今年还剩 {} 天", dt.days_remaining());
    let rem_w = fonts.measure_text(&rem_label, 30.0).round() as i32;
    canvas.draw_text_line(fonts, w - pad_x - rem_w, bar_row_y + 56, &rem_label, 30.0, COLOR_GRAY);

    // Divider below header
    canvas.draw_hline(pad_x, 388, w - pad_x * 2, 2, COLOR_LIGHT_GRAY);

    // 3. Center bilingual quote block
    let quote_max_w = (w - 180) as f32;
    let zh_sz = 52.0;
    let zh_step = 78;
    let zh_lines = wrap_cjk_centered(&thought.zh, zh_sz, quote_max_w, fonts);

    let en_sz = 36.0;
    let en_step = 52;
    let en_lines = if !thought.en.trim().is_empty() {
        wrap_english_centered(&thought.en, en_sz, quote_max_w, fonts)
    } else {
        Vec::new()
    };

    let zh_h = zh_lines.len() as i32 * zh_step;
    let en_h = if en_lines.is_empty() {
        0
    } else {
        54 + en_lines.len() as i32 * en_step
    };
    let attr_h = 64 + 46 + 40;
    let block_h = zh_h + en_h + attr_h;

    let zone_top = 420;
    let zone_bottom = h - 180;
    let mut y = zone_top + ((zone_bottom - zone_top - block_h) / 2).max(0);

    for line in &zh_lines {
        let lw = fonts.measure_text(line, zh_sz).round() as i32;
        canvas.draw_text_line(fonts, (w - lw) / 2, y, line, zh_sz, COLOR_BLACK);
        y += zh_step;
    }

    if !en_lines.is_empty() {
        y += 54;
        for line in &en_lines {
            let lw = fonts.measure_text(line, en_sz).round() as i32;
            canvas.draw_text_line(fonts, (w - lw) / 2, y, line, en_sz, COLOR_DARK);
            y += en_step;
        }
    }

    y += 64;
    let author_line = format!("— {}", thought.author);
    let author_w = fonts.measure_text(&author_line, 36.0).round() as i32;
    canvas.draw_text_line(fonts, w - pad_x - author_w, y, &author_line, 36.0, COLOR_BLACK);
    y += 50;
    let work_line = if thought.section.trim().is_empty() {
        format!("《{}》", thought.work)
    } else {
        format!("《{}》 {}", thought.work, thought.section)
    };
    let work_w = fonts.measure_text(&work_line, 28.0).round() as i32;
    canvas.draw_text_line(fonts, w - pad_x - work_w, y, &work_line, 28.0, COLOR_GRAY);

    // 4. Footer: EasyDu label + battery
    let footer_div_y = h - 136;
    canvas.draw_hline(pad_x, footer_div_y, w - pad_x * 2, 2, COLOR_LIGHT_GRAY);
    canvas.draw_text_line(fonts, pad_x, footer_div_y + 38, "EasyDu · 休眠中", 28.0, COLOR_GRAY);

    if let Some(bat) = battery {
        let bat_label = format!("{bat}%");
        let bat_w = fonts.measure_text(&bat_label, 34.0).round() as i32;
        let label_x = w - pad_x - bat_w;
        canvas.draw_text_line(fonts, label_x, footer_div_y + 36, &bat_label, 34.0, COLOR_BLACK);
        draw_battery_icon(canvas, label_x - 86, footer_div_y + 36, bat);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::datetime_from_unix;

    #[test]
    fn daily_thought_persists_same_day_and_rotates() {
        let tmp = std::env::temp_dir().join("easydu_ss_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let hist = tmp.join("history.json");
        let missing_lib = tmp.join("missing.json");

        let t1 = pick_daily_thought("2026-12-23", &missing_lib, &hist);
        let t1_again = pick_daily_thought("2026-12-23", &missing_lib, &hist);
        assert_eq!(t1.id, t1_again.id);

        let t2 = pick_daily_thought("2026-12-24", &missing_lib, &hist);
        let t3 = pick_daily_thought("2026-12-25", &missing_lib, &hist);
        assert_ne!(t1.id, t2.id);
        assert_ne!(t2.id, t3.id);
        assert_ne!(t1.id, t3.id);

        // Next day wraps around without repeating yesterday (t3)
        let t4 = pick_daily_thought("2026-12-26", &missing_lib, &hist);
        assert_ne!(t4.id, t3.id);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn render_screensaver_smoke_and_screenshot() {
        let latin = &["/System/Library/Fonts/Supplemental/Georgia.ttf"];
        let latin_b = &["/System/Library/Fonts/Supplemental/Georgia Bold.ttf"];
        let cjk = &[
            "/System/Library/Fonts/STHeiti Medium.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
        ];
        let cjk_b = &["/System/Library/Fonts/STHeiti Medium.ttc"];
        let Ok(fonts) = FontSet::from_system_paths_with_bold(latin, cjk, latin_b, cjk_b) else {
            return;
        };
        let mut canvas = Canvas::new(1264, 1680);
        let dt = datetime_from_unix(1_798_011_339, 480);
        let thought = fallback_thoughts()[0].clone();
        render_screensaver(&mut canvas, &fonts, &dt, Some(82), &thought);
        // Verify canvas is not blank
        assert!(canvas.pixels.iter().any(|&p| p < 100));
    }
}
