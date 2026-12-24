use ab_glyph::{point, Font, FontRef, GlyphId, PxScale, ScaleFont};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::os::unix::io::AsRawFd;
use std::ptr;
use std::slice;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSpan {
    pub text: String,
    pub bold: bool,
    pub color: u8,
}

impl TextSpan {
    pub fn plain(text: impl Into<String>, color: u8) -> Self {
        Self {
            text: text.into(),
            bold: false,
            color,
        }
    }

    pub fn bold(text: impl Into<String>, color: u8) -> Self {
        Self {
            text: text.into(),
            bold: true,
            color,
        }
    }
}

struct MmapFile {
    ptr: *mut libc::c_void,
    len: usize,
}

impl MmapFile {
    fn open_readonly(path: &str) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("open {path} failed: {e}"))?;
        let len = file
            .metadata()
            .map_err(|e| format!("stat {path} failed: {e}"))?
            .len() as usize;
        if len == 0 {
            return Err(format!("font file {path} is empty"));
        }
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(format!(
                "mmap {path} failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(Self { ptr, len })
    }

    fn as_slice(&self) -> &[u8] {
        unsafe { slice::from_raw_parts(self.ptr as *const u8, self.len) }
    }
}

impl Drop for MmapFile {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.ptr != libc::MAP_FAILED && self.len > 0 {
            unsafe {
                libc::munmap(self.ptr, self.len);
            }
        }
    }
}

struct MmapFont {
    mmap: MmapFile,
}

impl MmapFont {
    fn open(path: &str) -> Result<Self, String> {
        let mmap = MmapFile::open_readonly(path)?;
        FontRef::try_from_slice(mmap.as_slice())
            .map_err(|e| format!("invalid font {path}: {e}"))?;
        Ok(Self { mmap })
    }

    #[inline]
    fn font_ref(&self) -> FontRef<'_> {
        FontRef::try_from_slice(self.mmap.as_slice()).expect("validated font mmap")
    }
}

pub struct FontSet {
    latin: MmapFont,
    cjk: Option<MmapFont>,
    latin_bold: Option<MmapFont>,
    cjk_bold: Option<MmapFont>,
    latin_italic: Option<MmapFont>,
    advance_cache: RefCell<HashMap<(char, u16, u8), f32>>,
}

impl FontSet {
    pub fn from_system_paths_with_bold(
        latin_paths: &[&str],
        cjk_paths: &[&str],
        latin_bold_paths: &[&str],
        cjk_bold_paths: &[&str],
    ) -> Result<Self, String> {
        Self::from_system_paths_full(
            latin_paths,
            cjk_paths,
            latin_bold_paths,
            cjk_bold_paths,
            &[],
        )
    }

    pub fn from_system_paths_full(
        latin_paths: &[&str],
        cjk_paths: &[&str],
        latin_bold_paths: &[&str],
        cjk_bold_paths: &[&str],
        latin_italic_paths: &[&str],
    ) -> Result<Self, String> {
        let latin = Self::try_open_first(latin_paths, "latin")
            .ok_or_else(|| format!("no usable latin font found in {:?}", latin_paths))?;
        let cjk = Self::try_open_first(cjk_paths, "cjk");
        if cjk.is_none() {
            eprintln!("[easydu] warning: no CJK font found; falling back to latin font");
        }
        let latin_bold = if latin_bold_paths.is_empty() {
            None
        } else {
            Self::try_open_first(latin_bold_paths, "latin-bold")
        };
        let cjk_bold = if cjk_bold_paths.is_empty() {
            None
        } else {
            Self::try_open_first(cjk_bold_paths, "cjk-bold")
        };
        let latin_italic = if latin_italic_paths.is_empty() {
            None
        } else {
            Self::try_open_first(latin_italic_paths, "latin-italic")
        };

        Ok(Self {
            latin,
            cjk,
            latin_bold,
            cjk_bold,
            latin_italic,
            advance_cache: RefCell::new(HashMap::new()),
        })
    }

    fn try_open_first(paths: &[&str], label: &str) -> Option<MmapFont> {
        for path in paths {
            match MmapFont::open(path) {
                Ok(f) => {
                    eprintln!("[easydu] mmapped {label} font: {path}");
                    return Some(f);
                }
                Err(err) => eprintln!("[easydu] skip {label} font {path}: {err}"),
            }
        }
        None
    }

