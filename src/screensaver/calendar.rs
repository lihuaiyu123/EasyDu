// Calendar conversion tables from OPN48/cnlunar (MIT), ported 1:1 from calendar_data.lua.
use crate::device::{civil_from_days, is_leap_year};
use crate::screensaver::config::ScreensaverConfig;

pub const DAY_SECS: i64 = 86_400;
const FIRST_YEAR: i32 = 1901;

const MONTHS: [&str; 12] = [
    "正月", "二月", "三月", "四月", "五月", "六月", "七月", "八月", "九月", "十月", "冬月",
    "腊月",
];
const LUNAR_DAYS: [&str; 30] = [
    "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十", "十一",
    "十二", "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十", "廿一", "廿二",
    "廿三", "廿四", "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
];
const ZODIAC: [&str; 12] = [
    "鼠", "牛", "虎", "兔", "龙", "蛇", "马", "羊", "猴", "鸡", "狗", "猪",
];
const WEEKDAYS: [&str; 7] = ["一", "二", "三", "四", "五", "六", "日"];
const TERM_NAMES: [&str; 24] = [
    "小寒", "大寒", "立春", "雨水", "惊蛰", "春分", "清明", "谷雨", "立夏", "小满", "芒种",
    "夏至", "小暑", "大暑", "立秋", "处暑", "白露", "秋分", "寒露", "霜降", "立冬", "小雪",
    "大雪", "冬至",
];
const TERM_MINIMA: [u32; 24] = [
    4, 19, 3, 18, 4, 19, 4, 19, 4, 20, 4, 20, 6, 22, 6, 22, 6, 22, 7, 22, 6, 21, 6, 21,
];
const MONTH_OFFSETS: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
const MONTH_LENGTHS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

