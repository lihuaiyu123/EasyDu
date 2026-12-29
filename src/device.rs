use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const FRONTLIGHT_MIN: u8 = 0;
pub const FRONTLIGHT_MAX: u8 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalDateTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    /// 0 = Sunday, 1 = Monday, ..., 6 = Saturday
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
    /// 1-based day of year (1..=366)
    pub day_of_year: u32,
    pub days_in_year: u32,
}

impl LocalDateTime {
    #[cfg(test)]
    pub fn date_key(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    #[cfg(test)]
    pub fn weekday_zh(&self) -> &'static str {
        match self.weekday {
            0 => "星期日",
            1 => "星期一",
            2 => "星期二",
            3 => "星期三",
            4 => "星期四",
            5 => "星期五",
            6 => "星期六",
            _ => "",
        }
    }

    #[cfg(test)]
    pub fn days_remaining(&self) -> u32 {
        self.days_in_year.saturating_sub(self.day_of_year)
    }
}

pub fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

/// Howard Hinnant's civil_from_days algorithm.
/// Converts days since 1970-01-01 to (year, month 1..=12, day 1..=31).
pub fn civil_from_days(days_since_epoch: i64) -> (i32, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    (year, m as u32, d as u32)
}

pub fn datetime_from_unix(unix_secs: i64, utc_offset_minutes: i32) -> LocalDateTime {
    let local_secs = unix_secs + (utc_offset_minutes as i64) * 60;
    let days = local_secs.div_euclid(86_400);
    let secs_of_day = local_secs.rem_euclid(86_400);
    let hour = (secs_of_day / 3600) as u32;
    let minute = ((secs_of_day % 3600) / 60) as u32;
    // 1970-01-01 was Thursday (4)
    let weekday = (days + 4).rem_euclid(7) as u32;
    let (year, month, day) = civil_from_days(days);
    let leap = is_leap_year(year);
    const MONTH_OFFSETS: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let day_of_year =
        MONTH_OFFSETS[(month - 1) as usize] + if month > 2 && leap { 1 } else { 0 } + day;
    let days_in_year = if leap { 366 } else { 365 };

    LocalDateTime {
        year,
        month,
        day,
        weekday,
        hour,
        minute,
        day_of_year,
        days_in_year,
    }
}

pub fn current_local_datetime(utc_offset_minutes: i32) -> LocalDateTime {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    datetime_from_unix(secs, utc_offset_minutes)
}

pub fn format_hhmm(utc_offset_minutes: i32) -> String {
    let dt = current_local_datetime(utc_offset_minutes);
    format!("{:02}:{:02}", dt.hour, dt.minute)
}

/// Run a short system command with a hard timeout: a hung lipc /
/// iptables must never wedge the UI loop. Kills and reaps the
/// child on timeout. Pipes are drained in chunks on helper
/// threads; after the child exits we only wait a short grace
/// period for EOF, so a grandchild that inherited a pipe cannot
/// block the caller forever (output already received is kept).
#[cfg(unix)]
pub(crate) fn run_command_timeout(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Option<std::process::Output> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    let mut child = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    fn drain<R: Read + Send + 'static>(mut pipe: R) -> mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(chunk[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        rx
    }
    let (Some(out_pipe), Some(err_pipe)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let out_rx = drain(out_pipe);
    let err_rx = drain(err_pipe);
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    eprintln!("[easydu] command timed out after {timeout:?}: {program} {args:?}");
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    // Collect whatever arrived; EOF (channel disconnect) ends
    // collection immediately, otherwise give up after the grace
    // period instead of joining a thread stuck on a pipe held
    // open by a grandchild.
    fn collect(rx: mpsc::Receiver<Vec<u8>>) -> Vec<u8> {
        let mut buf = Vec::new();
        let grace = std::time::Instant::now() + Duration::from_millis(300);
        loop {
            let remain = grace.saturating_duration_since(std::time::Instant::now());
            if remain.is_zero() {
                break;
            }
            match rx.recv_timeout(remain) {
                Ok(chunk) => buf.extend_from_slice(&chunk),
                Err(_) => break,
            }
        }
        buf
    }
    Some(std::process::Output {
        status,
        stdout: collect(out_rx),
        stderr: collect(err_rx),
    })
}

const LIPC_TIMEOUT: Duration = Duration::from_secs(3);

#[cfg(target_os = "linux")]
pub fn get_frontlight() -> Option<u8> {
    let output = run_command_timeout(
        "lipc-get-prop",
        &["com.lab126.powerd", "flIntensity"],
        LIPC_TIMEOUT,
    )?;
    if !output.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&output.stdout);
    let val = s.trim().parse::<u8>().ok()?;
    Some(val.clamp(FRONTLIGHT_MIN, FRONTLIGHT_MAX))
}

