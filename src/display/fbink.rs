/// E-ink refresh waveform selection, shared with the C shim
/// (`third_party/fbink_shim.c` mode argument).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshMode {
    /// FBInk AUTO waveform, partial update, no flash.
    Auto,
    /// GC16 waveform on the refreshed region only, no black flash.
    /// Clean grayscale transitions (e.g. menu panels over covers)
    /// without flashing the whole screen.
    Gc16Partial,
    /// GC16 waveform with black flash (full clear of ghosting).
    Gc16Flash,
    /// GL16 waveform, partial update, no flash phase. WARNING:
    /// GL16 is a "from white to any" waveform (FBInk fbink.h);
    /// over non-white content (covers, menu text) it leaves the
    /// previous frame showing through, confirmed on device for
    /// menus. Do not use for menu transitions; GC16 partial is
    /// the any-to-any no-flash mode. Kept only for possible
    /// white-background text updates.
    #[allow(dead_code)]
    Gl16Partial,
    /// DU waveform: fast 1-bit (black/white only) partial update.
    /// Kept from the user-local refresh-mode set for slider-style
    /// feedback; grayscale content will posterize, so not for
    /// menus or covers.
    #[allow(dead_code)]
    Du,
    /// A2 waveform: fastest 1-bit partial update, most ghosting.
    /// Kept from the user-local refresh-mode set; unused so far.
    #[allow(dead_code)]
    A2,
}

impl RefreshMode {
    pub fn as_c_mode(self) -> i32 {
        match self {
            RefreshMode::Auto => 0,
            RefreshMode::Gc16Partial => 1,
            RefreshMode::Gc16Flash => 2,
            RefreshMode::Gl16Partial => 3,
            RefreshMode::Du => 4,
            RefreshMode::A2 => 5,
        }
    }