const SOLAR_TERMS: [u64; 200] = [
    0x6aaaa6aa9a5a, 0xaaaaaabaaa6a, 0xaaabbabbafaa, 0x5aa665a65aab, 0x6aaaa6aa9a5a,
    0xaaaaaaaaaa6a, 0xaaabbabbafaa, 0x5aa665a65aab, 0x6aaaa6aa9a5a, 0xaaaaaaaaaa6a,
    0xaaabbabbafaa, 0x5aa665a65aab, 0x6aaaa6aa9a56, 0xaaaaaaaa9a5a, 0xaaabaabaaeaa,
    0x569665a65aaa, 0x5aa6a6a69a56, 0x6aaaaaaa9a5a, 0xaaabaabaaeaa, 0x569665a65aaa,
    0x5aa6a6a65a56, 0x6aaaaaaa9a5a, 0xaaabaabaaa6a, 0x569665a65aaa, 0x5aa6a6a65a56,
    0x6aaaa6aa9a5a, 0xaaaaaabaaa6a, 0x555665665aaa, 0x5aa665a65a56, 0x6aaaa6aa9a5a,
    0xaaaaaabaaa6a, 0x555665665aaa, 0x5aa665a65a56, 0x6aaaa6aa9a5a, 0xaaaaaaaaaa6a,
    0x555665665aaa, 0x5aa665a65a56, 0x6aaaa6aa9a5a, 0xaaaaaaaaaa6a, 0x555665665aaa,
    0x5aa665a65a56, 0x6aaaa6aa9a5a, 0xaaaaaaaaaa6a, 0x555665655aaa, 0x569665a65a56,
    0x6aa6a6aa9a56, 0xaaaaaaaa9a5a, 0x5556556559aa, 0x569665a65a55, 0x6aa6a6a65a56,
    0xaaaaaaaa9a5a, 0x5556556559aa, 0x569665a65a55, 0x5aa6a6a65a56, 0x6aaaa6aa9a5a,
    0x5556556555aa, 0x569665a65a55, 0x5aa665a65a56, 0x6aaaa6aa9a5a, 0x55555565556a,
    0x555665665a55, 0x5aa665a65a56, 0x6aaaa6aa9a5a, 0x55555565556a, 0x555665665a55,
    0x5aa665a65a56, 0x6aaaa6aa9a5a, 0x55555555556a, 0x555665665a55, 0x5aa665a65a56,
    0x6aaaa6aa9a5a, 0x55555555556a, 0x555665655a55, 0x5aa665a65a56, 0x6aa6a6aa9a5a,
    0x55555555456a, 0x555655655a55, 0x5a9665a65a56, 0x6aa6a6a69a5a, 0x55555555456a,
    0x555655655a55, 0x569665a65a56, 0x6aa6a6a65a56, 0x55555155455a, 0x555655655955,
    0x569665a65a55, 0x5aa6a5a65a56, 0x15555155455a, 0x555555655555, 0x569665665a55,
    0x5aa665a65a56, 0x15555155455a, 0x555555655515, 0x555665665a55, 0x5aa665a65a56,
    0x15555155455a, 0x555555555515, 0x555665665a55, 0x5aa665a65a56, 0x15555155455a,
    0x555555555515, 0x555665665a55, 0x5aa665a65a56, 0x15555155455a, 0x555555555515,
    0x555655655a55, 0x5aa665a65a56, 0x15515155455a, 0x555555554515, 0x555655655a55,
    0x5a9665a65a56, 0x15515151455a, 0x555551554515, 0x555655655a55, 0x569665a65a56,
    0x155151510556, 0x555551554505, 0x555655655955, 0x569665665a55, 0x155110510556,
    0x155551554505, 0x555555655555, 0x569665665a55, 0x55110510556, 0x155551554505,
    0x555555555515, 0x555665665a55, 0x55110510556, 0x155551554505, 0x555555555515,
    0x555665665a55, 0x55110510556, 0x155551554505, 0x555555555515, 0x555655655a55,
    0x55110510556, 0x155551554505, 0x555555555515, 0x555655655a55, 0x55110510556,
    0x155151514505, 0x555555554515, 0x555655655a55, 0x54110510556, 0x155151510505,
    0x555551554515, 0x555655655a55, 0x14110110556, 0x155110510501, 0x555551554505,
    0x555555655555, 0x14110110555, 0x155110510501, 0x555551554505, 0x555555555555,
    0x14110110555, 0x55110510501, 0x155551554505, 0x555555555555, 0x110110555,
    0x55110510501, 0x155551554505, 0x555555555515, 0x110110555, 0x55110510501,
    0x155551554505, 0x555555555515, 0x100100555, 0x55110510501, 0x155151514505,
    0x555555555515, 0x100100555, 0x54110510501, 0x155151514505, 0x555551554515,
    0x100100555, 0x54110510501, 0x155150510505, 0x555551554515, 0x100100555,
    0x14110110501, 0x155110510505, 0x555551554505, 0x100055, 0x14110110500,
    0x155110510501, 0x555551554505, 0x55, 0x14110110500, 0x55110510501,
    0x155551554505, 0x55, 0x110110500, 0x55110510501, 0x155551554505,
    0x15, 0x100110500, 0x55110510501, 0x155551554505, 0x555555555515,
];

