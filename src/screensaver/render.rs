use crate::display::canvas::{Canvas, FontSet};
use crate::screensaver::calendar::{format_hhmm, format_mmdd_hhmm, CalendarInfo};
use crate::screensaver::config::ScreensaverConfig;
use crate::screensaver::weather::{clothing_advice, condition_text, wind_text, AirData, WarningData, WeatherData};
use crate::screensaver::ThoughtItem;

const BASE_W: f32 = 1086.0;
const BASE_H: f32 = 1448.0;

const COLOR_WHITE: u8 = 255;
const COLOR_INK: u8 = 22;
const COLOR_MUTED: u8 = 67;
const COLOR_RULE: u8 = 78;
const COLOR_TRACK: u8 = 211;

pub struct RenderModel<'a> {
    pub now: i64,
    pub config: &'a ScreensaverConfig,
    pub calendar: &'a CalendarInfo,
    pub weather: Option<&'a WeatherData>,
    pub air: Option<&'a AirData>,
    pub warning: Option<&'a WarningData>,
    pub battery: Option<u8>,
    pub thought: Option<&'a ThoughtItem>,
}

#[derive(Clone, Copy)]
enum Align {
    Left,
    Right,
    Center,
}

#[derive(Clone, Copy)]
enum FontStyle {
    Regular,
    Bold,
    Italic,
}

struct ScaledCanvas<'a> {
    canvas: &'a mut Canvas,
    fonts: &'a FontSet,
    scale: f32,
    ox: f32,
    oy: f32,
}

impl<'a> ScaledCanvas<'a> {
    fn px(v: f32) -> i32 {
        (v + 0.5).floor() as i32
    }

    fn x(&self, x: f32) -> i32 {
        Self::px(self.ox + x * self.scale)
    }

    fn y(&self, y: f32) -> i32 {
        Self::px(self.oy + y * self.scale)
    }

    fn box_fill(&mut self, x: f32, y: f32, w: f32, h: f32, color: u8, radius: Option<f32>) {
        let sx = self.x(x);
        let sy = self.y(y);
        let sw = (Self::px(w * self.scale)).max(1);
        let sh = (Self::px(h * self.scale)).max(1);
        if let Some(r) = radius {
            self.canvas
                .fill_rounded_rect(sx, sy, sw, sh, Self::px(r * self.scale).max(1), color);
        } else {
            self.canvas.fill_rect(sx, sy, sw, sh, color);
        }
    }

    fn circle(&mut self, x: f32, y: f32, radius: f32, color: u8, stroke_w: f32) {
        self.canvas.draw_circle_stroke(
            self.x(x),
            self.y(y),
            (radius * self.scale).max(2.0),
            (stroke_w * self.scale).max(1.0),
            color,
        );
    }

    fn rule(&mut self, y: f32) {
        self.box_fill(50.0, y, 986.0, 1.4, COLOR_RULE, None);
    }

    fn measure(&self, text: &str, size_px: f32, style: FontStyle) -> f32 {
        match style {
            FontStyle::Regular => self.fonts.measure_text(text, size_px),
            FontStyle::Bold => self.fonts.measure_text_styled(text, size_px, true),
            FontStyle::Italic => self.fonts.measure_text_italic(text, size_px),
        }
    }

    fn truncate(&self, text: &str, size_px: f32, style: FontStyle, max_w_px: f32) -> String {
        if self.measure(text, size_px, style) <= max_w_px {
            return text.to_string();
        }
        let ellipsis = "…";
        let ew = self.measure(ellipsis, size_px, style);
        let limit = (max_w_px - ew).max(0.0);
        let mut out = String::new();
        let mut w = 0.0;
        for ch in text.chars() {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            let cw = self.measure(s, size_px, style);
            if w + cw > limit {
                break;
            }
            out.push(ch);
            w += cw;
        }
        out.push_str(ellipsis);
        out
    }

