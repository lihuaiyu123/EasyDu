#[cfg(target_os = "linux")]
mod platform {
    extern "C" {
        fn easydu_fb_open(width: *mut i32, height: *mut i32) -> i32;
        fn easydu_fb_draw_y8(buf: *const u8, width: i32, height: i32, flashing: i32) -> i32;
        fn easydu_fb_draw_y8_region(
            buf: *const u8,
            width: i32,
            height: i32,
            top_y: i32,
            region_h: i32,
            flashing: i32,
        ) -> i32;
        fn easydu_fb_draw_y8_region_fast(
            buf: *const u8,
            width: i32,
            height: i32,
            top_y: i32,
            region_h: i32,
        ) -> i32;
        fn easydu_fb_close();
    }

    pub struct Framebuffer {
        width: usize,
        height: usize,
    }

    impl Framebuffer {
        pub fn open() -> Result<Self, String> {
            let mut w: i32 = 0;
            let mut h: i32 = 0;
            let rc = unsafe { easydu_fb_open(&mut w, &mut h) };
            if rc != 0 || w <= 0 || h <= 0 {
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

        pub fn draw_y8(
            &mut self,
            buf: &[u8],
            width: usize,
            height: usize,
            flashing: bool,
        ) -> Result<(), String> {
            if buf.len() != width * height {
                return Err(format!(
                    "framebuffer buffer length mismatch: got {}, expected {}",
                    buf.len(),
                    width * height
                ));
            }
            let rc = unsafe {
                easydu_fb_draw_y8(buf.as_ptr(), width as i32, height as i32, i32::from(flashing))
            };
            if rc != 0 {
                return Err(format!("easydu_fb_draw_y8 failed (rc={rc})"));
            }
            Ok(())
        }

        pub fn draw_y8_region(
            &mut self,
            buf: &[u8],
            width: usize,
            height: usize,
            top_y: i32,
            region_h: i32,
            flashing: bool,
        ) -> Result<(), String> {
            if buf.len() != width * height {
                return Err(format!(
                    "framebuffer buffer length mismatch: got {}, expected {}",
                    buf.len(),
                    width * height
                ));
            }
            let rc = unsafe {
                easydu_fb_draw_y8_region(
                    buf.as_ptr(),
                    width as i32,
                    height as i32,
                    top_y,
                    region_h,
                    i32::from(flashing),
                )
            };
            if rc != 0 {
                return Err(format!("easydu_fb_draw_y8_region failed (rc={rc})"));
            }
            Ok(())
        }

        pub fn draw_y8_region_fast(
            &mut self,
            buf: &[u8],
            width: usize,
            height: usize,
            top_y: i32,
            region_h: i32,
        ) -> Result<(), String> {
            if buf.len() != width * height {
                return Err(format!(
                    "framebuffer buffer length mismatch: got {}, expected {}",
                    buf.len(),
                    width * height
                ));
            }
            let rc = unsafe {
                easydu_fb_draw_y8_region_fast(
                    buf.as_ptr(),
                    width as i32,
                    height as i32,
                    top_y,
                    region_h,
                )
            };
            if rc != 0 {
                return Err(format!("easydu_fb_draw_y8_region_fast failed (rc={rc})"));
            }
            Ok(())
        }
    }

    impl Drop for Framebuffer {
        fn drop(&mut self) {
            unsafe {
                easydu_fb_close();
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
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

        pub fn draw_y8(
            &mut self,
            _buf: &[u8],
            _width: usize,
            _height: usize,
            _flashing: bool,
        ) -> Result<(), String> {
            Err("FBInk framebuffer is only available on Linux".to_string())
        }

        pub fn draw_y8_region(
            &mut self,
            _buf: &[u8],
            _width: usize,
            _height: usize,
            _top_y: i32,
            _region_h: i32,
            _flashing: bool,
        ) -> Result<(), String> {
            Err("FBInk framebuffer is only available on Linux".to_string())
        }

        pub fn draw_y8_region_fast(
            &mut self,
            _buf: &[u8],
            _width: usize,
            _height: usize,
            _top_y: i32,
            _region_h: i32,
        ) -> Result<(), String> {
            Err("FBInk framebuffer is only available on Linux".to_string())
        }
    }
}

pub use platform::Framebuffer;