const LUNAR_MONTHS: [u32; 199] = [
    0x00752, 0x00ea5, 0x0ab2a, 0x0064b, 0x00a9b, 0x09aa6, 0x0056a, 0x00b59, 0x04baa, 0x00752,
    0x0cda5, 0x00b25, 0x00a4b, 0x0ba4b, 0x002ad, 0x0056b, 0x045b5, 0x00da9, 0x0fe92, 0x00e92,
    0x00d25, 0x0ad2d, 0x00a56, 0x002b6, 0x09ad5, 0x006d4, 0x00ea9, 0x04f4a, 0x00e92, 0x0c6a6,
    0x0052b, 0x00a57, 0x0b956, 0x00b5a, 0x006d4, 0x07761, 0x00749, 0x0fb13, 0x00a93, 0x0052b,
    0x0d51b, 0x00aad, 0x0056a, 0x09da5, 0x00ba4, 0x00b49, 0x04d4b, 0x00a95, 0x0eaad, 0x00536,
    0x00aad, 0x0baca, 0x005b2, 0x00da5, 0x07ea2, 0x00d4a, 0x10595, 0x00a97, 0x00556, 0x0c575,
    0x00ad5, 0x006d2, 0x08755, 0x00ea5, 0x0064a, 0x0664f, 0x00a9b, 0x0eada, 0x0056a, 0x00b69,
    0x0abb2, 0x00b52, 0x00b25, 0x08b2b, 0x00a4b, 0x10aab, 0x002ad, 0x0056d, 0x0d5a9, 0x00da9,
    0x00d92, 0x08e95, 0x00d25, 0x14e4d, 0x00a56, 0x002b6, 0x0c2f5, 0x006d5, 0x00ea9, 0x0af52,
    0x00e92, 0x00d26, 0x0652e, 0x00a57, 0x10ad6, 0x0035a, 0x006d5, 0x0ab69, 0x00749, 0x00693,
    0x08a9b, 0x0052b, 0x00a5b, 0x04aae, 0x0056a, 0x0edd5, 0x00ba4, 0x00b49, 0x0ad53, 0x00a95,
    0x0052d, 0x0855d, 0x00ab5, 0x12baa, 0x005d2, 0x00da5, 0x0de8a, 0x00d4a, 0x00c95, 0x08a9e,
    0x00556, 0x00ab5, 0x04ada, 0x006d2, 0x0c765, 0x00725, 0x0064b, 0x0a657, 0x00cab, 0x0055a,
    0x0656e, 0x00b69, 0x16f52, 0x00b52, 0x00b25, 0x0dd0b, 0x00a4b, 0x004ab, 0x0a2bb, 0x005ad,
    0x00b6a, 0x04daa, 0x00d92, 0x0eea5, 0x00d25, 0x00a55, 0x0ba4d, 0x004b6, 0x005b5, 0x076d2,
    0x00ec9, 0x10f92, 0x00e92, 0x00d26, 0x0d516, 0x00a57, 0x00556, 0x09365, 0x00755, 0x00749,
    0x0674b, 0x00693, 0x0eaab, 0x0052b, 0x00a5b, 0x0aaba, 0x0056a, 0x00b65, 0x08baa, 0x00b4a,
    0x10d95, 0x00a95, 0x0052d, 0x0c56d, 0x00ab5, 0x005aa, 0x085d5, 0x00da5, 0x00d4a, 0x06e4d,
    0x00c96, 0x0ecce, 0x00556, 0x00ab5, 0x0bad2, 0x006d2, 0x00ea5, 0x0872a, 0x0068b, 0x10697,
    0x004ab, 0x0055b, 0x0d556, 0x00b6a, 0x00752, 0x08b95, 0x00b45, 0x00a8b, 0x04a4f,
];