    /// style: 0 = regular, 1 = bold, 2 = italic
    fn pick_font_ref_mode(&self, ch: char, style: u8) -> (FontRef<'_>, GlyphId) {
        let bold = style == 1;
        let italic = style == 2;
        if italic {
            if let Some(it_m) = self.latin_italic.as_ref() {
                let it_f = it_m.font_ref();
                let it_gid = it_f.glyph_id(ch);
                if it_gid != GlyphId(0)
                    && (ch.is_ascii()
                        || matches!(
                            ch,
                            '—' | '–'
                                | '‘'
                                | '’'
                                | '“'
                                | '”'
                                | '…'
                                | '·'
                                | '−'
                                | '°'
                                | 'é'
                                | 'è'
                                | 'ê'
                                | 'á'
                                | 'à'
                                | 'ü'
                                | 'ö'
                                | 'ä'
                                | 'ç'
                                | 'ñ'
                                | 'ß'
                        ))
                {
                    return (it_f, it_gid);
                }
            }
        }
        let primary_latin = if bold {
            self.latin_bold.as_ref().unwrap_or(&self.latin)
        } else {
            &self.latin
        };
        let primary_cjk = if bold {
            self.cjk_bold.as_ref().or(self.cjk.as_ref())
        } else {
            self.cjk.as_ref()
        };

        let latin_preferred = ch.is_ascii()
            || matches!(
                ch,
                '°' | '−'
                    | '–'
                    | '—'
                    | '‘'
                    | '’'
                    | '“'
                    | '”'
                    | '…'
                    | 'é'
                    | 'è'
                    | 'ê'
                    | 'á'
                    | 'à'
                    | 'ü'
                    | 'ö'
                    | 'ä'
                    | 'ç'
                    | 'ñ'
                    | 'ß'
            );
        let latin_f = primary_latin.font_ref();
        let latin_gid = latin_f.glyph_id(ch);
        if latin_preferred && latin_gid != GlyphId(0) {
            return (latin_f, latin_gid);
        }
        if let Some(cjk_m) = primary_cjk {
            let cjk_f = cjk_m.font_ref();
            let cjk_gid = cjk_f.glyph_id(ch);
            if cjk_gid != GlyphId(0) {
                return (cjk_f, cjk_gid);
            }
        }
        // Fallback to regular font if bold font lacks the glyph
        if bold {
            let reg_latin = self.latin.font_ref();
            let reg_gid = reg_latin.glyph_id(ch);
            if ch.is_ascii() && reg_gid != GlyphId(0) {
                return (reg_latin, reg_gid);
            }
            if let Some(cjk_m) = self.cjk.as_ref() {
                let cjk_f = cjk_m.font_ref();
                let cjk_gid = cjk_f.glyph_id(ch);
                if cjk_gid != GlyphId(0) {
                    return (cjk_f, cjk_gid);
                }
            }
        }
        if latin_gid != GlyphId(0) {
            (latin_f, latin_gid)
        } else if let Some(cjk_m) = primary_cjk {
            let cjk_f = cjk_m.font_ref();
            let gid = cjk_f.glyph_id(ch);
            (cjk_f, gid)
        } else {
            (latin_f, latin_gid)
        }
    }

    #[allow(dead_code)]
    #[inline]
    pub fn char_advance(&self, ch: char, size: f32) -> f32 {
        self.char_advance_mode(ch, size, 0)
    }

    #[inline]
    pub fn char_advance_styled(&self, ch: char, size: f32, bold: bool) -> f32 {
        self.char_advance_mode(ch, size, if bold { 1 } else { 0 })
    }

    #[inline]
    pub fn char_advance_mode(&self, ch: char, size: f32, style: u8) -> f32 {
        let key = (ch, (size * 10.0).round() as u16, style);
        if let Some(&w) = self.advance_cache.borrow().get(&key) {
            return w;
        }
        let scale = PxScale::from(size);
        let (font, gid) = self.pick_font_ref_mode(ch, style);
        let w = font.as_scaled(scale).h_advance(gid);
        let mut cache = self.advance_cache.borrow_mut();
        if cache.len() > 10240 {
            cache.clear();
        }
        cache.insert(key, w);
        w
    }

    pub fn measure_text(&self, text: &str, size: f32) -> f32 {
        self.measure_text_mode(text, size, 0)
    }