    /// Draws text in virtual `1086x1448` coordinates. `size` matches KOReader's virtual scale.
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        style: FontStyle,
        color: u8,
        align: Align,
        max_width: Option<f32>,
    ) -> f32 {
        let size_px = (size * self.scale).max(1.0);
        let display = match max_width {
            Some(mw) => self.truncate(text, size_px, style, mw * self.scale),
            None => text.to_string(),
        };
        let width_px = self.measure(&display, size_px, style);
        let left_px = match align {
            Align::Left => self.ox + x * self.scale,
            Align::Right => self.ox + x * self.scale - width_px,
            Align::Center => self.ox + x * self.scale - width_px * 0.5,
        };
        let draw_x = Self::px(left_px);
        let draw_y = Self::px(self.oy + y * self.scale);
        match style {
            FontStyle::Regular => {
                self.canvas
                    .draw_text_line(self.fonts, draw_x, draw_y, &display, size_px, color);
            }
            FontStyle::Bold => {
                self.canvas
                    .draw_text_line_bold(self.fonts, draw_x, draw_y, &display, size_px, color);
            }
            FontStyle::Italic => {
                self.canvas
                    .draw_text_line_italic(self.fonts, draw_x, draw_y, &display, size_px, color);
            }
        }
        width_px / self.scale
    }

    fn wrap_lines(
        &self,
        text: &str,
        size_px: f32,
        style: FontStyle,
        max_w_px: f32,
        cjk_mode: bool,
    ) -> Vec<String> {
        let mut lines = Vec::new();
        for raw_para in text.split('\n') {
            let para = raw_para.trim();
            if para.is_empty() {
                continue;
            }
            if cjk_mode {
                let mut cur = String::new();
                for ch in para.chars() {
                    let candidate = format!("{cur}{ch}");
                    let is_closing = matches!(
                        ch,
                        '。' | '，' | '、' | '；' | '：' | '！' | '？' | '）' | '”' | '’' | '》' | '」' | '』' | '.' | ',' | ';' | ':' | '!' | '?'
                    );
                    if !cur.is_empty()
                        && self.measure(&candidate, size_px, style) > max_w_px
                        && !is_closing
                    {
                        lines.push(std::mem::take(&mut cur));
                    }
                    cur.push(ch);
                }
                if !cur.is_empty() {
                    lines.push(cur);
                }
            } else {
                let mut cur = String::new();
                for word in para.split_whitespace() {
                    let candidate = if cur.is_empty() {
                        word.to_string()
                    } else {
                        format!("{cur} {word}")
                    };
                    if !cur.is_empty() && self.measure(&candidate, size_px, style) > max_w_px {
                        lines.push(std::mem::take(&mut cur));
                        cur.push_str(word);
                    } else {
                        cur = candidate;
                    }
                }
                if !cur.is_empty() {
                    lines.push(cur);
                }
            }
        }
        lines
    }

    #[allow(clippy::too_many_arguments)]
    fn fit_paragraph(
        &self,
        text: &str,
        start_size: f32,
        style: FontStyle,
        max_width: f32,
        max_height: f32,
        max_lines: Option<usize>,
        cjk_mode: bool,
    ) -> (Vec<String>, f32, f32) {
        let mut size = start_size;
        loop {
            let size_px = size * self.scale;
            let lines = self.wrap_lines(text, size_px, style, max_width * self.scale, cjk_mode);
            let line_step = size * 1.38;
            let total_h = lines.len() as f32 * line_step;
            let lines_ok = max_lines.map(|m| lines.len() <= m).unwrap_or(true);
            if (total_h <= max_height && lines_ok) || size <= 17.0 {
                return (lines, size, line_step);
            }
            size -= 2.0;
        }
    }

    fn draw_paragraph_centered(
        &mut self,
        lines: &[String],
        x_center: f32,
        y: f32,
        size: f32,
        line_step: f32,
        style: FontStyle,
    ) {
        let mut cy = y;
        for line in lines {
            self.text(line, x_center, cy, size, style, COLOR_INK, Align::Center, None);
            cy += line_step;
        }
    }
}

fn format_temp(v: Option<f64>) -> String {
    match v {
        Some(t) => {
            let r = t.round() as i32;
            if r < 0 {
                format!("−{}°", r.abs())
            } else {
                format!("{r}°")
            }
        }
        None => "—".to_string(),
    }
}

fn draw_sun(c: &mut ScaledCanvas<'_>, x: f32, y: f32) {
    c.circle(x, y, 35.0, COLOR_INK, 4.0);
    c.box_fill(x - 1.8, y - 59.0, 3.6, 14.0, COLOR_INK, None);
    c.box_fill(x - 1.8, y + 45.0, 3.6, 14.0, COLOR_INK, None);
    c.box_fill(x - 59.0, y - 1.8, 14.0, 3.6, COLOR_INK, None);
    c.box_fill(x + 45.0, y - 1.8, 14.0, 3.6, COLOR_INK, None);
    for sx in [-1.0_f32, 1.0_f32] {
        for sy in [-1.0_f32, 1.0_f32] {
            for d in 32..=40 {
                let df = d as f32;
                c.box_fill(x + sx * df - 1.0, y + sy * df - 1.0, 3.0, 3.0, COLOR_INK, None);
            }
        }
    }
}