const LUNAR_NEW_YEARS: [u8; 200] = [
    0x53, 0x48, 0x3d, 0x50, 0x44, 0x39, 0x4d, 0x42, 0x36, 0x4a,
    0x3e, 0x52, 0x46, 0x3a, 0x4e, 0x43, 0x37, 0x4b, 0x41, 0x54,
    0x48, 0x3c, 0x50, 0x45, 0x38, 0x4d, 0x42, 0x37, 0x4a, 0x3e,
    0x51, 0x46, 0x3a, 0x4e, 0x44, 0x38, 0x4b, 0x3f, 0x53, 0x48,
    0x3b, 0x4f, 0x45, 0x39, 0x4d, 0x42, 0x36, 0x4a, 0x3d, 0x51,
    0x46, 0x3b, 0x4e, 0x43, 0x38, 0x4c, 0x3f, 0x52, 0x48, 0x3c,
    0x4f, 0x45, 0x39, 0x4d, 0x42, 0x35, 0x49, 0x3e, 0x51, 0x46,
    0x3b, 0x4f, 0x43, 0x37, 0x4b, 0x3f, 0x52, 0x47, 0x3c, 0x50,
    0x45, 0x39, 0x4d, 0x42, 0x54, 0x49, 0x3d, 0x51, 0x46, 0x3b,
    0x4f, 0x44, 0x37, 0x4a, 0x3f, 0x53, 0x47, 0x3c, 0x50, 0x45,
    0x38, 0x4c, 0x41, 0x36, 0x49, 0x3d, 0x52, 0x47, 0x3a, 0x4e,
    0x43, 0x37, 0x4a, 0x3f, 0x53, 0x48, 0x3c, 0x50, 0x45, 0x39,
    0x4c, 0x41, 0x36, 0x4a, 0x3d, 0x51, 0x46, 0x3a, 0x4d, 0x43,
    0x37, 0x4b, 0x3f, 0x53, 0x48, 0x3c, 0x4f, 0x44, 0x38, 0x4c,
    0x41, 0x36, 0x4a, 0x3e, 0x51, 0x46, 0x3a, 0x4e, 0x42, 0x37,
    0x4b, 0x41, 0x53, 0x48, 0x3c, 0x4f, 0x44, 0x38, 0x4c, 0x42,
    0x35, 0x49, 0x3d, 0x51, 0x45, 0x3a, 0x4e, 0x43, 0x37, 0x4b,
    0x3f, 0x53, 0x47, 0x3b, 0x4f, 0x45, 0x38, 0x4c, 0x42, 0x36,
    0x49, 0x3d, 0x51, 0x46, 0x3a, 0x4e, 0x43, 0x38, 0x4a, 0x3e,
    0x52, 0x47, 0x3b, 0x4f, 0x45, 0x39, 0x4c, 0x41, 0x35, 0x49,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventCountdown {
    pub title: String,
    pub days: i64,
}

#[derive(Debug, Clone)]
pub struct CalendarInfo {
    pub day: i64,
    pub month: u32,
    pub day_of_month: u32,
    pub weekday_zh: String,
    pub lunar: String,
    pub term_name: Option<&'static str>,
    pub term_days: i64,
    pub year: i32,
    pub remaining_days: u32,
    pub progress: f32,
    pub event: Option<EventCountdown>,
}

fn days_before_year(year: i32) -> i64 {
    let p = (year - 1) as i64;
    365 * p + p.div_euclid(4) - p.div_euclid(100) + p.div_euclid(400)
}

pub fn day_number(year: i32, month: u32, day: u32) -> Option<i64> {
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) || day < 1 {
        return None;
    }
    let leap = is_leap_year(year);
    let dim = MONTH_LENGTHS[(month - 1) as usize] + if month == 2 && leap { 1 } else { 0 };
    if day > dim {
        return None;
    }
    let offset = MONTH_OFFSETS[(month - 1) as usize] + if month > 2 && leap { 1 } else { 0 };
    Some(days_before_year(year) - days_before_year(1970) + offset as i64 + day as i64 - 1)
}

/// Parses a fixed-width run of ASCII digits; anything else (signs, spaces,
/// non-ASCII) is rejected so malformed input cannot panic on slicing.
fn parse_ascii_digits(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() || !bytes.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut value: i64 = 0;
    for &b in bytes {
        value = value.checked_mul(10)?.checked_add((b - b'0') as i64)?;
    }
    Some(value)
}

pub fn from_date(date: &str) -> Option<i64> {
    let b = date.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let year = parse_ascii_digits(&b[0..4])? as i32;
    let month = parse_ascii_digits(&b[5..7])? as u32;
    let day = parse_ascii_digits(&b[8..10])? as u32;
    day_number(year, month, day)
}