    pub fn measure_text_styled(&self, text: &str, size: f32, bold: bool) -> f32 {
        self.measure_text_mode(text, size, if bold { 1 } else { 0 })
    }

    pub fn measure_text_italic(&self, text: &str, size: f32) -> f32 {
        self.measure_text_mode(text, size, 2)
    }

    pub fn measure_text_mode(&self, text: &str, size: f32, style: u8) -> f32 {
        let mut width = 0.0f32;
        for ch in text.chars() {
            width += self.char_advance_mode(ch, size, style);
        }
        width
    }

    pub fn line_metrics(&self, size: f32) -> (f32, f32) {
        let latin = self.latin.font_ref();
        let scaled = latin.as_scaled(PxScale::from(size));
        (scaled.ascent(), scaled.height() + scaled.line_gap())
    }

    pub fn truncate_text(&self, text: &str, size: f32, max_w: f32) -> String {
        self.truncate_text_styled(text, size, false, max_w)
    }

    pub fn truncate_text_styled(&self, text: &str, size: f32, bold: bool, max_w: f32) -> String {
        if self.measure_text_styled(text, size, bold) <= max_w {
            return text.to_string();
        }
        let ellipsis = "…";
        let ellipsis_w = self.measure_text_styled(ellipsis, size, bold);
        let limit = (max_w - ellipsis_w).max(0.0);
        let mut out = String::new();
        let mut w = 0.0f32;
        for ch in text.chars() {
            let cw = self.char_advance_styled(ch, size, bold);
            if w + cw > limit {
                break;
            }
            out.push(ch);
            w += cw;
        }
        out.push_str(ellipsis);
        out
    }

    pub fn has_bold(&self) -> bool {
        self.latin_bold.is_some() || self.cjk_bold.is_some()
    }
}

pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
    clip_y0: i32,
    clip_y1: i32,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![255u8; width * height],
            clip_y0: 0,
            clip_y1: height as i32,
        }
    }

    pub fn set_clip_y(&mut self, y0: i32, y1: i32) {
        let h = self.height as i32;
        self.clip_y0 = y0.clamp(0, h);
        self.clip_y1 = y1.clamp(self.clip_y0, h);
    }

    pub fn clear_clip_y(&mut self) {
        self.clip_y0 = 0;
        self.clip_y1 = self.height as i32;
    }

    pub fn clear(&mut self, color: u8) {
        self.pixels.fill(color);
    }

    pub fn invert_rows(&mut self, y0: i32, y1: i32) {
        let start = y0.clamp(0, self.height as i32) as usize * self.width;
        let end = y1.clamp(y0, self.height as i32) as usize * self.width;
        for pixel in &mut self.pixels[start..end] {
            *pixel = 255 - *pixel;
        }
    }

    #[inline]
    fn blend_pixel(&mut self, x: i32, y: i32, color: u8, coverage: u8) {
        if x < 0 || y < self.clip_y0 || y >= self.clip_y1 || coverage == 0 {
            return;
        }
        let ux = x as usize;
        let uy = y as usize;
        if ux >= self.width || uy >= self.height {
            return;
        }
        let idx = uy * self.width + ux;
        if coverage == 255 {
            self.pixels[idx] = color;
        } else {
            let dst = self.pixels[idx] as u32;
            let src = color as u32;
            let cov = coverage as u32;
            self.pixels[idx] = ((dst * (255 - cov) + src * cov + 127) / 255) as u8;
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u8) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0) as usize;
        let y0 = y.max(self.clip_y0).max(0) as usize;
        let x1 = (x + w).min(self.width as i32).max(0) as usize;
        let y1 = (y + h)
            .min(self.clip_y1)
            .min(self.height as i32)
            .max(y0 as i32) as usize;
        for row in y0..y1 {
            let start = row * self.width + x0;
            let end = row * self.width + x1;
            self.pixels[start..end].fill(color);
        }
    }

    pub fn fill_rounded_rect(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, color: u8) {
        if w <= 0 || h <= 0 {
            return;
        }
        if radius <= 0 {
            self.fill_rect(x, y, w, h, color);
            return;
        }
        let r = radius.min(w / 2).min(h / 2) as f32;
        let ri = r.ceil() as i32;
        // Center horizontal band
        self.fill_rect(x, y + ri, w, (h - ri * 2).max(0), color);
        // Top & bottom straight bands
        self.fill_rect(x + ri, y, (w - ri * 2).max(0), ri.min(h), color);
        let bot_y = (y + h - ri).max(y + ri);
        let bot_h = (y + h - bot_y).max(0);
        self.fill_rect(x + ri, bot_y, (w - ri * 2).max(0), bot_h, color);

        // Four anti-aliased corners
        let corners = [
            (x, y, x as f32 + r, y as f32 + r),
            (x + w - ri, y, (x + w) as f32 - r, y as f32 + r),
            (x, y + h - ri, x as f32 + r, (y + h) as f32 - r),
            (
                x + w - ri,
                y + h - ri,
                (x + w) as f32 - r,
                (y + h) as f32 - r,
            ),
        ];
        for (bx, by, cx, cy) in corners {
            for dy in 0..ri {
                let py = by + dy;
                if py < y || py >= y + h {
                    continue;
                }
                for dx in 0..ri {
                    let px = bx + dx;
                    if px < x || px >= x + w {
                        continue;
                    }
                    let dist =
                        ((px as f32 + 0.5 - cx).powi(2) + (py as f32 + 0.5 - cy).powi(2)).sqrt();
                    let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        let alpha = (cov * 255.0).round() as u8;
                        self.blend_pixel(px, py, color, alpha);
                    }
                }
            }
        }
    }

    pub fn draw_circle_stroke(&mut self, cx: i32, cy: i32, radius: f32, stroke_w: f32, color: u8) {
        if radius <= 0.0 || stroke_w <= 0.0 {
            return;
        }
        let half = stroke_w * 0.5;
        let outer = radius + half + 1.0;
        let inner = (radius - half - 1.0).max(0.0);
        let pad = outer.ceil() as i32;
        let fcx = cx as f32 + 0.5;
        let fcy = cy as f32 + 0.5;
        for py in (cy - pad)..=(cy + pad) {
            for px in (cx - pad)..=(cx + pad) {
                let dx = px as f32 + 0.5 - fcx;
                let dy = py as f32 + 0.5 - fcy;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist > outer || dist < inner {
                    continue;
                }
                let ring_dist = (dist - radius).abs();
                let cov = (half + 0.5 - ring_dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let alpha = (cov * 255.0).round() as u8;
                    self.blend_pixel(px, py, color, alpha);
                }
            }
        }
    }

    pub fn blit_y8(&mut self, dst_x: i32, dst_y: i32, src: &[u8], src_w: i32, src_h: i32) {
        if src_w <= 0 || src_h <= 0 {
            return;
        }
        let sw = src_w as usize;
        let sh = src_h as usize;
        if src.len() < sw * sh {
            return;
        }
        for sy in 0..sh {
            let dy = dst_y + sy as i32;
            if dy < 0 || dy >= self.height as i32 {
                continue;
            }
            let src_row_start = sy * sw;
            let dst_row_start = dy as usize * self.width;
            for sx in 0..sw {
                let dx = dst_x + sx as i32;
                if dx >= 0 && dx < self.width as i32 {
                    self.pixels[dst_row_start + dx as usize] = src[src_row_start + sx];
                }
            }
        }
    }

    pub fn draw_hline(&mut self, x: i32, y: i32, w: i32, thickness: i32, color: u8) {
        self.fill_rect(x, y, w, thickness, color);
    }

    pub fn fill_triangle_right(&mut self, cx: i32, cy: i32, size: i32, color: u8) {
        if size <= 0 {
            return;
        }
        let half = size / 2;
        let w = (size * 3 / 4).max(4);
        let x0 = cx - w / 2;
        for dy in -half..=half {
            let len = ((w as f32) * (1.0 - (dy.abs() as f32) / (half.max(1) as f32)))
                .round()
                .max(1.0) as i32;
            self.fill_rect(x0, cy + dy, len, 1, color);
        }
    }

    pub fn fill_triangle_down(&mut self, cx: i32, cy: i32, size: i32, color: u8) {
        if size <= 0 {
            return;
        }
        let h = (size * 3 / 4).max(4);
        let y0 = cy - h / 2;
        for row in 0..h {
            let len = ((size as f32) * (1.0 - (row as f32) / (h.max(1) as f32)))
                .round()
                .max(1.0) as i32;
            self.fill_rect(cx - len / 2, y0 + row, len, 1, color);
        }
    }

    pub fn draw_rect_border(&mut self, x: i32, y: i32, w: i32, h: i32, t: i32, color: u8) {
        if t <= 0 || w <= 0 || h <= 0 {
            return;
        }
        self.fill_rect(x, y, w, t, color);
        self.fill_rect(x, y + h - t, w, t, color);
        self.fill_rect(x, y, t, h, color);
        self.fill_rect(x + w - t, y, t, h, color);
    }

    pub fn draw_text_line(
        &mut self,
        fonts: &FontSet,
        x: i32,
        y: i32,
        text: &str,
        size: f32,
        color: u8,
    ) -> i32 {
        self.draw_text_line_mode(fonts, x, y, text, size, color, 0)
    }

    pub fn draw_text_line_bold(
        &mut self,
        fonts: &FontSet,
        x: i32,
        y: i32,
        text: &str,
        size: f32,
        color: u8,
    ) -> i32 {
        let end = self.draw_text_line_mode(fonts, x, y, text, size, color, 1);
        // Subtle faux-bold pass only if system bold TTF is absent
        if !fonts.has_bold() {
            self.draw_text_line_mode(fonts, x + 1, y, text, size, color, 0);
        }
        end
    }

    pub fn draw_text_line_italic(
        &mut self,
        fonts: &FontSet,
        x: i32,
        y: i32,
        text: &str,
        size: f32,
        color: u8,
    ) -> i32 {
        self.draw_text_line_mode(fonts, x, y, text, size, color, 2)
    }

    fn draw_text_line_mode(
        &mut self,
        fonts: &FontSet,
        x: i32,
        y: i32,
        text: &str,
        size: f32,
        color: u8,
        style: u8,
    ) -> i32 {
        let scale = PxScale::from(size);
        let (ascent, _) = fonts.line_metrics(size);
        let baseline = y as f32 + ascent;
        let mut cursor_x = x as f32;

        for ch in text.chars() {
            let (font, gid) = fonts.pick_font_ref_mode(ch, style);
            let scaled = font.as_scaled(scale);
            let glyph = gid.with_scale_and_position(scale, point(cursor_x, baseline));
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let ox = bounds.min.x.floor() as i32;
                let oy = bounds.min.y.floor() as i32;
                outlined.draw(|gx, gy, cov| {
                    let alpha = (cov.clamp(0.0, 1.0) * 255.0).round() as u8;
                    if alpha > 0 {
                        self.blend_pixel(ox + gx as i32, oy + gy as i32, color, alpha);
                    }
                });
            }
            cursor_x += scaled.h_advance(gid);
        }

        cursor_x.round() as i32
    }

    pub fn draw_rich_line(
        &mut self,
        fonts: &FontSet,
        x: i32,
        y: i32,
        spans: &[TextSpan],
        size: f32,
    ) -> i32 {
        let mut cursor_x = x;
        for span in spans {
            cursor_x = if span.bold {
                self.draw_text_line_bold(fonts, cursor_x, y, &span.text, size, span.color)
            } else {
                self.draw_text_line(fonts, cursor_x, y, &span.text, size, span.color)
            };
        }
        cursor_x
    }

    pub fn draw_text_centered(
        &mut self,
        fonts: &FontSet,
        rect_x: i32,
        rect_y: i32,
        rect_w: i32,
        rect_h: i32,
        text: &str,
        size: f32,
        color: u8,
    ) {
        let text_w = fonts.measure_text(text, size);
        let (ascent, _) = fonts.line_metrics(size);
        let draw_x = rect_x + ((rect_w as f32 - text_w) * 0.5).round() as i32;
        let draw_y = rect_y + ((rect_h as f32 - ascent * 1.15) * 0.5).round() as i32;
        self.draw_text_line(fonts, draw_x, draw_y, text, size, color);
    }

    pub fn draw_text_centered_bold(
        &mut self,
        fonts: &FontSet,
        rect_x: i32,
        rect_y: i32,
        rect_w: i32,
        rect_h: i32,
        text: &str,
        size: f32,
        color: u8,
    ) {
        let text_w = fonts.measure_text_styled(text, size, true);
        let (ascent, _) = fonts.line_metrics(size);
        let draw_x = rect_x + ((rect_w as f32 - text_w) * 0.5).round() as i32;
        let draw_y = rect_y + ((rect_h as f32 - ascent * 1.15) * 0.5).round() as i32;
        self.draw_text_line_bold(fonts, draw_x, draw_y, text, size, color);
    }
}