fn draw_weather_symbol(c: &mut ScaledCanvas<'_>, x: f32, y: f32, code: Option<i32>) {
    let Some(code) = code else { return };
    if code == 0 || code == 1 {
        draw_sun(c, x, y);
        return;
    }
    c.circle(x - 22.0, y + 2.0, 24.0, COLOR_INK, 4.0);
    c.circle(x + 12.0, y - 11.0, 30.0, COLOR_INK, 4.0);
    c.box_fill(x - 48.0, y + 9.0, 100.0, 30.0, COLOR_INK, Some(14.0));
    c.box_fill(x - 44.0, y + 10.0, 91.0, 24.0, COLOR_WHITE, Some(11.0));
    if code >= 51 {
        for drop in -1..=1 {
            c.box_fill(x + drop as f32 * 21.0, y + 46.0, 3.0, 12.0, COLOR_INK, None);
        }
    }
}

fn draw_snowflake(c: &mut ScaledCanvas<'_>, x: f32, y: f32) {
    c.box_fill(x - 1.0, y - 22.0, 2.0, 44.0, COLOR_INK, None);
    for i in -19..=19 {
        let f = i as f32;
        c.box_fill(x + f, y + f * 0.58, 2.0, 2.0, COLOR_INK, None);
        c.box_fill(x + f, y - f * 0.58, 2.0, 2.0, COLOR_INK, None);
    }
    for dir in [-1.0_f32, 1.0_f32] {
        for i in 0..=7 {
            let f = i as f32;
            c.box_fill(x + f, y + dir * (14.0 - f), 2.0, 2.0, COLOR_INK, None);
            c.box_fill(x - f, y + dir * (14.0 - f), 2.0, 2.0, COLOR_INK, None);
        }
    }
}

fn draw_header(c: &mut ScaledCanvas<'_>, cal: &CalendarInfo) {
    let month_s = cal.month.to_string();
    let day_s = cal.day_of_month.to_string();
    let mut x = 68.0;
    x += c.text(&month_s, x, 38.0, 108.0, FontStyle::Bold, COLOR_INK, Align::Left, None);
    x += c.text("月", x, 54.0, 82.0, FontStyle::Regular, COLOR_INK, Align::Left, None);
    x += c.text(&day_s, x, 38.0, 108.0, FontStyle::Bold, COLOR_INK, Align::Left, None);
    x += c.text("日", x, 54.0, 82.0, FontStyle::Regular, COLOR_INK, Align::Left, None);

    let sep = (x + 22.0).max(463.0);
    c.box_fill(sep, 76.0, 1.6, 56.0, COLOR_RULE, None);
    c.text(
        &cal.weekday_zh,
        sep + 28.0,
        82.0,
        38.0,
        FontStyle::Regular,
        COLOR_INK,
        Align::Left,
        None,
    );
    c.text(
        &cal.lunar,
        70.0,
        158.0,
        35.0,
        FontStyle::Regular,
        COLOR_INK,
        Align::Left,
        Some(730.0),
    );

    if let Some(term) = cal.term_name {
        c.text(term, 1027.0, 80.0, 36.0, FontStyle::Regular, COLOR_INK, Align::Right, None);
        if term == "大雪" || term == "小雪" {
            draw_snowflake(c, 910.0, 104.0);
        }
        let cd = if cal.term_days == 0 {
            "就在今天".to_string()
        } else {
            format!("还有 {} 天", cal.term_days)
        };
        c.text(&cd, 1027.0, 142.0, 31.0, FontStyle::Regular, COLOR_INK, Align::Right, None);
    }

    let year_s = format!("{}年", cal.year);
    c.text(&year_s, 67.0, 248.0, 35.0, FontStyle::Regular, COLOR_INK, Align::Left, None);
    c.box_fill(214.0, 260.0, 676.0, 24.0, COLOR_TRACK, Some(12.0));
    let fill_w = if cal.progress > 0.0 {
        (676.0 * cal.progress).max(24.0)
    } else {
        0.0
    };
    if fill_w > 1.0 {
        c.box_fill(214.0, 260.0, fill_w, 24.0, COLOR_INK, Some(12.0));
    }
    let pct_s = format!("{:.1}%", cal.progress * 100.0);
    c.text(&pct_s, 1027.0, 248.0, 36.0, FontStyle::Regular, COLOR_INK, Align::Right, None);
    let rem_s = format!("今年还剩 {} 天", cal.remaining_days);
    c.text(&rem_s, 1027.0, 310.0, 30.0, FontStyle::Regular, COLOR_INK, Align::Right, None);
    c.rule(375.0);
}

