#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    Tap { x: i32, y: i32 },
    /// 按住 >= 450 ms 且位移 < 40 px 时立即触发进入选词态
    LongPress { x: i32, y: i32 },
    /// 长按触发后手指移动或停留在底边触发跨页续选
    HoldMove { x: i32, y: i32 },
    /// 长按触发后松手
    HoldEnd { x: i32, y: i32 },
    /// 纵向拖动中（实时跟手滚动；dy > 0 表示手指向下移动）
    VerticalDrag {
        start_x: i32,
        x: i32,
        y: i32,
        dy: i32,
    },
    /// 纵向拖动结束
    VerticalDragEnd,
    /// 向左滑: 下一页
    SwipeLeft,
    /// 向右滑: 上一页
    SwipeRight,
    /// 向上滑: 卡片内容向下滚动
    SwipeUp,
    /// 向下滑: 卡片内容向上滚动
    SwipeDown,
    /// 上键 (KEY_PAGEUP = 104): 上一页 / 回退
    KeyPrevPage,
    /// 下键 (KEY_PAGEDOWN = 109): 下一页
    KeyNextPage,
    /// 重力感应竖屏 180° 切换（不含横屏）
    OrientationChanged { upside_down: bool },
}

pub(crate) const EV_ABS_CODE: u16 = 0x03;
pub(crate) const ABS_PRESSURE_CODE: u16 = 0x18;
pub(crate) const OASIS_ORIENT_PORTRAIT_UP: i32 = 15;
pub(crate) const OASIS_ORIENT_PORTRAIT_DOWN: i32 = 16;
pub(crate) const KEY_PAGEUP_CODE: u16 = 104;
pub(crate) const KEY_PAGEDOWN_CODE: u16 = 109;

/// Decodes Kindle Oasis `bma_interrupt` portrait events; ignores landscape (17/18).
pub(crate) fn decode_oasis_portrait_orientation(
    ev_type: u16,
    ev_code: u16,
    ev_value: i32,
) -> Option<bool> {
    if ev_type != EV_ABS_CODE || ev_code != ABS_PRESSURE_CODE {
        return None;
    }
    match ev_value {
        OASIS_ORIENT_PORTRAIT_UP => Some(false),
        OASIS_ORIENT_PORTRAIT_DOWN => Some(true),
        _ => None,
    }
}

pub(crate) fn transform_point_180(
    x: i32,
    y: i32,
    screen_w: i32,
    screen_h: i32,
    rotated_180: bool,
) -> (i32, i32) {
    if rotated_180 && screen_w > 0 && screen_h > 0 {
        (
            (screen_w - 1 - x).clamp(0, screen_w - 1),
            (screen_h - 1 - y).clamp(0, screen_h - 1),
        )
    } else {
        (x, y)
    }
}

pub(crate) fn map_page_key(code: u16, rotated_180: bool) -> Option<InputEvent> {
    match code {
        KEY_PAGEUP_CODE => Some(if rotated_180 {
            InputEvent::KeyNextPage
        } else {
            InputEvent::KeyPrevPage
        }),
        KEY_PAGEDOWN_CODE => Some(if rotated_180 {
            InputEvent::KeyPrevPage
        } else {
            InputEvent::KeyNextPage
        }),
        _ => None,
    }
}

/// Release classification thresholds (px / ms).
pub(crate) const SWIPE_MIN_PX: i32 = 80;
pub(crate) const VSWIPE_MIN_PX: i32 = 50;
pub(crate) const LONG_PRESS_MAX_MOVE_PX: i32 = 40;
pub(crate) const LONG_PRESS_MIN_MS: u128 = 450;
/// A tap must stay near its press point; drift beyond this is a
/// dead zone (no event) instead of a tap at the release point.
pub(crate) const TAP_MAX_MOVE_PX: i32 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReleaseKind {
    Tap,
    LongPress,
    SwipeLeft,
    SwipeRight,
    SwipeUp,
    SwipeDown,
    None,
}