    pub fn from_flashing(flashing: bool) -> Self {
        if flashing {
            RefreshMode::Gc16Flash
        } else {
            RefreshMode::Auto
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::RefreshMode;

    extern "C" {
        fn easydu_fb_open(width: *mut i32, height: *mut i32) -> i32;
        fn easydu_fb_set_rotated_180(rotated: i32);
        fn easydu_fb_draw_y8_mode(buf: *const u8, width: i32, height: i32, mode: i32) -> i32;
        fn easydu_fb_draw_y8_region_mode(
            buf: *const u8,
            width: i32,
            height: i32,
            top_y: i32,
            region_h: i32,
            mode: i32,
        ) -> i32;
        fn easydu_fb_close();
    }

    use std::sync::atomic::{AtomicBool, Ordering};

    static FB_OPEN: AtomicBool = AtomicBool::new(false);

    pub struct Framebuffer {
        width: usize,
        height: usize,
    }

    impl Framebuffer {
        pub fn open() -> Result<Self, String> {
            if FB_OPEN
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return Err("framebuffer is already open".to_string());
            }
            let mut w: i32 = 0;
            let mut h: i32 = 0;
            let rc = unsafe { easydu_fb_open(&mut w, &mut h) };
            if rc != 0 || w <= 0 || h <= 0 {
                FB_OPEN.store(false, Ordering::SeqCst);
                return Err(format!("easydu_fb_open failed (rc={rc}, w={w}, h={h})"));
            }
            Ok(Self {
                width: w as usize,
                height: h as usize,
            })
        }

        pub fn width(&self) -> usize {
            self.width
        }

        pub fn height(&self) -> usize {
            self.height
        }

        pub fn set_rotated_180(&mut self, rotated: bool) {
            unsafe {
                easydu_fb_set_rotated_180(if rotated { 1 } else { 0 });
            }
        }

        fn check_len(&self, buf: &[u8], width: usize, height: usize) -> Result<(), String> {
            if width > self.width
                || height > self.height
                || width > i32::MAX as usize
                || height > i32::MAX as usize
            {
                return Err(format!(
                    "framebuffer draw dimensions {width}x{height} exceed {}x{}",
                    self.width, self.height
                ));
            }
            let expected = width
                .checked_mul(height)
                .ok_or_else(|| "framebuffer buffer size overflow".to_string())?;
            if buf.len() != expected {
                return Err(format!(
                    "framebuffer buffer length mismatch: got {}, expected {}",
                    buf.len(),
                    expected
                ));
            }
            Ok(())
        }

        pub fn draw_y8_mode(
            &mut self,
            buf: &[u8],
            width: usize,
            height: usize,
            mode: RefreshMode,
        ) -> Result<(), String> {
            self.check_len(buf, width, height)?;
            let rc = unsafe {
                easydu_fb_draw_y8_mode(buf.as_ptr(), width as i32, height as i32, mode.as_c_mode())
            };
            if rc != 0 {
                return Err(format!("easydu_fb_draw_y8_mode failed (rc={rc})"));
            }
            Ok(())
        }

        pub fn draw_y8(
            &mut self,
            buf: &[u8],
            width: usize,
            height: usize,
            flashing: bool,
        ) -> Result<(), String> {
            self.draw_y8_mode(buf, width, height, RefreshMode::from_flashing(flashing))
        }

        pub fn draw_y8_region_mode(
            &mut self,
            buf: &[u8],
            width: usize,
            height: usize,
            top_y: i32,
            region_h: i32,
            mode: RefreshMode,
        ) -> Result<(), String> {
            self.check_len(buf, width, height)?;
            let rc = unsafe {
                easydu_fb_draw_y8_region_mode(
                    buf.as_ptr(),
                    width as i32,
                    height as i32,
                    top_y,
                    region_h,
                    mode.as_c_mode(),
                )
            };
            if rc != 0 {
                return Err(format!("easydu_fb_draw_y8_region_mode failed (rc={rc})"));
            }
            Ok(())
        }

    }

    impl Drop for Framebuffer {
        fn drop(&mut self) {
            unsafe {
                easydu_fb_close();
            }
            FB_OPEN.store(false, Ordering::SeqCst);
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use super::RefreshMode;

    pub struct Framebuffer {
        width: usize,
        height: usize,
    }

    impl Framebuffer {
        pub fn open() -> Result<Self, String> {
            Err("FBInk framebuffer is only available on Linux".to_string())
        }

        pub fn width(&self) -> usize {
            self.width
        }

        pub fn height(&self) -> usize {
            self.height
        }

        #[allow(dead_code)]
        pub fn set_rotated_180(&mut self, _rotated: bool) {}

        pub fn draw_y8_mode(
            &mut self,
            _buf: &[u8],
            _width: usize,
            _height: usize,
            _mode: RefreshMode,
        ) -> Result<(), String> {
            Err("FBInk framebuffer is only available on Linux".to_string())
        }

        pub fn draw_y8(
            &mut self,
            _buf: &[u8],
            _width: usize,
            _height: usize,
            _flashing: bool,
        ) -> Result<(), String> {
            Err("FBInk framebuffer is only available on Linux".to_string())
        }

        pub fn draw_y8_region_mode(
            &mut self,
            _buf: &[u8],
            _width: usize,
            _height: usize,
            _top_y: i32,
            _region_h: i32,
            _mode: RefreshMode,
        ) -> Result<(), String> {
            Err("FBInk framebuffer is only available on Linux".to_string())
        }

    }
}

pub use platform::Framebuffer;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_mode_c_values_match_shim() {
        assert_eq!(RefreshMode::Auto.as_c_mode(), 0);
        assert_eq!(RefreshMode::Gc16Partial.as_c_mode(), 1);
        assert_eq!(RefreshMode::Gc16Flash.as_c_mode(), 2);
        assert_eq!(RefreshMode::Gl16Partial.as_c_mode(), 3);
        assert_eq!(RefreshMode::Du.as_c_mode(), 4);
        assert_eq!(RefreshMode::A2.as_c_mode(), 5);
        assert_eq!(RefreshMode::from_flashing(false), RefreshMode::Auto);
        assert_eq!(RefreshMode::from_flashing(true), RefreshMode::Gc16Flash);
    }
}