pub fn from_timestamp(value: &str, fallback_offset_mins: Option<i32>) -> Option<i64> {
    // ASCII-only up front: every fixed-offset slice below is then safe,
    // and separators/digits are validated byte by byte.
    if !value.is_ascii() || value.len() < 16 {
        return None;
    }
    let b = value.as_bytes();
    if b[10] != b'T' || b[13] != b':' {
        return None;
    }
    let day = from_date(&value[0..10])?;
    let hour = parse_ascii_digits(&b[11..13])?;
    let minute = parse_ascii_digits(&b[14..16])?;
    if hour > 23 || minute > 59 {
        return None;
    }
    let mut rest = &value[16..];
    let mut second: i64 = 0;
    if let Some(after_colon) = rest.strip_prefix(':') {
        if after_colon.len() < 2 {
            return None;
        }
        second = parse_ascii_digits(&after_colon.as_bytes()[0..2])?;
        if second > 59 {
            return None;
        }
        rest = &after_colon[2..];
    }
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        rest = &after_dot[digits..];
    }
    let offset = if rest == "Z" {
        0
    } else if rest.is_empty() {
        fallback_offset_mins?
    } else {
        let sign = match rest.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let tz = &rest[1..];
        let tb = tz.as_bytes();
        let (hh, mm) = if tz.len() == 5 && tb[2] == b':' {
            (&tb[0..2], &tb[3..5])
        } else if tz.len() == 4 {
            (&tb[0..2], &tb[2..4])
        } else {
            return None;
        };
        let oh = parse_ascii_digits(hh)? as i32;
        let om = parse_ascii_digits(mm)? as i32;
        if oh > 14 || om > 59 {
            return None;
        }
        (oh * 60 + om) * sign
    };
    Some(day * DAY_SECS + hour * 3600 + minute * 60 + second - (offset as i64) * 60)
}

pub fn day_at(epoch: i64, offset_mins: i32) -> i64 {
    (epoch + (offset_mins as i64) * 60).div_euclid(DAY_SECS)
}

pub fn update_at(day: i64, update_minute: u32, utc_offset_mins: i32) -> i64 {
    day * DAY_SECS + (update_minute as i64 - utc_offset_mins as i64) * 60
}

pub fn next_alarm(
    epoch: i64,
    update_minute: u32,
    utc_offset_mins: i32,
    last_alarm_day: Option<i64>,
) -> (i64, i64) {
    let mut day = day_at(epoch, utc_offset_mins);
    let mut target = update_at(day, update_minute, utc_offset_mins);
    if target <= epoch || last_alarm_day == Some(day) {
        day += 1;
        target = update_at(day, update_minute, utc_offset_mins);
    }
    (target, day)
}

pub fn format_hhmm(epoch: i64, offset_mins: i32) -> String {
    let local = epoch + (offset_mins as i64) * 60;
    let secs = local.rem_euclid(DAY_SECS);
    format!("{:02}:{:02}", secs / 3600, (secs % 3600) / 60)
}

pub fn format_mmdd_hhmm(epoch: i64, offset_mins: i32) -> String {
    let local = epoch + (offset_mins as i64) * 60;
    let days = local.div_euclid(DAY_SECS);
    let secs = local.rem_euclid(DAY_SECS);
    let (_, month, day) = civil_from_days(days);
    format!(
        "{:02}月{:02}日 {:02}:{:02}",
        month,
        day,
        secs / 3600,
        (secs % 3600) / 60
    )
}

fn new_year_day(year: i32) -> Option<i64> {
    let idx = year - FIRST_YEAR;
    if idx < 0 || idx as usize >= LUNAR_NEW_YEARS.len() {
        return None;
    }
    let encoded = LUNAR_NEW_YEARS[idx as usize] as u32;
    let month = (encoded / 32) % 4;
    let day = encoded % 32;
    day_number(year, month, day)
}