fn draw_weather(c: &mut ScaledCanvas<'_>, model: &RenderModel<'_>) {
    let w = model.weather;
    let code = w.and_then(|d| d.code.or(d.day_code));
    draw_weather_symbol(c, 119.0, 474.0, code);

    let temp_s = format_temp(w.and_then(|d| d.temperature));
    let mut temp_sz = 104.0;
    if temp_s.chars().count() >= 4 {
        temp_sz = 76.0;
    } else if temp_s.chars().count() == 3 {
        temp_sz = 88.0;
    }
    let temp_y = 414.0 + (104.0 - temp_sz) * 0.45;
    c.text(
        &temp_s,
        200.0,
        temp_y,
        temp_sz,
        FontStyle::Bold,
        COLOR_INK,
        Align::Left,
        None,
    );
    c.box_fill(356.0, 429.0, 1.4, 82.0, COLOR_RULE, None);

    let cond = w
        .and_then(|d| d.condition.as_deref().or(d.day_condition.as_deref()))
        .or_else(|| condition_text(code))
        .unwrap_or("—");
    let city_cond = format!("{} · {cond}", model.config.city);
    c.text(
        &city_cond,
        406.0,
        426.0,
        35.0,
        FontStyle::Regular,
        COLOR_INK,
        Align::Left,
        Some(240.0),
    );
    let range = format!(
        "{} / {}",
        format_temp(w.and_then(|d| d.low)),
        format_temp(w.and_then(|d| d.high))
    );
    c.text(
        &range,
        406.0,
        486.0,
        33.0,
        FontStyle::Regular,
        COLOR_INK,
        Align::Left,
        Some(240.0),
    );
    c.box_fill(655.0, 429.0, 1.4, 82.0, COLOR_RULE, None);

    let hum = match w.and_then(|d| d.humidity) {
        Some(h) => format!("湿度 {}%", (h + 0.5).floor() as i32),
        None => "湿度 —".to_string(),
    };
    c.text(&hum, 705.0, 426.0, 30.0, FontStyle::Regular, COLOR_INK, Align::Left, Some(165.0));

    let wind = w
        .and_then(|d| wind_text(d.wind_dir, d.wind_speed))
        .unwrap_or_else(|| "风况 —".to_string());
    c.text(&wind, 1027.0, 426.0, 29.0, FontStyle::Regular, COLOR_INK, Align::Right, Some(160.0));

    let quality = match model.air {
        Some(a) => format!("空气质量 {}", a.category.as_deref().unwrap_or("—")),
        None => "空气质量 —".to_string(),
    };
    c.text(
        &quality,
        705.0,
        482.0,
        29.0,
        FontStyle::Regular,
        COLOR_INK,
        Align::Left,
        Some(322.0),
    );

    let clothing = w
        .and_then(|d| clothing_advice(d.feels, d.low, d.high))
        .unwrap_or("—");
    let cloth_line = format!("穿衣建议 {clothing}");
    c.text(
        &cloth_line,
        61.0,
        566.0,
        30.0,
        FontStyle::Regular,
        COLOR_INK,
        Align::Left,
        Some(600.0),
    );

    let sunrise = w
        .and_then(|d| d.sunrise)
        .map(|t| format_hhmm(t, model.config.utc_offset))
        .unwrap_or_else(|| "—".to_string());
    let sunset = w
        .and_then(|d| d.sunset)
        .map(|t| format_hhmm(t, model.config.utc_offset))
        .unwrap_or_else(|| "—".to_string());
    let sun_line = format!("日出 {sunrise}   日落 {sunset}");
    c.text(
        &sun_line,
        1027.0,
        566.0,
        30.0,
        FontStyle::Regular,
        COLOR_INK,
        Align::Right,
        Some(355.0),
    );

    let mut meta = format!("体感 {}", format_temp(w.and_then(|d| d.feels)));
    if let Some(d) = w {
        let stamp = d.observed.unwrap_or(d.captured);
        let label = if d.observed.is_some() {
            " · 天气 "
        } else {
            " · 天气获取 "
        };
        meta.push_str(label);
        meta.push_str(&format_mmdd_hhmm(stamp, model.config.utc_offset));
    }
    if let Some(air) = model.air {
        meta.push_str(&format!(" · {} AQI {}", air.standard, air.value));
        let prefix = if air.retrieved_at { "获取 " } else { "" };
        meta.push_str(&format!(
            "（{prefix}{}）",
            format_mmdd_hhmm(air.at, model.config.utc_offset)
        ));
    }
    c.text(&meta, 61.0, 611.0, 18.0, FontStyle::Regular, COLOR_MUTED, Align::Left, Some(966.0));
    c.rule(641.0);
}

