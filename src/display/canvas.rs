use ab_glyph::{point, Font, FontRef, GlyphId, PxScale, ScaleFont};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::os::unix::io::AsRawFd;
use std::ptr;
use std::slice;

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
        // Validate header only; ab_glyph parses glyphs lazily with near-zero RAM.
        FontRef::try_from_slice(mmap.as_slice())
            .map_err(|e| format!("invalid font {path}: {e}"))?;
        Ok(Self { mmap })
    }

    #[inline]
    fn font_ref(&self) -> FontRef<'_> {
        // Already validated in `open`.
        FontRef::try_from_slice(self.mmap.as_slice()).expect("validated font mmap")
    }
}

pub struct FontSet {
    latin: MmapFont,
    cjk: Option<MmapFont>,
    advance_cache: RefCell<HashMap<(char, u16), f32>>,
}

impl FontSet {
    pub fn from_system_paths(latin_paths: &[&str], cjk_paths: &[&str]) -> Result<Self, String> {
        let mut latin_font = None;
        for path in latin_paths {
            match MmapFont::open(path) {
                Ok(f) => {
                    eprintln!("[easydu] mmapped latin font: {path}");
                    latin_font = Some(f);
                    break;
                }
                Err(err) => eprintln!("[easydu] skip latin font {path}: {err}"),
            }
        }
        let latin = latin_font
            .ok_or_else(|| format!("no usable latin font found in {:?}", latin_paths))?;

        let mut cjk_font = None;
        for path in cjk_paths {
            match MmapFont::open(path) {
                Ok(f) => {
                    eprintln!("[easydu] mmapped cjk font: {path}");
                    cjk_font = Some(f);
                    break;
                }
                Err(err) => eprintln!("[easydu] skip cjk font {path}: {err}"),
            }
        }
        if cjk_font.is_none() {
            eprintln!("[easydu] warning: no CJK font found; falling back to latin font");
        }

        Ok(Self {
            latin,
            cjk: cjk_font,
            advance_cache: RefCell::new(HashMap::new()),
        })
    }

    fn pick_font_ref(&self, ch: char) -> (FontRef<'_>, GlyphId) {
        let latin = self.latin.font_ref();
        let latin_gid = latin.glyph_id(ch);
        if ch.is_ascii() && latin_gid != GlyphId(0) {
            return (latin, latin_gid);
        }
        if let Some(ref cjk_mmap) = self.cjk {
            let cjk = cjk_mmap.font_ref();
            let cjk_gid = cjk.glyph_id(ch);
            if cjk_gid != GlyphId(0) {
                return (cjk, cjk_gid);
            }
        }
        if latin_gid != GlyphId(0) {
            (latin, latin_gid)
        } else if let Some(ref cjk_mmap) = self.cjk {
            let cjk = cjk_mmap.font_ref();
            let gid = cjk.glyph_id(ch);
            (cjk, gid)
        } else {
            (latin, latin_gid)
        }
    }

    #[inline]
    pub fn char_advance(&self, ch: char, size: f32) -> f32 {
        let key = (ch, (size * 10.0).round() as u16);
        if let Some(&w) = self.advance_cache.borrow().get(&key) {
            return w;
        }
        let scale = PxScale::from(size);
        let (font, gid) = self.pick_font_ref(ch);
        let w = font.as_scaled(scale).h_advance(gid);
        let mut cache = self.advance_cache.borrow_mut();
        if cache.len() > 8192 {
            cache.clear();
        }
        cache.insert(key, w);
        w
    }

    pub fn measure_text(&self, text: &str, size: f32) -> f32 {
        let mut width = 0.0f32;
        for ch in text.chars() {
            width += self.char_advance(ch, size);
        }
        width
    }

    pub fn line_metrics(&self, size: f32) -> (f32, f32) {
        let latin = self.latin.font_ref();
        let scaled = latin.as_scaled(PxScale::from(size));
        (scaled.ascent(), scaled.height() + scaled.line_gap())
    }

    /// Truncates text with `…` so it fits within `max_w`.
    pub fn truncate_text(&self, text: &str, size: f32, max_w: f32) -> String {
        if self.measure_text(text, size) <= max_w {
            return text.to_string();
        }
        let ellipsis = "…";
        let ellipsis_w = self.measure_text(ellipsis, size);
        let limit = (max_w - ellipsis_w).max(0.0);
        let mut out = String::new();
        let mut w = 0.0f32;
        for ch in text.chars() {
            let cw = self.char_advance(ch, size);
            if w + cw > limit {
                break;
            }
            out.push(ch);
            w += cw;
        }
        out.push_str(ellipsis);
        out
    }
}

pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![255u8; width * height],
        }
    }

    pub fn clear(&mut self, color: u8) {
        self.pixels.fill(color);
    }

    #[inline]
    fn blend_pixel(&mut self, x: i32, y: i32, color: u8, coverage: u8) {
        if x < 0 || y < 0 || coverage == 0 {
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
        let y0 = y.max(0) as usize;
        let x1 = (x + w).min(self.width as i32).max(0) as usize;
        let y1 = (y + h).min(self.height as i32).max(0) as usize;
        for row in y0..y1 {
            let start = row * self.width + x0;
            let end = row * self.width + x1;
            self.pixels[start..end].fill(color);
        }
    }

    pub fn draw_hline(&mut self, x: i32, y: i32, w: i32, thickness: i32, color: u8) {
        self.fill_rect(x, y, w, thickness, color);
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

    /// Draws a single line of text with top-left at `(x, y)`.
    /// Returns the ending X coordinate.
    pub fn draw_text_line(
        &mut self,
        fonts: &FontSet,
        x: i32,
        y: i32,
        text: &str,
        size: f32,
        color: u8,
    ) -> i32 {
        let scale = PxScale::from(size);
        let (ascent, _) = fonts.line_metrics(size);
        let baseline = y as f32 + ascent;
        let mut cursor_x = x as f32;

        for ch in text.chars() {
            let (font, gid) = fonts.pick_font_ref(ch);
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
}

fn is_break_before_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF
    )
}

/// Tokenizes text so English words wrap cleanly together while CJK wraps per character.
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