pub fn lunar(day: i64) -> Option<(String, &'static str, &'static str)> {
    let (mut year, _, _) = civil_from_days(day);
    let mut start = new_year_day(year)?;
    if day < start {
        year -= 1;
        start = new_year_day(year)?;
    }
    let idx = year - FIRST_YEAR;
    if idx < 0 || idx as usize >= LUNAR_MONTHS.len() {
        return None;
    }
    let encoded = LUNAR_MONTHS[idx as usize];
    let mut offset = day - start;
    let leap_month = ((encoded / 8192) % 16) as u32;
    let animal = ZODIAC[(year - 1900).rem_euclid(12) as usize];

    for month in 1u32..=12 {
        let length = 29 + ((encoded >> (month - 1)) & 1) as i64;
        if offset < length {
            return Some((
                MONTHS[(month - 1) as usize].to_string(),
                LUNAR_DAYS[offset as usize],
                animal,
            ));
        }
        offset -= length;
        if month == leap_month {
            let leap_len = 29 + ((encoded / 4096) % 2) as i64;
            if offset < leap_len {
                return Some((
                    format!("闰{}", MONTHS[(month - 1) as usize]),
                    LUNAR_DAYS[offset as usize],
                    animal,
                ));
            }
            offset -= leap_len;
        }
    }
    None
}

pub fn solar_term(day: i64, year: i32) -> Option<(String, &'static str, i64)> {
    for term_year in [year, year + 1] {
        let idx = term_year - FIRST_YEAR;
        if idx < 0 || idx as usize >= SOLAR_TERMS.len() {
            return None;
        }
        let encoded = SOLAR_TERMS[idx as usize];
        for (i, &name) in TERM_NAMES.iter().enumerate() {
            let month = ((i + 2) / 2) as u32;
            let shift = (i * 2) as u32;
            let date = TERM_MINIMA[i] + ((encoded >> shift) & 3) as u32;
            let distance = day_number(term_year, month, date)? - day;
            if distance >= 0 {
                let desc = if distance == 0 {
                    format!("{name} · 今日")
                } else {
                    format!("{name} · {month}月{date}日")
                };
                return Some((desc, name, distance));
            }
        }
    }
    None
}