#[cfg(not(target_os = "linux"))]
pub fn get_frontlight() -> Option<u8> {
    None
}

#[cfg(target_os = "linux")]
pub fn set_frontlight(level: u8) {
    set_frontlight_logged(level, None, "unspecified");
}

#[cfg(target_os = "linux")]
pub fn set_frontlight_logged(level: u8, prev: Option<u8>, reason: &str) {
    let clamped = level.clamp(FRONTLIGHT_MIN, FRONTLIGHT_MAX);
    eprintln!("[easydu] set_frontlight: {prev:?} -> {clamped} (reason={reason})");
    let _ = run_command_timeout(
        "lipc-set-prop",
        &["com.lab126.powerd", "flIntensity", &clamped.to_string()],
        LIPC_TIMEOUT,
    );
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn set_frontlight(_level: u8) {}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn set_frontlight_logged(_level: u8, _prev: Option<u8>, _reason: &str) {}

#[cfg(target_os = "linux")]
pub fn read_battery_percent() -> Option<u8> {
    if let Some(output) = run_command_timeout(
        "lipc-get-prop",
        &["com.lab126.powerd", "battLevel"],
        LIPC_TIMEOUT,
    ) {
        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout);
            if let Ok(val) = s.trim().trim_end_matches('%').parse::<u8>() {
                return Some(val.min(100));
            }
        }
    }
    if let Some(output) = run_command_timeout("gasgauge-info", &["-s"], LIPC_TIMEOUT) {
        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout);
            if let Ok(val) = s.trim().trim_end_matches('%').parse::<u8>() {
                return Some(val.min(100));
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") {
        for entry in entries.flatten() {
            let path = entry.path();
            let is_battery = std::fs::read_to_string(path.join("type"))
                .map(|t| t.trim().eq_ignore_ascii_case("Battery"))
                .unwrap_or(false);
            if !is_battery {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(path.join("capacity")) {
                if let Ok(val) = raw.trim().parse::<u8>() {
                    return Some(val.min(100));
                }
            }
        }
    }
    None
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn read_battery_percent() -> Option<u8> {
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum PowerEvent {
    GoingToScreenSaver,
    ReadyToSuspend,
    OutOfScreenSaver,
    Resuming,
    WakeupFromSuspend,
}

#[cfg(target_os = "linux")]
pub fn spawn_power_monitor() -> std::sync::mpsc::Receiver<PowerEvent> {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // Restart lipc-wait-event if it dies (powerd restart etc.)
        // with backoff; always reap the child. Stops only when the
        // receiver is gone.
        let mut backoff = Duration::from_secs(1);
        'restart: loop {
            let mut child = match Command::new("lipc-wait-event")
                .args([
                    "-m",
                    "com.lab126.powerd",
                    "goingToScreenSaver,readyToSuspend,outOfScreenSaver,resuming,wakeupFromSuspend",
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
            {
                Ok(c) => c,
                Err(err) => {
                    eprintln!("[easydu] power monitor spawn failed: {err}; retry in {backoff:?}");
                    std::thread::sleep(backoff);
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    continue 'restart;
                }
            };
            let Some(stdout) = child.stdout.take() else {
                let _ = child.kill();
                let _ = child.wait();
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(30));
                continue 'restart;
            };
            let reader = BufReader::new(stdout);
            let mut receiver_gone = false;
            for line in reader.lines().map_while(Result::ok) {
                backoff = Duration::from_secs(1);
                let ev = if line.contains("goingToScreenSaver") {
                    Some(PowerEvent::GoingToScreenSaver)
                } else if line.contains("readyToSuspend") {
                    Some(PowerEvent::ReadyToSuspend)
                } else if line.contains("outOfScreenSaver") {
                    Some(PowerEvent::OutOfScreenSaver)
                } else if line.contains("resuming") {
                    Some(PowerEvent::Resuming)
                } else if line.contains("wakeupFromSuspend") {
                    Some(PowerEvent::WakeupFromSuspend)
                } else {
                    None
                };
                if let Some(e) = ev {
                    if tx.send(e).is_err() {
                        receiver_gone = true;
                        break;
                    }
                }
            }
            let _ = child.kill();
            let _ = child.wait(); // reap, no zombie
            if receiver_gone {
                return;
            }
            eprintln!("[easydu] power monitor exited; restarting in {backoff:?}");
            std::thread::sleep(backoff);
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    });
    rx
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn spawn_power_monitor() -> std::sync::mpsc::Receiver<PowerEvent> {
    let (_tx, rx) = std::sync::mpsc::channel();
    rx
}

#[cfg(target_os = "linux")]
pub fn get_powerd_state() -> Option<String> {
    let output = run_command_timeout(
        "lipc-get-prop",
        &["com.lab126.powerd", "state"],
        LIPC_TIMEOUT,
    )?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn get_powerd_state() -> Option<String> {
    None
}

#[cfg(target_os = "linux")]
pub fn set_rtc_wakeup(seconds_from_now: u64) -> bool {
    let val = seconds_from_now.to_string();
    match run_command_timeout(
        "lipc-set-prop",
        &["-i", "com.lab126.powerd", "rtcWakeup", &val],
        LIPC_TIMEOUT,
    ) {
        Some(output) if output.status.success() => true,
        Some(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            if detail.is_empty() {
                eprintln!(
                    "[easydu] warning: lipc-set-prop rtcWakeup {val} exited with {}",
                    output.status
                );
            } else {
                eprintln!(
                    "[easydu] warning: lipc-set-prop rtcWakeup {val} failed ({}): {detail}",
                    output.status
                );
            }
            false
        }
        None => {
            eprintln!("[easydu] warning: lipc-set-prop rtcWakeup {val} failed to run or timed out");
            false
        }
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn set_rtc_wakeup(_seconds_from_now: u64) -> bool {
    false
}

#[cfg(target_os = "linux")]
pub fn get_wifi_enabled() -> Option<bool> {
    let output = run_command_timeout(
        "lipc-get-prop",
        &["com.lab126.wifid", "enable"],
        LIPC_TIMEOUT,
    )?;
    if !output.status.success() {
        return None;
    }
    match String::from_utf8_lossy(&output.stdout).trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn get_wifi_enabled() -> Option<bool> {
    None
}

#[cfg(target_os = "linux")]
pub fn set_wifi_enabled(enable: bool) {
    let val = if enable { "1" } else { "0" };
    for (target, prop) in [
        ("com.lab126.wifid", "enable"),
        ("com.lab126.cmd", "wirelessEnable"),
    ] {
        match run_command_timeout("lipc-set-prop", &["-i", target, prop, val], LIPC_TIMEOUT) {
            Some(output) if output.status.success() => {}
            Some(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let detail = stderr.trim();
                if detail.is_empty() {
                    eprintln!(
                        "[easydu] warning: lipc-set-prop -i {target} {prop} {val} exited with {}",
                        output.status
                    );
                } else {
                    eprintln!(
                        "[easydu] warning: lipc-set-prop -i {target} {prop} {val} failed ({}): {detail}",
                        output.status
                    );
                }
            }
            None => {
                eprintln!(
                    "[easydu] warning: lipc-set-prop -i {target} {prop} {val} failed to run or timed out"
                );
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn set_wifi_enabled(_enable: bool) {}

#[cfg(target_os = "linux")]
pub fn get_wifi_cm_state() -> Option<String> {
    let output = run_command_timeout(
        "lipc-get-prop",
        &["com.lab126.wifid", "cmState"],
        LIPC_TIMEOUT,
    )?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn get_wifi_cm_state() -> Option<String> {
    None
}

#[cfg(target_os = "linux")]
pub fn has_network_route() -> bool {
    let cm_ok = run_command_timeout(
        "lipc-get-prop",
        &["com.lab126.wifid", "cmState"],
        LIPC_TIMEOUT,
    )
    .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "CONNECTED")
    .unwrap_or(false);
    if !cm_ok {
        return false;
    }
    let Ok(route) = std::fs::read_to_string("/proc/net/route") else {
        return false;
    };
    route.lines().skip(1).any(|line| {
        let cols: Vec<&str> = line.split_whitespace().collect();
        cols.len() >= 4 && cols[1] == "00000000"
    })
}

#[cfg(unix)]
pub fn local_ipv4() -> Option<std::net::Ipv4Addr> {
    use std::ffi::CStr;
    use std::ptr;
    let mut head: *mut libc::ifaddrs = ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return None;
    }
    let mut current = head;
    let mut fallback = None;
    let mut wlan0_ip = None;
    let required_flags = libc::IFF_UP | libc::IFF_RUNNING;
    while !current.is_null() {
        let entry = unsafe { &*current };
        if (entry.ifa_flags as i32 & required_flags) == required_flags
            && !entry.ifa_addr.is_null()
            && unsafe { (*entry.ifa_addr).sa_family as i32 } == libc::AF_INET
        {
            let addr = unsafe { &*(entry.ifa_addr as *const libc::sockaddr_in) };
            let ip = std::net::Ipv4Addr::from(u32::from_be(addr.sin_addr.s_addr));
            if !ip.is_loopback() && !ip.is_unspecified() && !ip.is_link_local() {
                let is_wlan0 = !entry.ifa_name.is_null()
                    && unsafe { CStr::from_ptr(entry.ifa_name) }.to_bytes() == b"wlan0";
                if is_wlan0 {
                    wlan0_ip = Some(ip);
                    break;
                }
                if fallback.is_none() {
                    fallback = Some(ip);
                }
            }
        }
        current = entry.ifa_next;
    }
    unsafe { libc::freeifaddrs(head) };
    wlan0_ip.or(fallback)
}

#[cfg(not(unix))]
pub fn local_ipv4() -> Option<std::net::Ipv4Addr> {
    None
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn has_network_route() -> bool {
    false
}

#[cfg(target_os = "linux")]
pub fn reset_screensaver_timeout() {
    let output = run_command_timeout(
        "lipc-set-prop",
        &["-i", "com.lab126.powerd", "touchScreenSaverTimeout", "1"],
        LIPC_TIMEOUT,
    );
    match output {
        Some(output) if output.status.success() => {}
        Some(output) => eprintln!(
            "[easydu] failed to reset screensaver timeout: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
        None => eprintln!("[easydu] cannot run lipc-set-prop for screensaver timeout"),
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn reset_screensaver_timeout() {}

#[cfg(target_os = "linux")]
pub fn toggle_power_button() -> bool {
    match run_command_timeout(
        "lipc-set-prop",
        &["-i", "com.lab126.powerd", "powerButton", "1"],
        LIPC_TIMEOUT,
    ) {
        Some(output) if output.status.success() => true,
        Some(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            if detail.is_empty() {
                eprintln!(
                    "[easydu] warning: lipc-set-prop -i com.lab126.powerd powerButton 1 exited with {}",
                    output.status
                );
            } else {
                eprintln!(
                    "[easydu] warning: lipc-set-prop -i com.lab126.powerd powerButton 1 failed ({}): {detail}",
                    output.status
                );
            }
            false
        }
        None => {
            eprintln!(
                "[easydu] warning: lipc-set-prop -i com.lab126.powerd powerButton 1 failed to run or timed out"
            );
            false
        }
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn toggle_power_button() -> bool {
    false
}

#[cfg(target_os = "linux")]
pub fn trigger_sleep() {
    let is_active = get_powerd_state().as_deref() == Some("active");
    if is_active {
        eprintln!("[easydu] requesting native powerd sleep");
        let _ = toggle_power_button();
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn trigger_sleep() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datetime_conversion_known_dates() {
        // 1970-01-01 00:00:00 UTC (Thursday)
        let epoch = datetime_from_unix(0, 0);
        assert_eq!(
            (epoch.year, epoch.month, epoch.day, epoch.weekday),
            (1970, 1, 1, 4)
        );
        assert_eq!(
            (
                epoch.hour,
                epoch.minute,
                epoch.day_of_year,
                epoch.days_in_year
            ),
            (0, 0, 1, 365)
        );

        // 2026-12-23 07:35:39 UTC -> 2026-12-23 15:35 UTC+8 (Wednesday)
        let dt = datetime_from_unix(1_798_011_339, 480);
        assert_eq!(dt.year, 2026);
        assert_eq!(dt.month, 12);
        assert_eq!(dt.day, 23);
        assert_eq!(dt.weekday, 3); // Wednesday
        assert_eq!(dt.weekday_zh(), "星期三");
        assert_eq!(dt.hour, 15);
        assert_eq!(dt.minute, 35);
        assert_eq!(dt.day_of_year, 357);
        assert_eq!(dt.days_in_year, 365);
        assert_eq!(dt.days_remaining(), 8);
        assert_eq!(dt.date_key(), "2026-12-23");
    }

    #[cfg(unix)]
    #[test]
    fn command_timeout_kills_hung_child() {
        let start = std::time::Instant::now();
        assert!(run_command_timeout("sleep", &["5"], Duration::from_millis(150)).is_none());
        assert!(start.elapsed() < Duration::from_secs(2));
        let out = run_command_timeout("printf", &["hi"], Duration::from_secs(2)).unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "hi");
        assert!(run_command_timeout("/nonexistent/easydu-nope", &[], Duration::from_secs(1)).is_none());
        // Grandchild inherits stdout and holds it open after the
        // child exits: must return promptly, keeping output so far.
        let start = std::time::Instant::now();
        let out = run_command_timeout(
            "sh",
            &["-c", "sleep 3 & echo hi"],
            Duration::from_secs(10),
        )
        .expect("output despite grandchild pipe");
        assert!(start.elapsed() < Duration::from_secs(2), "elapsed {:?}", start.elapsed());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hi");
    }

    #[test]
    fn leap_year_progress() {
        // 2024-03-01 00:00:00 UTC (leap year, day 61 of 366)
        let dt = datetime_from_unix(1_709_251_200, 0);
        assert_eq!((dt.year, dt.month, dt.day), (2024, 3, 1));
        assert_eq!(dt.day_of_year, 61);
        assert_eq!(dt.days_in_year, 366);
    }
}