pub(crate) fn classify_release(dx: i32, dy: i32, held_ms: u128) -> ReleaseKind {
    if dx.abs() >= SWIPE_MIN_PX && dx.abs() > dy.abs() {
        if dx < 0 {
            ReleaseKind::SwipeLeft
        } else {
            ReleaseKind::SwipeRight
        }
    } else if dy.abs() >= VSWIPE_MIN_PX && dy.abs() > dx.abs() {
        if dy < 0 {
            ReleaseKind::SwipeUp
        } else {
            ReleaseKind::SwipeDown
        }
    } else if held_ms >= LONG_PRESS_MIN_MS
        && dx.abs() < LONG_PRESS_MAX_MOVE_PX
        && dy.abs() < LONG_PRESS_MAX_MOVE_PX
    {
        ReleaseKind::LongPress
    } else if dx.abs() <= TAP_MAX_MOVE_PX && dy.abs() <= TAP_MAX_MOVE_PX {
        ReleaseKind::Tap
    } else {
        ReleaseKind::None
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{
        classify_release, decode_oasis_portrait_orientation, map_page_key, transform_point_180,
        InputEvent, ReleaseKind, LONG_PRESS_MAX_MOVE_PX,
    };
    use std::collections::VecDeque;
    use std::ffi::CStr;
    use std::fs::{File, OpenOptions};
    use std::io::Read;
    use std::mem;
    use std::os::unix::io::AsRawFd;
    use std::time::{Duration, Instant};

    const EV_SYN: u16 = 0x00;
    const EV_KEY: u16 = 0x01;
    const EV_ABS: u16 = 0x03;

    const SYN_REPORT: u16 = 0;
    const SYN_DROPPED: u16 = 3;

    const KEY_PAGEUP: u16 = 104;
    const KEY_PAGEDOWN: u16 = 109;
    const BTN_TOUCH: u16 = 330;

    const ABS_MT_SLOT: u16 = 0x2f;
    const ABS_MT_POSITION_X: u16 = 0x35;
    const ABS_MT_POSITION_Y: u16 = 0x36;
    const ABS_MT_TRACKING_ID: u16 = 0x39;

    const MAX_SLOTS: usize = 10;
    const LONG_PRESS_MIN_DURATION: Duration = Duration::from_millis(450);
    const HOLD_MOVE_MIN_PX: i32 = 12;
    const HOLD_MOVE_THROTTLE: Duration = Duration::from_millis(40);
    const VDRAG_START_PX: i32 = 20;
    const VDRAG_MIN_STEP_PX: i32 = 8;
    const VDRAG_THROTTLE: Duration = Duration::from_millis(150);

    const IOC_WRITE: libc::c_ulong = 1;
    const IOC_READ: libc::c_ulong = 2;

    const fn ioc(dir: libc::c_ulong, ty: u8, nr: u8, size: usize) -> libc::c_ulong {
        (dir << 30)
            | ((size as libc::c_ulong) << 16)
            | ((ty as libc::c_ulong) << 8)
            | (nr as libc::c_ulong)
    }

    const fn eviocgname(len: usize) -> libc::c_ulong {
        ioc(IOC_READ, b'E', 0x06, len)
    }

    const fn eviocgbit(ev: u8, len: usize) -> libc::c_ulong {
        ioc(IOC_READ, b'E', 0x20 + ev, len)
    }

    const fn eviocgabs(axis: u8) -> libc::c_ulong {
        ioc(IOC_READ, b'E', 0x40 + axis, mem::size_of::<InputAbsInfo>())
    }

    const fn eviocgrab() -> libc::c_ulong {
        ioc(IOC_WRITE, b'E', 0x90, mem::size_of::<libc::c_int>())
    }

    /// Matches Linux 4.1.15 armv7l kernel `struct input_event` (strictly 16 bytes,
    /// NOT musl 1.2's 64-bit `time_t`).
    #[repr(C)]
    #[derive(Copy, Clone)]
    struct RawInputEvent {
        tv_sec: i32,
        tv_usec: i32,
        type_: u16,
        code: u16,
        value: i32,
    }

    const _: () = assert!(mem::size_of::<RawInputEvent>() == 16);

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    struct InputAbsInfo {
        value: i32,
        minimum: i32,
        maximum: i32,
        fuzz: i32,
        flat: i32,
        resolution: i32,
    }

    #[derive(Clone, Copy)]
    struct AbsRange {
        min: i32,
        max: i32,
    }

    impl AbsRange {
        fn scale(self, raw: i32, target: i32) -> i32 {
            if self.max <= self.min || target <= 1 {
                return raw.clamp(0, target.saturating_sub(1));
            }
            let clamped = raw.clamp(self.min, self.max) as i64;
            let span = (self.max - self.min) as i64;
            (((clamped - self.min as i64) * (target - 1) as i64) / span) as i32
        }
    }

    #[derive(Default, Clone, Copy)]
    struct SlotState {
        active: bool,
        has_x: bool,
        has_y: bool,
        has_start_x: bool,
        has_start_y: bool,
        start_x: i32,
        start_y: i32,
        x: i32,
        y: i32,
        down_at: Option<Instant>,
        pending_release: bool,
        long_press_fired: bool,
        last_hold_x: i32,
        last_hold_y: i32,
        last_hold_emit: Option<Instant>,
        vdrag_active: bool,
        last_drag_y: i32,
        last_drag_emit: Option<Instant>,
        ignored: bool,
    }

    struct TouchState {
        current_slot: i32,
        slots: [SlotState; MAX_SLOTS],
        x_range: AbsRange,
        y_range: AbsRange,
    }

    pub struct EvdevInput {
        touch_file: File,
        keys_file: Option<File>,
        gyro_file: Option<File>,
        rotated_180: bool,
        touch_state: TouchState,
        pending_events: VecDeque<InputEvent>,
        screen_w: i32,
        screen_h: i32,
    }

    fn test_bit(bits: &[u8], bit: u16) -> bool {
        let idx = (bit / 8) as usize;
        let mask = 1u8 << (bit % 8);
        bits.get(idx).map(|b| (b & mask) != 0).unwrap_or(false)
    }

    fn device_name(file: &File) -> String {
        let mut buf = [0u8; 128];
        let ret = unsafe {
            libc::ioctl(file.as_raw_fd(), eviocgname(buf.len()) as _, buf.as_mut_ptr())
        };
        if ret < 0 {
            return String::new();
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        CStr::from_bytes_with_nul(&buf[..=end.min(buf.len() - 1)])
            .ok()
            .and_then(|s| s.to_str().ok())
            .unwrap_or("")
            .to_string()
    }

    fn query_abs(file: &File, axis: u8, fallback_max: i32) -> AbsRange {
        let mut info = InputAbsInfo::default();
        let ret = unsafe { libc::ioctl(file.as_raw_fd(), eviocgabs(axis) as _, &mut info) };
        if ret == 0 && info.maximum > info.minimum {
            AbsRange {
                min: info.minimum,
                max: info.maximum,
            }
        } else {
            AbsRange {
                min: 0,
                max: fallback_max,
            }
        }
    }

    fn set_grab(file: &File, enable: bool) {
        let val: libc::c_int = if enable { 1 } else { 0 };
        let ret = unsafe { libc::ioctl(file.as_raw_fd(), eviocgrab() as _, val) };
        if ret != 0 {
            eprintln!(
                "[easydu] warning: EVIOCGRAB({val}) failed on fd {}",
                file.as_raw_fd()
            );
        }
    }

    impl EvdevInput {
        pub fn open(screen_w: i32, screen_h: i32) -> Result<Self, String> {
            let mut touch_file: Option<(File, String, AbsRange, AbsRange)> = None;
            let mut keys_file: Option<(File, String)> = None;
            let mut gyro_file: Option<(File, String)> = None;

            for idx in 0..24 {
                let path = format!("/dev/input/event{idx}");
                let Ok(file) = OpenOptions::new().read(true).open(&path) else {
                    continue;
                };
                let name = device_name(&file);

                if gyro_file.is_none() && name == "bma_interrupt" {
                    eprintln!("[easydu] gyro device: {path} ({name})");
                    gyro_file = Some((file, path));
                    continue;
                }

                let mut ev_bits = [0u8; 4];
                let ev_ok = unsafe {
                    libc::ioctl(
                        file.as_raw_fd(),
                        eviocgbit(0, ev_bits.len()) as _,
                        ev_bits.as_mut_ptr(),
                    )
                } >= 0;
                if !ev_ok {
                    continue;
                }

                if touch_file.is_none() && test_bit(&ev_bits, EV_ABS) {
                    let mut abs_bits = [0u8; 16];
                    let abs_ok = unsafe {
                        libc::ioctl(
                            file.as_raw_fd(),
                            eviocgbit(EV_ABS as u8, abs_bits.len()) as _,
                            abs_bits.as_mut_ptr(),
                        )
                    } >= 0;
                    if abs_ok && test_bit(&abs_bits, ABS_MT_POSITION_X) {
                        let xr = query_abs(&file, ABS_MT_POSITION_X as u8, screen_w - 1);
                        let yr = query_abs(&file, ABS_MT_POSITION_Y as u8, screen_h - 1);
                        eprintln!(
                            "[easydu] touch device: {path} ({name}) x=[{}..{}] y=[{}..{}]",
                            xr.min, xr.max, yr.min, yr.max
                        );
                        touch_file = Some((file, path, xr, yr));
                        continue;
                    }
                }

                if keys_file.is_none() && test_bit(&ev_bits, EV_KEY) {
                    let mut key_bits = [0u8; 32];
                    let key_ok = unsafe {
                        libc::ioctl(
                            file.as_raw_fd(),
                            eviocgbit(EV_KEY as u8, key_bits.len()) as _,
                            key_bits.as_mut_ptr(),
                        )
                    } >= 0;
                    if key_ok
                        && test_bit(&key_bits, KEY_PAGEUP)
                        && test_bit(&key_bits, KEY_PAGEDOWN)
                    {
                        eprintln!("[easydu] keys device: {path} ({name})");
                        keys_file = Some((file, path));
                    }
                }
            }

            let (touch, _, x_range, y_range) =
                touch_file.ok_or_else(|| "touchscreen evdev device not found".to_string())?;
            set_grab(&touch, true);

            let keys = keys_file.map(|(f, _)| {
                set_grab(&f, true);
                f
            });
            if keys.is_none() {
                eprintln!("[easydu] warning: physical page-turn key device not found");
            }
            let gyro = gyro_file.map(|(f, _)| f);
            if gyro.is_none() {
                eprintln!("[easydu] info: bma_interrupt gyro device not found");
            }

            Ok(Self {
                touch_file: touch,
                keys_file: keys,
                gyro_file: gyro,
                rotated_180: false,
                touch_state: TouchState {
                    current_slot: 0,
                    slots: [SlotState::default(); MAX_SLOTS],
                    x_range,
                    y_range,
                },
                pending_events: VecDeque::new(),
                screen_w,
                screen_h,
            })
        }

        fn check_long_press_and_timeout(&mut self) -> (Option<InputEvent>, libc::c_int) {
            let mut min_rem_ms: Option<i32> = None;
            for (idx, s) in self.touch_state.slots.iter_mut().enumerate() {
                if !s.active
                    || s.ignored
                    || s.pending_release
                    || s.long_press_fired
                    || s.vdrag_active
                    || !s.has_start_x
                    || !s.has_start_y
                {
                    continue;
                }
                if (s.x - s.start_x).abs() >= LONG_PRESS_MAX_MOVE_PX
                    || (s.y - s.start_y).abs() >= LONG_PRESS_MAX_MOVE_PX
                {
                    continue;
                }
                let Some(down_at) = s.down_at else {
                    continue;
                };
                let elapsed = down_at.elapsed();
                if elapsed >= LONG_PRESS_MIN_DURATION {
                    s.long_press_fired = true;
                    s.last_hold_x = s.start_x;
                    s.last_hold_y = s.start_y;
                    s.last_hold_emit = Some(Instant::now());
                    eprintln!(
                        "[easydu] long-press fired slot={idx} ({},{}) held={}ms",
                        s.start_x,
                        s.start_y,
                        elapsed.as_millis()
                    );
                    return (
                        Some(InputEvent::LongPress {
                            x: s.start_x,
                            y: s.start_y,
                        }),
                        0,
                    );
                }
                let rem = (LONG_PRESS_MIN_DURATION - elapsed).as_millis().max(1) as i32;
                min_rem_ms = Some(match min_rem_ms {
                    Some(cur) => cur.min(rem),
                    None => rem,
                });
            }
            (None, min_rem_ms.unwrap_or(-1))
        }

        #[allow(dead_code)]
        pub fn next_event(&mut self) -> Result<InputEvent, String> {
            loop {
                if let Some(ev) = self.next_event_timeout(Duration::from_secs(3600))? {
                    return Ok(ev);
                }
            }
        }

        pub fn next_event_timeout(
            &mut self,
            max_wait: Duration,
        ) -> Result<Option<InputEvent>, String> {
            if let Some(ev) = self.pending_events.pop_front() {
                return Ok(Some(ev));
            }

            let deadline = Instant::now() + max_wait;
            let mut fds = [
                libc::pollfd {
                    fd: self.touch_file.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.keys_file.as_ref().map(|f| f.as_raw_fd()).unwrap_or(-1),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.gyro_file.as_ref().map(|f| f.as_raw_fd()).unwrap_or(-1),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            let nfds: libc::nfds_t = 3;

            loop {
                let (lp_ev, lp_timeout_ms) = self.check_long_press_and_timeout();
                if let Some(ev) = lp_ev {
                    return Ok(Some(ev));
                }

                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    return Ok(None);
                }
                let rem_ms = rem.as_millis().min(i32::MAX as u128).max(1) as libc::c_int;
                let timeout_ms = if lp_timeout_ms < 0 {
                    rem_ms
                } else {
                    lp_timeout_ms.min(rem_ms)
                };

                let ret = unsafe { libc::poll(fds.as_mut_ptr(), nfds, timeout_ms) };
                if ret < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(format!("poll failed: {err}"));
                }
                if ret == 0 {
                    if Instant::now() >= deadline {
                        return Ok(None);
                    }
                    continue;
                }

                let err_mask = libc::POLLERR | libc::POLLHUP | libc::POLLNVAL;
                if (fds[0].revents & err_mask) != 0 && (fds[0].revents & libc::POLLIN) == 0 {
                    return Err(format!("touch device poll error (revents={:#x})", fds[0].revents));
                }
                if (fds[1].revents & err_mask) != 0 && (fds[1].revents & libc::POLLIN) == 0 {
                    eprintln!(
                        "[easydu] warning: keys device poll error (revents={:#x}), disabling keys",
                        fds[1].revents
                    );
                    self.keys_file = None;
                    fds[1].fd = -1;
                    fds[1].revents = 0;
                    continue;
                }
                if (fds[2].revents & err_mask) != 0 && (fds[2].revents & libc::POLLIN) == 0 {
                    eprintln!(
                        "[easydu] warning: gyro device poll error (revents={:#x}), disabling gyro",
                        fds[2].revents
                    );
                    self.gyro_file = None;
                    fds[2].fd = -1;
                    fds[2].revents = 0;
                    continue;
                }

                if (fds[2].revents & libc::POLLIN) != 0 {
                    if let Some(ev) = self.read_gyro_event()? {
                        return Ok(Some(ev));
                    }
                }
                if (fds[1].revents & libc::POLLIN) != 0 {
                    if let Some(ev) = self.read_key_event()? {
                        return Ok(Some(ev));
                    }
                }
                if (fds[0].revents & libc::POLLIN) != 0 {
                    self.read_touch_event()?;
                    // Drain immediately buffered touch events to coalesce stale HoldMove / VerticalDrag positions
                    for _ in 0..64 {
                        if let Some(ev) = self.pending_events.back() {
                            if !matches!(
                                ev,
                                InputEvent::HoldMove { .. } | InputEvent::VerticalDrag { .. }
                            ) {
                                break;
                            }
                        }
                        let ready = unsafe { libc::poll(&mut fds[0], 1, 0) };
                        if ready <= 0 || (fds[0].revents & libc::POLLIN) == 0 {
                            break;
                        }
                        self.read_touch_event()?;
                    }
                    if let Some(ev) = self.pending_events.pop_front() {
                        return Ok(Some(ev));
                    }
                }
            }
        }

        pub fn drain_stale(&mut self) {
            self.pending_events.clear();
            let mut touch_fd = libc::pollfd {
                fd: self.touch_file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            while unsafe { libc::poll(&mut touch_fd, 1, 0) } > 0
                && (touch_fd.revents & libc::POLLIN) != 0
            {
                if Self::read_raw(&mut self.touch_file).is_err() {
                    break;
                }
            }
            if let Some(ref mut kf) = self.keys_file {
                let mut key_fd = libc::pollfd {
                    fd: kf.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                while unsafe { libc::poll(&mut key_fd, 1, 0) } > 0
                    && (key_fd.revents & libc::POLLIN) != 0
                {
                    if Self::read_raw(kf).is_err() {
                        break;
                    }
                }
            }
            if let Some(ref mut gf) = self.gyro_file {
                let mut gyro_fd = libc::pollfd {
                    fd: gf.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                while unsafe { libc::poll(&mut gyro_fd, 1, 0) } > 0
                    && (gyro_fd.revents & libc::POLLIN) != 0
                {
                    if Self::read_raw(gf).is_err() {
                        break;
                    }
                }
            }
            for s in &mut self.touch_state.slots {
                *s = SlotState::default();
            }
        }

        fn read_raw(file: &mut File) -> Result<RawInputEvent, String> {
            let mut buf = [0u8; mem::size_of::<RawInputEvent>()];
            file.read_exact(&mut buf)
                .map_err(|e| format!("evdev read failed: {e}"))?;
            Ok(unsafe { mem::transmute_copy(&buf) })
        }

        fn read_gyro_event(&mut self) -> Result<Option<InputEvent>, String> {
            let Some(ref mut file) = self.gyro_file else {
                return Ok(None);
            };
            let ev = Self::read_raw(file)?;
            if let Some(upside_down) =
                decode_oasis_portrait_orientation(ev.type_, ev.code, ev.value)
            {
                if upside_down != self.rotated_180 {
                    self.rotated_180 = upside_down;
                    for s in &mut self.touch_state.slots {
                        *s = SlotState::default();
                    }
                    self.pending_events.clear();
                    eprintln!("[easydu] orientation changed: upside_down={upside_down}");
                    return Ok(Some(InputEvent::OrientationChanged { upside_down }));
                }
            }
            Ok(None)
        }

        fn read_key_event(&mut self) -> Result<Option<InputEvent>, String> {
            let Some(ref mut file) = self.keys_file else {
                return Ok(None);
            };
            let ev = Self::read_raw(file)?;
            if ev.type_ == EV_KEY && ev.value == 1 {
                return Ok(map_page_key(ev.code, self.rotated_180));
            }
            Ok(None)
        }

        fn read_touch_event(&mut self) -> Result<(), String> {
            let ev = Self::read_raw(&mut self.touch_file)?;
            let ts = &mut self.touch_state;
            match ev.type_ {
                EV_ABS => match ev.code {
                    ABS_MT_SLOT => {
                        ts.current_slot = ev.value;
                    }
                    ABS_MT_TRACKING_ID => {
                        if !(0..MAX_SLOTS as i32).contains(&ts.current_slot) {
                            return Ok(());
                        }
                        let s = &mut ts.slots[ts.current_slot as usize];
                        if ev.value >= 0 {
                            s.active = true;
                            s.has_start_x = false;
                            s.has_start_y = false;
                            s.down_at = Some(Instant::now());
                            s.pending_release = false;
                            s.long_press_fired = false;
                            s.last_hold_x = 0;
                            s.last_hold_y = 0;
                            s.last_hold_emit = None;
                            s.vdrag_active = false;
                            s.last_drag_y = 0;
                            s.last_drag_emit = None;
                            s.ignored = false;
                        } else if s.active {
                            s.pending_release = true;
                        }
                    }
                    ABS_MT_POSITION_X => {
                        if !(0..MAX_SLOTS as i32).contains(&ts.current_slot) {
                            return Ok(());
                        }
                        let s = &mut ts.slots[ts.current_slot as usize];
                        let raw_x = ts.x_range.scale(ev.value, self.screen_w);
                        let (x, _) =
                            transform_point_180(raw_x, 0, self.screen_w, self.screen_h, self.rotated_180);
                        s.x = x;
                        s.has_x = true;
                        if !s.has_start_x {
                            s.start_x = x;
                            s.has_start_x = true;
                        }
                    }
                    ABS_MT_POSITION_Y => {
                        if !(0..MAX_SLOTS as i32).contains(&ts.current_slot) {
                            return Ok(());
                        }
                        let s = &mut ts.slots[ts.current_slot as usize];
                        let raw_y = ts.y_range.scale(ev.value, self.screen_h);
                        let (_, y) =
                            transform_point_180(0, raw_y, self.screen_w, self.screen_h, self.rotated_180);
                        s.y = y;
                        s.has_y = true;
                        if !s.has_start_y {
                            s.start_y = y;
                            s.has_start_y = true;
                        }
                    }
                    _ => {}
                },
                EV_KEY if ev.code == BTN_TOUCH => {
                    if ev.value == 0 {
                        let any_pending = ts.slots.iter().any(|s| s.pending_release);
                        if !any_pending {
                            for s in ts.slots.iter_mut() {
                                if s.active {
                                    s.pending_release = true;
                                }
                            }
                        }
                    }
                }
                EV_SYN if ev.code == SYN_DROPPED => {
                    eprintln!("[easydu] touch SYN_DROPPED, resetting slots");
                    for s in ts.slots.iter_mut() {
                        if s.long_press_fired {
                            self.pending_events
                                .push_back(InputEvent::HoldEnd { x: s.x, y: s.y });
                        } else if s.vdrag_active {
                            self.pending_events.push_back(InputEvent::VerticalDragEnd);
                        }
                        *s = SlotState::default();
                    }
                }
                EV_SYN if ev.code == SYN_REPORT => {
                    // Fill missing start coords for MT Protocol B same-coordinate repeat presses.
                    for s in ts.slots.iter_mut() {
                        if s.active {
                            if !s.has_start_x && s.has_x {
                                s.start_x = s.x;
                                s.has_start_x = true;
                            }
                            if !s.has_start_y && s.has_y {
                                s.start_y = s.y;
                                s.has_start_y = true;
                            }
                        }
                    }
                    let active_gesture_slot = ts
                        .slots
                        .iter()
                        .position(|s| s.active && (s.long_press_fired || s.vdrag_active));
                    let mut suppress_other_slots = false;
                    for (idx, s) in ts.slots.iter_mut().enumerate() {
                        if !s.pending_release {
                            if s.ignored {
                                continue;
                            }
                            if s.active && s.long_press_fired && s.has_start_x && s.has_start_y {
                                let moved = (s.x - s.last_hold_x)
                                    .abs()
                                    .max((s.y - s.last_hold_y).abs());
                                let ready = s
                                    .last_hold_emit
                                    .map(|t| t.elapsed() >= HOLD_MOVE_THROTTLE)
                                    .unwrap_or(true);
                                if moved >= HOLD_MOVE_MIN_PX && ready {
                                    let hx = s.x;
                                    let hy = s.y;
                                    s.last_hold_x = hx;
                                    s.last_hold_y = hy;
                                    s.last_hold_emit = Some(Instant::now());
                                    if let Some(last @ InputEvent::HoldMove { .. }) =
                                        self.pending_events.back_mut()
                                    {
                                        *last = InputEvent::HoldMove { x: hx, y: hy };
                                    } else {
                                        self.pending_events
                                            .push_back(InputEvent::HoldMove { x: hx, y: hy });
                                    }
                                }
                            } else if s.active
                                && !s.long_press_fired
                                && s.has_start_x
                                && s.has_start_y
                            {
                                let dx = s.x - s.start_x;
                                let dy = s.y - s.start_y;
                                if !s.vdrag_active {
                                    if dy.abs() >= VDRAG_START_PX && dy.abs() > dx.abs() {
                                        s.vdrag_active = true;
                                        s.last_drag_y = s.y;
                                        s.last_drag_emit = Some(Instant::now());
                                        self.pending_events.push_back(InputEvent::VerticalDrag {
                                            start_x: s.start_x,
                                            x: s.x,
                                            y: s.y,
                                            dy,
                                        });
                                    }
                                } else {
                                    let inc_dy = s.y - s.last_drag_y;
                                    let ready = s
                                        .last_drag_emit
                                        .map(|t| t.elapsed() >= VDRAG_THROTTLE)
                                        .unwrap_or(true);
                                    if inc_dy.abs() >= VDRAG_MIN_STEP_PX && ready {
                                        let vx = s.x;
                                        let vy = s.y;
                                        s.last_drag_y = vy;
                                        s.last_drag_emit = Some(Instant::now());
                                        if let Some(InputEvent::VerticalDrag {
                                            x,
                                            y,
                                            dy: prev_dy,
                                            ..
                                        }) = self.pending_events.back_mut()
                                        {
                                            *x = vx;
                                            *y = vy;
                                            *prev_dy += inc_dy;
                                        } else {
                                            self.pending_events.push_back(
                                                InputEvent::VerticalDrag {
                                                    start_x: s.start_x,
                                                    x: vx,
                                                    y: vy,
                                                    dy: inc_dy,
                                                },
                                            );
                                        }
                                    }
                                }
                            }
                            continue;
                        }
                        let start_x = if s.has_start_x { s.start_x } else { s.x };
                        let start_y = if s.has_start_y { s.start_y } else { s.y };
                        let x = s.x;
                        let y = s.y;
                        let dx = x - start_x;
                        let dy = y - start_y;
                        let held = s
                            .down_at
                            .map(|t| t.elapsed())
                            .unwrap_or(Duration::ZERO);

                        let already_fired = s.long_press_fired;
                        let was_vdrag = s.vdrag_active;
                        let prev_drag_y = s.last_drag_y;
                        let was_ignored = s.ignored;
                        s.pending_release = false;
                        s.active = false;
                        s.has_start_x = false;
                        s.has_start_y = false;
                        s.down_at = None;
                        s.long_press_fired = false;
                        s.last_hold_x = 0;
                        s.last_hold_y = 0;
                        s.last_hold_emit = None;
                        s.vdrag_active = false;
                        s.last_drag_y = 0;
                        s.last_drag_emit = None;
                        s.ignored = false;

                        if was_ignored || suppress_other_slots {
                            continue;
                        }
                        if active_gesture_slot.is_some_and(|g| g != idx) {
                            // Never let a secondary palm/finger release steal or cancel
                            // an active long-press or vertical-drag gesture.
                            continue;
                        }

                        suppress_other_slots = true;

                        if already_fired {
                            eprintln!("[easydu] touch slot={idx} hold-end ({x},{y})");
                            self.pending_events
                                .push_back(InputEvent::HoldEnd { x, y });
                            continue;
                        }
                        if was_vdrag {
                            if y != prev_drag_y {
                                self.pending_events.push_back(InputEvent::VerticalDrag {
                                    start_x,
                                    x,
                                    y,
                                    dy: y - prev_drag_y,
                                });
                            }
                            eprintln!(
                                "[easydu] touch slot={idx} vdrag-end ({start_x},{start_y})->({x},{y}) dy={dy} held={}ms",
                                held.as_millis()
                            );
                            self.pending_events.push_back(InputEvent::VerticalDragEnd);
                            continue;
                        }

                        eprintln!(
                            "[easydu] touch slot={idx} ({start_x},{start_y})->({x},{y}) dx={dx} dy={dy} held={}ms",
                            held.as_millis()
                        );

                        // Tap/LongPress report the press point,
                        // not the release point; drifted releases
                        // in the dead zone emit nothing.
                        match classify_release(dx, dy, held.as_millis()) {
                            ReleaseKind::SwipeLeft => {
                                self.pending_events.push_back(InputEvent::SwipeLeft)
                            }
                            ReleaseKind::SwipeRight => {
                                self.pending_events.push_back(InputEvent::SwipeRight)
                            }
                            ReleaseKind::SwipeUp => {
                                self.pending_events.push_back(InputEvent::SwipeUp)
                            }
                            ReleaseKind::SwipeDown => {
                                self.pending_events.push_back(InputEvent::SwipeDown)
                            }
                            ReleaseKind::LongPress => self.pending_events.push_back(
                                InputEvent::LongPress { x: start_x, y: start_y },
                            ),
                            ReleaseKind::Tap => self.pending_events.push_back(InputEvent::Tap {
                                x: start_x,
                                y: start_y,
                            }),
                            ReleaseKind::None => {}
                        }
                    }
                    if suppress_other_slots {
                        for s in ts.slots.iter_mut() {
                            if s.active {
                                s.ignored = true;
                                s.vdrag_active = false;
                                s.long_press_fired = false;
                            }
                        }
                    }
                }
                _ => {}
            }
            Ok(())
        }
    }

    impl Drop for EvdevInput {
        fn drop(&mut self) {
            set_grab(&self.touch_file, false);
            if let Some(ref keys) = self.keys_file {
                set_grab(keys, false);
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use super::InputEvent;
    use std::time::Duration;

    pub struct EvdevInput;

    impl EvdevInput {
        pub fn open(_screen_w: i32, _screen_h: i32) -> Result<Self, String> {
            Err("evdev input is only available on Linux".to_string())
        }

        #[allow(dead_code)]
        pub fn next_event(&mut self) -> Result<InputEvent, String> {
            Err("evdev input is only available on Linux".to_string())
        }

        pub fn next_event_timeout(
            &mut self,
            _max_wait: Duration,
        ) -> Result<Option<InputEvent>, String> {
            Err("evdev input is only available on Linux".to_string())
        }

        pub fn drain_stale(&mut self) {}
    }
}

pub use platform::EvdevInput;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_classification_tap_dead_zone_and_swipes() {
        assert_eq!(classify_release(0, 0, 100), ReleaseKind::Tap);
        assert_eq!(classify_release(24, -24, 100), ReleaseKind::Tap);
        // Drifted release: dead zone, not a tap.
        assert_eq!(classify_release(25, 0, 100), ReleaseKind::None);
        assert_eq!(classify_release(60, 40, 100), ReleaseKind::None);
        assert_eq!(classify_release(0, 49, 100), ReleaseKind::None);
        // Long press and swipes keep their meaning.
        assert_eq!(classify_release(10, 10, 500), ReleaseKind::LongPress);
        assert_eq!(classify_release(10, 10, 449), ReleaseKind::Tap);
        assert_eq!(classify_release(-90, 10, 100), ReleaseKind::SwipeLeft);
        assert_eq!(classify_release(90, 10, 100), ReleaseKind::SwipeRight);
        assert_eq!(classify_release(10, -60, 100), ReleaseKind::SwipeUp);
        assert_eq!(classify_release(10, 60, 100), ReleaseKind::SwipeDown);
        // Held long but moved too far for long-press: dead zone.
        assert_eq!(classify_release(45, 0, 900), ReleaseKind::None);
    }

    #[test]
    fn oasis_portrait_orientation_decoding_ignores_landscape() {
        assert_eq!(
            decode_oasis_portrait_orientation(EV_ABS_CODE, ABS_PRESSURE_CODE, 15),
            Some(false)
        );
        assert_eq!(
            decode_oasis_portrait_orientation(EV_ABS_CODE, ABS_PRESSURE_CODE, 16),
            Some(true)
        );
        // Landscape left/right must be ignored.
        assert_eq!(
            decode_oasis_portrait_orientation(EV_ABS_CODE, ABS_PRESSURE_CODE, 17),
            None
        );
        assert_eq!(
            decode_oasis_portrait_orientation(EV_ABS_CODE, ABS_PRESSURE_CODE, 18),
            None
        );
        // Wrong event type or code must be ignored.
        assert_eq!(decode_oasis_portrait_orientation(0x01, ABS_PRESSURE_CODE, 15), None);
        assert_eq!(decode_oasis_portrait_orientation(EV_ABS_CODE, 0x35, 16), None);
    }

    #[test]
    fn transform_180_and_page_key_swap() {
        assert_eq!(transform_point_180(100, 200, 1264, 1680, false), (100, 200));
        assert_eq!(transform_point_180(0, 0, 1264, 1680, true), (1263, 1679));
        assert_eq!(transform_point_180(1263, 1679, 1264, 1680, true), (0, 0));
        assert_eq!(transform_point_180(100, 200, 1264, 1680, true), (1163, 1479));

        assert_eq!(map_page_key(KEY_PAGEUP_CODE, false), Some(InputEvent::KeyPrevPage));
        assert_eq!(map_page_key(KEY_PAGEDOWN_CODE, false), Some(InputEvent::KeyNextPage));
        assert_eq!(map_page_key(KEY_PAGEUP_CODE, true), Some(InputEvent::KeyNextPage));
        assert_eq!(map_page_key(KEY_PAGEDOWN_CODE, true), Some(InputEvent::KeyPrevPage));
        assert_eq!(map_page_key(999, true), None);
    }
}