fn is_break_before_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF
    )
}

pub fn wrap_paragraph_lines<F>(measure: F, paragraph: &str, max_w: f32) -> Vec<String>
where
    F: Fn(&str) -> f32,
{
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_w = 0.0f32;

    let chars: Vec<char> = paragraph.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        let mut token = String::new();
        if ch.is_whitespace() || is_break_before_cjk(ch) {
            token.push(ch);
            i += 1;
        } else {
            while i < chars.len() && !chars[i].is_whitespace() && !is_break_before_cjk(chars[i]) {
                token.push(chars[i]);
                i += 1;
            }
        }

        let token_w = measure(&token);
        if current.is_empty() && token.trim().is_empty() {
            continue;
        }
        if !current.is_empty() && current_w + token_w > max_w {
            lines.push(current.trim_end().to_string());
            current.clear();
            current_w = 0.0;
            if token.trim().is_empty() {
                continue;
            }
        }

        if token_w > max_w && token.chars().count() > 1 {
            let mut single = [0u8; 4];
            for t_ch in token.chars() {
                let s = t_ch.encode_utf8(&mut single);
                let cw = measure(s);
                if !current.is_empty() && current_w + cw > max_w {
                    lines.push(current.trim_end().to_string());
                    current.clear();
                    current_w = 0.0;
                }
                current.push(t_ch);
                current_w += cw;
            }
        } else {
            current.push_str(&token);
            current_w += token_w;
        }
    }

    if !current.trim().is_empty() {
        lines.push(current.trim_end().to_string());
    }
    lines
}