fn split_chinese_thought(zh: &str) -> String {
    let chars: Vec<char> = zh.chars().collect();
    let len = chars.len();
    if len <= 18 || len > 34 {
        return zh.to_string();
    }
    let mut best: Option<(usize, f32)> = None;
    for (idx, &ch) in chars.iter().enumerate() {
        let one_based = idx + 1;
        if matches!(ch, '，' | '。' | '；') && one_based >= 6 && one_based <= len - 6 {
            let dist = (one_based as f32 - len as f32 / 2.0).abs();
            if best.map(|(_, d)| dist < d).unwrap_or(true) {
                best = Some((one_based, dist));
            }
        }
    }
    if let Some((split, _)) = best {
        if split.max(len - split) <= (len + 1) / 2 + 3 {
            let first: String = chars[..split].iter().collect();
            let second: String = chars[split..].iter().collect();
            return format!("{first}\n{second}");
        }
    }
    zh.to_string()
}

fn draw_thought(c: &mut ScaledCanvas<'_>, thought: &ThoughtItem, top: f32) {
    let zh_prepared = split_chinese_thought(&thought.zh);
    let zh_len = thought.zh.chars().count();
    let max_zh_lines = Some(if zh_len <= 34 { 2 } else { 3 });

    // Reserve footer separator at 1314.0 (leave 14px margin -> 1300.0).
    let bottom_limit = 1300.0;
    let footer_meta_h = 84.0; // author line + work line
    let avail_for_text = (bottom_limit - top - footer_meta_h - 92.0).max(160.0);
    let max_zh_h = (avail_for_text * 0.55).min(225.0);
    let max_en_h = (avail_for_text - max_zh_h).max(72.0).min(195.0);

    let (zh_lines, zh_sz, zh_step) = c.fit_paragraph(
        &zh_prepared,
        62.0,
        FontStyle::Regular,
        954.0,
        max_zh_h,
        max_zh_lines,
        true,
    );
    let (mut en_lines, en_sz, en_step) = c.fit_paragraph(
        &thought.en,
        44.0,
        FontStyle::Italic,
        926.0,
        max_en_h,
        None,
        false,
    );

    let zh_h = zh_lines.len() as f32 * zh_step;
    let center = (top + 130.0).max(865.0);
    let y = (center - zh_h * 0.5)
        .min((bottom_limit - footer_meta_h - 92.0 - zh_h - en_step).max(top))
        .max(top);

    c.draw_paragraph_centered(&zh_lines, 543.0, y, zh_sz, zh_step, FontStyle::Regular);
    let en_y = y + zh_h + 36.0;
    let max_en_lines_fit = ((bottom_limit - footer_meta_h - 24.0 - en_y) / en_step)
        .floor()
        .max(1.0) as usize;
    if en_lines.len() > max_en_lines_fit {
        en_lines.truncate(max_en_lines_fit);
        if let Some(last) = en_lines.last_mut() {
            last.push('…');
        }
    }
    let en_h = en_lines.len() as f32 * en_step;
    c.draw_paragraph_centered(&en_lines, 543.0, en_y, en_sz, en_step, FontStyle::Italic);

    let author_y = (en_y + en_h + 32.0)
        .max(1164.0)
        .min(bottom_limit - footer_meta_h);
    let author_line = format!("— {}", thought.author);
    c.text(
        &author_line,
        1027.0,
        author_y,
        34.0,
        FontStyle::Regular,
        COLOR_INK,
        Align::Right,
        Some(966.0),
    );
    let work_line = format!("《{}》{}", thought.work, thought.section);
    c.text(
        &work_line,
        1027.0,
        author_y + 50.0,
        22.0,
        FontStyle::Regular,
        COLOR_MUTED,
        Align::Right,
        Some(966.0),
    );
}