pub fn day_info(epoch: i64, config: &ScreensaverConfig) -> CalendarInfo {
    let offset = config.utc_offset;
    let day = day_at(epoch, offset);
    let (year, month, day_of_month) = civil_from_days(day);
    // 1970-01-01 was Thursday (4); Sunday=0..Saturday=6 -> Monday=0..Sunday=6
    let wday_sun0 = (day + 4).rem_euclid(7) as usize;
    let week_idx = (wday_sun0 + 6) % 7;
    let weekday_zh = format!("星期{}", WEEKDAYS[week_idx]);

    let lunar_text = match lunar(day) {
        Some((m, d, animal)) => format!("农历{m}{d} · {animal}年"),
        None => "农历数据超出范围".to_string(),
    };
    let (_, term_name, term_days) = match solar_term(day, year) {
        Some((desc, name, dist)) => (Some(desc), Some(name), dist),
        None => (None, None, 0),
    };

    let leap = is_leap_year(year);
    let year_days = if leap { 366u32 } else { 365u32 };
    let yday = MONTH_OFFSETS[(month - 1) as usize]
        + if month > 2 && leap { 1 } else { 0 }
        + day_of_month;

    let mut event: Option<EventCountdown> = None;
    for item in &config.events {
        if let Some(ev_day) = from_date(&item.date) {
            if ev_day >= day {
                let days = ev_day - day;
                if event.as_ref().map(|e| days < e.days).unwrap_or(true) {
                    event = Some(EventCountdown {
                        title: item.title.clone(),
                        days,
                    });
                }
            }
        }
    }

    CalendarInfo {
        day,
        month,
        day_of_month,
        weekday_zh,
        lunar: lunar_text,
        term_name,
        term_days,
        year,
        remaining_days: year_days.saturating_sub(yday),
        progress: (yday as f32 / year_days as f32).clamp(0.0, 1.0),
        event,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_preview_2026_11_30() {
        let epoch = from_timestamp("2026-11-30T06:00:00+08:00", None).unwrap();
        let cfg = ScreensaverConfig::default();
        let info = day_info(epoch, &cfg);
        assert_eq!(info.month, 11);
        assert_eq!(info.day_of_month, 30);
        assert_eq!(info.weekday_zh, "星期一");
        assert_eq!(info.lunar, "农历十月廿二 · 马年");
        assert_eq!(info.term_name, Some("大雪"));
        assert_eq!(info.term_days, 7);
        assert_eq!(info.year, 2026);
        assert_eq!(info.remaining_days, 31);
        assert_eq!(format!("{:.1}%", info.progress * 100.0), "91.5%");
    }

    #[test]
    fn lunar_handles_leap_month_and_zodiac() {
        // 2025 had leap 6th month (闰六月): 2025-07-25 is 闰六月初一
        let d = from_date("2025-07-25").unwrap();
        let (m, dd, z) = lunar(d).unwrap();
        assert_eq!(m, "闰六月");
        assert_eq!(dd, "初一");
        assert_eq!(z, "蛇");
    }

    #[test]
    fn timestamp_parsing_variants() {
        let z = from_timestamp("2026-11-29T22:00:00Z", None).unwrap();
        let plus8 = from_timestamp("2026-11-30T06:00+08:00", None).unwrap();
        let compact = from_timestamp("2026-11-30T06:00:00.123+0800", None).unwrap();
        assert_eq!(z, plus8);
        assert_eq!(z, compact);
        assert_eq!(format_hhmm(z, 480), "06:00");
        assert_eq!(format_mmdd_hhmm(z, 480), "11月30日 06:00");
    }

    #[test]
    fn next_alarm_advances_after_update_minute() {
        let before = from_timestamp("2026-11-30T05:30:00+08:00", None).unwrap();
        let (t1, d1) = next_alarm(before, 360, 480, None);
        assert_eq!(format_mmdd_hhmm(t1, 480), "11月30日 06:00");
        let (t2, d2) = next_alarm(before, 360, 480, Some(d1));
        assert_eq!(format_mmdd_hhmm(t2, 480), "12月01日 06:00");
        assert_eq!(d2, d1 + 1);
    }

    #[test]
    fn table_counts_match_200_years() {
        // Compile-time length is guaranteed by array types; sanity-check ends.
        assert!(lunar(from_date("1901-02-19").unwrap()).is_some());
        assert!(lunar(from_date("2099-12-31").unwrap()).is_some());
        assert!(solar_term(from_date("2026-12-22").unwrap(), 2026).is_some());
    }

    #[test]
    fn malformed_timestamps_rejected_without_panic() {
        for bad in [
            "2026-11-30T06:00:00+08:00 ", // trailing junk
            "2026/11/30T06:00:00Z",       // wrong date separators
            "2026-11-30 06:00:00Z",       // space instead of T
            "2026-11-30T06-00-00Z",       // wrong time separators
            "2026-11-30T+6:00:00Z",       // signed hour
            "2026-11-30T06: 0:00Z",       // space in minute
            "2026-11-30T06:00:0aZ",       // letter in second
            "2026-11-30T06:00:00.Z",      // empty fraction
            "2026-11-30T06:00:00+0a:00",  // letter in tz hour
            "2026-11-30T06:00:00+08;00",  // wrong tz separator
            "2026-11-30T06:00:00+080",    // short tz
            "2026-13-30T06:00:00Z",       // month out of range
            "2026-11-30T24:00:00Z",       // hour out of range
            "２０２６-11-30T06:00:00Z",   // full-width digits (non-ASCII)
            "2026-11-3éT06:00:00Z",       // multibyte in date
            "2026-11-30T06:00:00é",       // multibyte tz
            "",
            "2026-11-30",
        ] {
            assert_eq!(from_timestamp(bad, Some(480)), None, "should reject {bad:?}");
        }
        assert_eq!(from_date("2026-11-3é"), None);
        assert_eq!(from_date("2026/11/30"), None);
        // Valid forms still parse.
        assert!(from_timestamp("2026-11-30T06:00:00.123456+08:00", None).is_some());
        assert!(from_timestamp("2026-11-30T06:00", Some(480)).is_some());
    }
}