/// Wraps styled spans across lines while preserving bold/color attributes.
pub fn wrap_rich_spans(
    fonts: &FontSet,
    spans: &[TextSpan],
    size: f32,
    max_w: f32,
) -> Vec<Vec<TextSpan>> {
    let mut lines: Vec<Vec<TextSpan>> = Vec::new();
    let mut cur_line: Vec<TextSpan> = Vec::new();
    let mut cur_w = 0.0f32;

    let push_seg = |line: &mut Vec<TextSpan>, text: &str, bold: bool, color: u8| {
        if text.is_empty() {
            return;
        }
        if let Some(last) = line.last_mut() {
            if last.bold == bold && last.color == color {
                last.text.push_str(text);
                return;
            }
        }
        line.push(TextSpan {
            text: text.to_string(),
            bold,
            color,
        });
    };

    for span in spans {
        let chars: Vec<char> = span.text.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let ch = chars[i];
            if ch == '\n' {
                lines.push(std::mem::take(&mut cur_line));
                cur_w = 0.0;
                i += 1;
                continue;
            }
            let mut token = String::new();
            if ch.is_whitespace() || is_break_before_cjk(ch) {
                token.push(ch);
                i += 1;
            } else {
                while i < chars.len()
                    && chars[i] != '\n'
                    && !chars[i].is_whitespace()
                    && !is_break_before_cjk(chars[i])
                {
                    token.push(chars[i]);
                    i += 1;
                }
            }

            let tw = fonts.measure_text_styled(&token, size, span.bold);
            if cur_line.is_empty() && token.trim().is_empty() {
                continue;
            }
            if !cur_line.is_empty() && cur_w + tw > max_w {
                lines.push(std::mem::take(&mut cur_line));
                cur_w = 0.0;
                if token.trim().is_empty() {
                    continue;
                }
            }

            if tw > max_w && token.chars().count() > 1 {
                for tc in token.chars() {
                    let cw = fonts.char_advance_styled(tc, size, span.bold);
                    if !cur_line.is_empty() && cur_w + cw > max_w {
                        lines.push(std::mem::take(&mut cur_line));
                        cur_w = 0.0;
                    }
                    let mut buf = [0u8; 4];
                    push_seg(
                        &mut cur_line,
                        tc.encode_utf8(&mut buf),
                        span.bold,
                        span.color,
                    );
                    cur_w += cw;
                }
            } else {
                push_seg(&mut cur_line, &token, span.bold, span.color);
                cur_w += tw;
            }
        }
    }

    if !cur_line.is_empty() {
        lines.push(cur_line);
    }
    lines
}