fn draw_footer(c: &mut ScaledCanvas<'_>, model: &RenderModel<'_>) {
    c.rule(1314.0);
    let source = model
        .weather
        .map(|w| w.source.as_str())
        .or_else(|| model.air.map(|a| a.source.as_str()))
        .or_else(|| model.warning.map(|w| w.source.as_str()));
    let suffix = match source {
        Some(s) => format!(" · {s}"),
        None => " · 天气暂无数据".to_string(),
    };
    let footer_left = format!(
        "更新 {}{}",
        format_hhmm(model.now, model.config.utc_offset),
        suffix
    );
    c.text(
        &footer_left,
        61.0,
        1348.0,
        30.0,
        FontStyle::Regular,
        COLOR_INK,
        Align::Left,
        Some(720.0),
    );

    if let Some(bat) = model.battery {
        let pct = bat.min(100) as f32;
        c.box_fill(862.0, 1354.0, 53.0, 29.0, COLOR_INK, Some(5.0));
        c.box_fill(865.0, 1357.0, 47.0, 23.0, COLOR_WHITE, Some(3.0));
        c.box_fill(916.0, 1362.0, 5.0, 12.0, COLOR_INK, Some(2.0));
        let fill = 39.0 * pct / 100.0;
        if fill > 1.0 {
            c.box_fill(869.0, 1361.0, fill, 15.0, COLOR_INK, Some(2.0));
        }
        let bat_label = format!("{}%", bat.min(100));
        c.text(
            &bat_label,
            1027.0,
            1348.0,
            34.0,
            FontStyle::Regular,
            COLOR_INK,
            Align::Right,
            None,
        );
    }

    let mut attrs: Vec<String> = Vec::new();
    let mut push_attrs = |list: &[String]| {
        for item in list {
            if !item.is_empty() && !attrs.iter().any(|x| x == item) {
                attrs.push(item.clone());
            }
        }
    };
    if let Some(w) = model.weather {
        push_attrs(&w.attributions);
    }
    if let Some(a) = model.air {
        push_attrs(&a.attributions);
    }
    if let Some(warn) = model.warning {
        push_attrs(&warn.attributions);
    }
    if !attrs.is_empty() {
        attrs.sort();
        let joined = attrs.join(" · ");
        c.text(
            &joined,
            543.0,
            1397.0,
            18.0,
            FontStyle::Regular,
            COLOR_MUTED,
            Align::Center,
            Some(966.0),
        );
    }
}

pub fn render_screensaver(canvas: &mut Canvas, fonts: &FontSet, model: &RenderModel<'_>) {
    canvas.clear(COLOR_WHITE);
    let w = canvas.width as f32;
    let h = canvas.height as f32;
    let scale = (w / BASE_W).min(h / BASE_H);
    let ox = (w - BASE_W * scale) * 0.5;
    let oy = (h - BASE_H * scale) * 0.5;

    let mut c = ScaledCanvas {
        canvas,
        fonts,
        scale,
        ox,
        oy,
    };

    draw_header(&mut c, model.calendar);
    draw_weather(&mut c, model);

    let mut top = 716.0;
    if let Some(ev) = &model.calendar.event {
        let ev_line = format!("{} · {}天", ev.title, ev.days);
        c.text(
            &ev_line,
            61.0,
            659.0,
            24.0,
            FontStyle::Regular,
            COLOR_INK,
            Align::Left,
            Some(966.0),
        );
    }
    if let Some(warn) = model.warning {
        let w_title = format!("预警 {}", warn.title);
        c.text(
            &w_title,
            61.0,
            690.0,
            23.0,
            FontStyle::Regular,
            COLOR_INK,
            Align::Left,
            Some(966.0),
        );
        let exp = format!(
            "有效至 {}",
            format_mmdd_hhmm(warn.expires, model.config.utc_offset)
        );
        c.text(
            &exp,
            61.0,
            721.0,
            19.0,
            FontStyle::Regular,
            COLOR_MUTED,
            Align::Left,
            Some(966.0),
        );
        top = 755.0;
    }

    if let Some(thought) = model.thought {
        draw_thought(&mut c, thought, top);
    }

    draw_footer(&mut c, model);
}
