use crate::core::plugin_bridge::BridgeConfigRow;
use crate::native_sdk::plugin::{
    make_row, ActionContext, BallistaAction, ConfigChange, ConfigContext, HostCommand, SlotSurface,
};
use crate::plugins::ballista_core::system_metrics::{draw_cairo_text, draw_pill, parse_hex};
use gio::prelude::*;
use glib::VariantTy;
use pangocairo::functions as pc;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const SOURCE_MODE_OPTIONS: &[&str] = &[
    "Auto (Desktop Online Accounts)",
    "GNOME / Evolution (EDS)",
    "KDE Plasma (Akonadi)",
    "ICS File / Folder / URL",
];

const TIME_FORMAT_OPTIONS: &[&str] = &["12-Hour", "24-Hour"];

const AUTO_RETURN_OPTIONS: &[&str] = &[
    "5 seconds",
    "10 seconds",
    "15 seconds",
    "30 seconds",
    "Never",
];

const WEEKDAYS_SHORT: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
const WEEKDAYS_FULL: [&str; 7] = [
    "SUNDAY",
    "MONDAY",
    "TUESDAY",
    "WEDNESDAY",
    "THURSDAY",
    "FRIDAY",
    "SATURDAY",
];
const MONTHS_SHORT: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];
const MONTHS_FULL: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const ROW_DISABLE_EVENTS: usize = 11;

const REFRESH_CADENCE_SECS: u64 = 180;
const IDLE_SLEEP_AFTER_SECS: u64 = 240;
/// Exponential spring stiffness for snappy ~175ms 60 FPS page scrolling (`1 - e^(-k*dt)`).
const SPRING_STIFFNESS: f64 = 22.0;
const KEY_CACHE_SIZE: i32 = 120;
const DIAL_CACHE_W: i32 = 200;
const DIAL_CACHE_H: i32 = 100;

#[derive(Default)]
struct CardPixelCache {
    cache_key: String,
    key_cards: HashMap<usize, Vec<u8>>,
    dial_cards: HashMap<usize, Vec<u8>>,
}

// ============================================================================
// Pure Civil Date & Local Time Helpers (Zero External Crates)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CivilDate {
    pub year: i32,
    pub month: u8, // 1..=12
    pub day: u8,   // 1..=31
}

impl CivilDate {
    pub fn today_local() -> Self {
        let now = unsafe { libc::time(std::ptr::null_mut()) };
        Self::from_local_epoch(now)
    }

    pub fn from_local_epoch(ts: i64) -> Self {
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::localtime_r(&ts, &mut tm) };
        Self {
            year: tm.tm_year + 1900,
            month: (tm.tm_mon + 1).clamp(1, 12) as u8,
            day: tm.tm_mday.clamp(1, 31) as u8,
        }
    }

    /// Howard Hinnant's exact civil-to-days conversion (days since 1970-01-01).
    pub fn to_days(self) -> i64 {
        let y = self.year as i64 - if self.month <= 2 { 1 } else { 0 };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let m = self.month as i64;
        let d = self.day as i64;
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    pub fn from_days(z: i64) -> Self {
        let z = z + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = mp + if mp < 10 { 3 } else { -9 };
        let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
        Self {
            year,
            month: m as u8,
            day: d as u8,
        }
    }

    pub fn add_days(self, delta: i64) -> Self {
        Self::from_days(self.to_days() + delta)
    }

    /// 0 = Sunday, 1 = Monday, ..., 6 = Saturday.
    pub fn weekday(self) -> u8 {
        // 1970-01-01 was Thursday (4)
        (self.to_days() + 4).rem_euclid(7) as u8
    }

    /// ISO-8601 week number (`1..=53`).
    pub fn iso_week_number(self) -> u32 {
        let iso_wd = (self.weekday() + 6) % 7; // 0 = Monday .. 6 = Sunday
        let thu_days = self.to_days() + (3 - iso_wd as i64);
        let thu = Self::from_days(thu_days);
        let jan1_days = Self {
            year: thu.year,
            month: 1,
            day: 1,
        }
        .to_days();
        ((thu_days - jan1_days) / 7 + 1) as u32
    }

    pub fn days_in_month(year: i32, month: u8) -> u8 {
        match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => {
                if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) {
                    29
                } else {
                    28
                }
            }
            _ => 30,
        }
    }

    pub fn local_midnight_epoch(self) -> i64 {
        local_datetime_to_epoch(self, 0, 0, 0)
    }
}

fn local_datetime_to_epoch(date: CivilDate, hour: u8, min: u8, sec: u8) -> i64 {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = date.year - 1900;
    tm.tm_mon = (date.month as i32) - 1;
    tm.tm_mday = date.day as i32;
    tm.tm_hour = hour as i32;
    tm.tm_min = min as i32;
    tm.tm_sec = sec as i32;
    tm.tm_isdst = -1;
    unsafe { libc::mktime(&mut tm) as i64 }
}

fn utc_datetime_to_epoch(date: CivilDate, hour: u8, min: u8, sec: u8) -> i64 {
    date.to_days() * 86_400 + (hour as i64) * 3600 + (min as i64) * 60 + (sec as i64)
}

fn format_utc_ical_stamp(ts: i64) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::gmtime_r(&ts, &mut tm) };
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

fn format_local_clock(ts: i64, use_24h: bool) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&ts, &mut tm) };
    if use_24h {
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
    } else {
        let ampm = if tm.tm_hour >= 12 { "PM" } else { "AM" };
        let h12 = match tm.tm_hour % 12 {
            0 => 12,
            v => v,
        };
        if tm.tm_min == 0 {
            format!("{h12} {ampm}")
        } else {
            format!("{h12}:{:02} {ampm}", tm.tm_min)
        }
    }
}

fn format_time_range(ev: &CalendarEvent, use_24h: bool, is_dial: bool) -> String {
    if ev.is_all_day {
        return "All Day".to_string();
    }
    let start = format_local_clock(ev.start_ts, use_24h);
    if is_dial && ev.end_ts > ev.start_ts {
        let end = format_local_clock(ev.end_ts, use_24h);
        format!("{start} – {end}")
    } else {
        start
    }
}

// ============================================================================
// Calendar Data Models
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarSourceInfo {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub backend: String,
    pub is_contacts: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarEvent {
    pub uid: String,
    pub summary: String,
    pub start_ts: i64,
    pub end_ts: i64,
    pub is_all_day: bool,
    pub calendar_id: String,
    pub calendar_name: String,
    pub color: Option<String>,
    pub is_contacts: bool,
}

impl CalendarEvent {
    pub fn is_happening_now(&self, now_ts: i64) -> bool {
        if self.is_all_day {
            false
        } else {
            now_ts >= self.start_ts && now_ts < self.end_ts
        }
    }

    pub fn is_past(&self, now_ts: i64) -> bool {
        if self.is_all_day {
            false
        } else {
            self.end_ts > 0 && now_ts >= self.end_ts
        }
    }
}

// ============================================================================
// RFC 5545 iCalendar (VEVENT + RRULE + EXDATE + RECURRENCE-ID) Parser
// ============================================================================

#[derive(Debug, Clone)]
enum IcalTime {
    Date(CivilDate),
    Utc(CivilDate, u8, u8, u8),
    Local(CivilDate, u8, u8, u8),
    FixedOffset(CivilDate, u8, u8, u8, i32), // offset in seconds east of UTC
}

impl IcalTime {
    fn is_date(&self) -> bool {
        matches!(self, Self::Date(_))
    }

    fn date(&self) -> CivilDate {
        match *self {
            Self::Date(d)
            | Self::Utc(d, _, _, _)
            | Self::Local(d, _, _, _)
            | Self::FixedOffset(d, _, _, _, _) => d,
        }
    }

    fn to_epoch(&self) -> i64 {
        match *self {
            Self::Date(d) => d.local_midnight_epoch(),
            Self::Utc(d, h, m, s) => utc_datetime_to_epoch(d, h, m, s),
            Self::Local(d, h, m, s) => local_datetime_to_epoch(d, h, m, s),
            Self::FixedOffset(d, h, m, s, off) => utc_datetime_to_epoch(d, h, m, s) - off as i64,
        }
    }

    fn with_date(&self, new_date: CivilDate) -> Self {
        match *self {
            Self::Date(_) => Self::Date(new_date),
            Self::Utc(_, h, m, s) => Self::Utc(new_date, h, m, s),
            Self::Local(_, h, m, s) => Self::Local(new_date, h, m, s),
            Self::FixedOffset(_, h, m, s, off) => Self::FixedOffset(new_date, h, m, s, off),
        }
    }
}

#[derive(Debug, Clone)]
struct RawVEvent {
    uid: String,
    summary: String,
    status: String,
    dtstart: Option<IcalTime>,
    dtend: Option<IcalTime>,
    duration_secs: Option<i64>,
    duration_days: Option<i64>,
    color: Option<String>,
    rrule: Option<String>,
    exdates: Vec<IcalTime>,
    recurrence_id: Option<IcalTime>,
}

fn unfold_ical_lines(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in raw.replace("\r\n", "\n").lines() {
        if let Some(rest) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if let Some(last) = out.last_mut() {
                last.push_str(rest);
                continue;
            }
        }
        out.push(line.to_string());
    }
    out
}

fn split_ical_prop(line: &str) -> Option<(&str, &str, &str)> {
    let mut in_quotes = false;
    let mut colon_idx = None;
    for (i, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ':' if !in_quotes => {
                colon_idx = Some(i);
                break;
            }
            _ => {}
        }
    }
    let idx = colon_idx?;
    let head = &line[..idx];
    let val = &line[idx + 1..];
    if let Some((name, params)) = head.split_once(';') {
        Some((name, params, val))
    } else {
        Some((head, "", val))
    }
}

fn unescape_ical_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push(' '),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_tz_offset_secs(raw: &str) -> Option<i32> {
    let s = raw.trim();
    if s.len() < 5 {
        return None;
    }
    let sign = match s.as_bytes()[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let hh: i32 = s[1..3].parse().ok()?;
    let mm: i32 = s[3..5].parse().ok()?;
    Some(sign * (hh * 3600 + mm * 60))
}

fn extract_param<'a>(params: &'a str, key: &str) -> Option<&'a str> {
    let key_upper = key.to_ascii_uppercase();
    for part in params.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            if k.trim().to_ascii_uppercase() == key_upper {
                return Some(v.trim().trim_matches('"'));
            }
        }
    }
    None
}

fn parse_ical_time(
    params: &str,
    value: &str,
    vtz_offsets: &HashMap<String, i32>,
) -> Option<IcalTime> {
    let val = value.trim();
    if val.len() < 8 {
        return None;
    }
    let year: i32 = val.get(0..4)?.parse().ok()?;
    let month: u8 = val.get(4..6)?.parse().ok()?;
    let day: u8 = val.get(6..8)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let date = CivilDate { year, month, day };

    let value_param = extract_param(params, "VALUE").map(|s| s.to_ascii_uppercase());
    if value_param.as_deref() == Some("DATE") || val.len() == 8 {
        return Some(IcalTime::Date(date));
    }

    let t_part = val.get(9..)?;
    if t_part.len() < 6 {
        return Some(IcalTime::Date(date));
    }
    let hh: u8 = t_part.get(0..2)?.parse().ok()?;
    let mm: u8 = t_part.get(2..4)?.parse().ok()?;
    let ss: u8 = t_part.get(4..6)?.parse().ok()?;

    if val.ends_with('Z') || val.ends_with('z') {
        return Some(IcalTime::Utc(date, hh, mm, ss));
    }

    if let Some(tzid) = extract_param(params, "TZID") {
        let tz_up = tzid.to_ascii_uppercase();
        if tz_up == "UTC" || tz_up == "ETC/UTC" || tz_up == "GMT" {
            return Some(IcalTime::Utc(date, hh, mm, ss));
        }
        if let Some(&off) = vtz_offsets.get(tzid) {
            return Some(IcalTime::FixedOffset(date, hh, mm, ss, off));
        }
    }

    Some(IcalTime::Local(date, hh, mm, ss))
}

fn parse_ical_duration(raw: &str) -> (Option<i64>, Option<i64>) {
    let mut s = raw.trim();
    if s.starts_with('-') {
        return (None, None);
    }
    s = s.trim_start_matches('+');
    if !s.starts_with('P') && !s.starts_with('p') {
        return (None, None);
    }
    s = &s[1..];
    let mut in_time = false;
    let mut num: i64 = 0;
    let mut has_num = false;
    let mut days: i64 = 0;
    let mut secs: i64 = 0;
    for ch in s.chars() {
        match ch {
            'T' | 't' => in_time = true,
            '0'..='9' => {
                num = num.saturating_mul(10).saturating_add((ch as u8 - b'0') as i64);
                has_num = true;
            }
            'W' | 'w' if has_num => {
                days += num * 7;
                secs += num * 7 * 86_400;
                num = 0;
                has_num = false;
            }
            'D' | 'd' if has_num => {
                days += num;
                secs += num * 86_400;
                num = 0;
                has_num = false;
            }
            'H' | 'h' if has_num && in_time => {
                secs += num * 3600;
                num = 0;
                has_num = false;
            }
            'M' | 'm' if has_num && in_time => {
                secs += num * 60;
                num = 0;
                has_num = false;
            }
            'S' | 's' if has_num && in_time => {
                secs += num;
                num = 0;
                has_num = false;
            }
            _ => {
                num = 0;
                has_num = false;
            }
        }
    }
    (
        if secs > 0 { Some(secs) } else { None },
        if days > 0 && !in_time { Some(days) } else { None },
    )
}

pub fn normalize_color_hex(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(format!("#{}", hex.to_ascii_lowercase()));
        }
        if hex.len() == 8 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(format!("#{}", hex[0..6].to_ascii_lowercase()));
        }
        if hex.len() == 3 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            let b: Vec<char> = hex.chars().collect();
            return Some(format!(
                "#{}{}{}{}{}{}",
                b[0], b[0], b[1], b[1], b[2], b[2]
            ));
        }
    }
    // Common RFC 7986 / CSS named calendar colors
    match s.to_ascii_lowercase().as_str() {
        "red" | "crimson" => Some("#ef4444".into()),
        "orange" | "darkorange" => Some("#f97316".into()),
        "amber" | "gold" | "yellow" => Some("#eab308".into()),
        "green" | "forestgreen" | "seagreen" => Some("#22c55e".into()),
        "teal" | "cyan" | "turquoise" => Some("#14b8a6".into()),
        "blue" | "royalblue" | "dodgerblue" => Some("#3b82f6".into()),
        "indigo" => Some("#6366f1".into()),
        "purple" | "violet" | "mediumpurple" => Some("#a855f7".into()),
        "pink" | "hotpink" | "magenta" => Some("#ec4899".into()),
        _ => None,
    }
}

fn parse_byday_token(tok: &str) -> Option<(Option<i32>, u8)> {
    let s = tok.trim().to_ascii_uppercase();
    if s.len() < 2 {
        return None;
    }
    let day_str = &s[s.len() - 2..];
    let wday = match day_str {
        "SU" => 0,
        "MO" => 1,
        "TU" => 2,
        "WE" => 3,
        "TH" => 4,
        "FR" => 5,
        "SA" => 6,
        _ => return None,
    };
    let prefix = &s[..s.len() - 2];
    let ord = if prefix.is_empty() {
        None
    } else {
        prefix.parse::<i32>().ok()
    };
    Some((ord, wday))
}

fn nth_weekday_of_month(year: i32, month: u8, wday: u8, ord: i32) -> Option<CivilDate> {
    let dim = CivilDate::days_in_month(year, month);
    if ord > 0 {
        let first_wd = CivilDate { year, month, day: 1 }.weekday();
        let offset = (wday as i32 - first_wd as i32).rem_euclid(7);
        let day = 1 + offset + (ord - 1) * 7;
        if day >= 1 && day <= dim as i32 {
            return Some(CivilDate {
                year,
                month,
                day: day as u8,
            });
        }
    } else if ord < 0 {
        let last_wd = CivilDate {
            year,
            month,
            day: dim,
        }
        .weekday();
        let offset = (last_wd as i32 - wday as i32).rem_euclid(7);
        let day = dim as i32 - offset + (ord + 1) * 7;
        if day >= 1 && day <= dim as i32 {
            return Some(CivilDate {
                year,
                month,
                day: day as u8,
            });
        }
    }
    None
}

/// Expands an event's start dates that could intersect `target_date` (given its duration).
fn expand_rrule_dates(
    start: &IcalTime,
    rrule: &str,
    target_date: CivilDate,
    span_days: i64,
    vtz_offsets: &HashMap<String, i32>,
) -> Vec<CivilDate> {
    let mut freq = "";
    let mut interval: i64 = 1;
    let mut count: Option<usize> = None;
    let mut until_ts: Option<i64> = None;
    let mut byday: Vec<(Option<i32>, u8)> = Vec::new();
    let mut bymonthday: Vec<i32> = Vec::new();
    let mut bymonth: Vec<u8> = Vec::new();

    for part in rrule.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            match k.trim().to_ascii_uppercase().as_str() {
                "FREQ" => freq = v.trim(),
                "INTERVAL" => {
                    if let Ok(iv) = v.trim().parse::<i64>() {
                        interval = iv.max(1);
                    }
                }
                "COUNT" => {
                    count = v.trim().parse::<usize>().ok();
                }
                "UNTIL" => {
                    if let Some(ut) = parse_ical_time("", v.trim(), vtz_offsets) {
                        until_ts = Some(if ut.is_date() {
                            ut.date().add_days(1).local_midnight_epoch() - 1
                        } else {
                            ut.to_epoch()
                        });
                    }
                }
                "BYDAY" => {
                    for tok in v.split(',') {
                        if let Some(parsed) = parse_byday_token(tok) {
                            byday.push(parsed);
                        }
                    }
                }
                "BYMONTHDAY" => {
                    for tok in v.split(',') {
                        if let Ok(d) = tok.trim().parse::<i32>() {
                            bymonthday.push(d);
                        }
                    }
                }
                "BYMONTH" => {
                    for tok in v.split(',') {
                        if let Ok(m) = tok.trim().parse::<u8>() {
                            if (1..=12).contains(&m) {
                                bymonth.push(m);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let start_date = start.date();
    let window_start = target_date.add_days(-span_days.max(1));
    let window_end = target_date.add_days(1);
    if start_date > window_end {
        return Vec::new();
    }

    let within_until = |d: CivilDate| -> bool {
        if let Some(u) = until_ts {
            start.with_date(d).to_epoch() <= u
        } else {
            true
        }
    };

    let mut matches = Vec::new();
    match freq.to_ascii_uppercase().as_str() {
        "DAILY" => {
            if let Some(max_count) = count {
                let total_steps = ((window_end.to_days() - start_date.to_days()).max(0) / interval)
                    .min(max_count.saturating_sub(1) as i64);
                let first_step = ((window_start.to_days() - start_date.to_days()).max(0) / interval)
                    .max(0);
                for step in first_step..=total_steps {
                    let d = start_date.add_days(step * interval);
                    if d >= window_start && d <= window_end && within_until(d) {
                        matches.push(d);
                    }
                }
            } else {
                let diff = (window_start.to_days() - start_date.to_days()).max(0);
                let mut step = (diff + interval - 1) / interval;
                loop {
                    let d = start_date.add_days(step * interval);
                    if d > window_end || !within_until(d) {
                        break;
                    }
                    if d >= window_start {
                        matches.push(d);
                    }
                    step += 1;
                }
            }
        }
        "WEEKLY" => {
            let days_filter: Vec<u8> = if byday.is_empty() {
                vec![start_date.weekday()]
            } else {
                let mut ws: Vec<u8> = byday.iter().map(|(_, wd)| *wd).collect();
                ws.sort_unstable();
                ws.dedup();
                ws
            };

            // Week anchor (Monday of start_date's week)
            let monday_of = |d: CivilDate| -> i64 {
                let mon_off = (d.weekday() as i64 + 6) % 7;
                d.to_days() - mon_off
            };
            let start_week_mon = monday_of(start_date);

            if let Some(max_count) = count {
                // Walk week-by-week cleanly up to window_end or count limit
                let mut emitted = 0usize;
                let mut week_idx = 0i64;
                'outer: while week_idx < 50_000 {
                    let w_mon = start_week_mon + week_idx * interval * 7;
                    for day_off in 0..7 {
                        let d = CivilDate::from_days(w_mon + day_off);
                        if d < start_date {
                            continue;
                        }
                        if !days_filter.contains(&d.weekday()) {
                            continue;
                        }
                        if !within_until(d) || d > window_end {
                            break 'outer;
                        }
                        emitted += 1;
                        if emitted > max_count {
                            break 'outer;
                        }
                        if d >= window_start {
                            matches.push(d);
                        }
                    }
                    week_idx += 1;
                }
            } else {
                let target_week_mon = monday_of(window_start);
                let weeks_diff = ((target_week_mon - start_week_mon) / 7).max(0);
                let mut week_idx = (weeks_diff / interval).saturating_sub(1);
                loop {
                    let w_mon = start_week_mon + week_idx * interval * 7;
                    if CivilDate::from_days(w_mon) > window_end {
                        break;
                    }
                    for day_off in 0..7 {
                        let d = CivilDate::from_days(w_mon + day_off);
                        if d < start_date || d > window_end {
                            continue;
                        }
                        if days_filter.contains(&d.weekday()) && d >= window_start && within_until(d)
                        {
                            matches.push(d);
                        }
                    }
                    week_idx += 1;
                }
            }
        }
        "MONTHLY" => {
            let start_months = start_date.year as i64 * 12 + (start_date.month as i64 - 1);
            let win_end_months = window_end.year as i64 * 12 + (window_end.month as i64 - 1);
            let mut emitted = 0usize;
            let mut step = if count.is_some() {
                0
            } else {
                let win_start_months =
                    window_start.year as i64 * 12 + (window_start.month as i64 - 1);
                (((win_start_months - start_months).max(0)) / interval).saturating_sub(1)
            };
            'monthly: loop {
                let cur_m = start_months + step * interval;
                if cur_m > win_end_months {
                    break;
                }
                let y = (cur_m / 12) as i32;
                let m = (cur_m % 12) as u8 + 1;
                let dim = CivilDate::days_in_month(y, m);

                let mut cands: Vec<CivilDate> = Vec::new();
                if !byday.is_empty() {
                    for &(ord, wd) in &byday {
                        if let Some(o) = ord {
                            if let Some(d) = nth_weekday_of_month(y, m, wd, o) {
                                cands.push(d);
                            }
                        } else {
                            for day in 1..=dim {
                                let d = CivilDate { year: y, month: m, day };
                                if d.weekday() == wd {
                                    cands.push(d);
                                }
                            }
                        }
                    }
                } else if !bymonthday.is_empty() {
                    for &md in &bymonthday {
                        let day = if md > 0 { md } else { dim as i32 + 1 + md };
                        if day >= 1 && day <= dim as i32 {
                            cands.push(CivilDate {
                                year: y,
                                month: m,
                                day: day as u8,
                            });
                        }
                    }
                } else if start_date.day <= dim {
                    cands.push(CivilDate {
                        year: y,
                        month: m,
                        day: start_date.day,
                    });
                }
                cands.sort();
                cands.dedup();

                for d in cands {
                    if d < start_date {
                        continue;
                    }
                    if !within_until(d) || d > window_end {
                        break 'monthly;
                    }
                    emitted += 1;
                    if let Some(max_c) = count {
                        if emitted > max_c {
                            break 'monthly;
                        }
                    }
                    if d >= window_start {
                        matches.push(d);
                    }
                }
                step += 1;
            }
        }
        "YEARLY" => {
            let months: Vec<u8> = if bymonth.is_empty() {
                vec![start_date.month]
            } else {
                bymonth.clone()
            };
            let mut emitted = 0usize;
            let mut step = if count.is_some() {
                0
            } else {
                (((window_start.year as i64 - start_date.year as i64).max(0)) / interval)
                    .saturating_sub(1)
            };
            'yearly: loop {
                let y = (start_date.year as i64 + step * interval) as i32;
                if y > window_end.year {
                    break;
                }
                let mut cands: Vec<CivilDate> = Vec::new();
                for &m in &months {
                    let dim = CivilDate::days_in_month(y, m);
                    if !byday.is_empty() {
                        for &(ord, wd) in &byday {
                            if let Some(o) = ord {
                                if let Some(d) = nth_weekday_of_month(y, m, wd, o) {
                                    cands.push(d);
                                }
                            }
                        }
                    } else if start_date.day <= dim {
                        cands.push(CivilDate {
                            year: y,
                            month: m,
                            day: start_date.day,
                        });
                    }
                }
                cands.sort();
                cands.dedup();
                for d in cands {
                    if d < start_date {
                        continue;
                    }
                    if !within_until(d) || d > window_end {
                        break 'yearly;
                    }
                    emitted += 1;
                    if let Some(max_c) = count {
                        if emitted > max_c {
                            break 'yearly;
                        }
                    }
                    if d >= window_start {
                        matches.push(d);
                    }
                }
                step += 1;
            }
        }
        _ => {}
    }

    matches.sort();
    matches.dedup();
    matches
}

/// Parses one or more VCALENDAR / VEVENT blocks and returns all occurrences intersecting `target_date`.
pub fn parse_ics_events_for_date(
    ics_text: &str,
    target_date: CivilDate,
    calendar_id: &str,
    calendar_name: &str,
    calendar_color: Option<&str>,
    is_contacts: bool,
) -> Vec<CalendarEvent> {
    let lines = unfold_ical_lines(ics_text);
    let mut vtz_offsets: HashMap<String, i32> = HashMap::new();

    // Pass 1: Extract optional VTIMEZONE TZID -> offset mappings
    let mut in_vtz = false;
    let mut cur_tzid = String::new();
    let mut in_tz_sub = false;
    for line in &lines {
        let up = line.trim().to_ascii_uppercase();
        if up == "BEGIN:VTIMEZONE" {
            in_vtz = true;
            cur_tzid.clear();
            in_tz_sub = false;
            continue;
        }
        if up == "END:VTIMEZONE" {
            in_vtz = false;
            in_tz_sub = false;
            continue;
        }
        if !in_vtz {
            continue;
        }
        if up == "BEGIN:STANDARD" || up == "BEGIN:DAYLIGHT" {
            in_tz_sub = true;
            continue;
        }
        if up == "END:STANDARD" || up == "END:DAYLIGHT" {
            in_tz_sub = false;
            continue;
        }
        if let Some((name, _, val)) = split_ical_prop(line) {
            let prop = name.trim().to_ascii_uppercase();
            if prop == "TZID" {
                cur_tzid = val.trim().trim_matches('"').to_string();
            } else if in_tz_sub && prop == "TZOFFSETTO" && !cur_tzid.is_empty() {
                if let Some(off) = parse_tz_offset_secs(val) {
                    vtz_offsets.entry(cur_tzid.clone()).or_insert(off);
                }
            }
        }
    }

    // Pass 2: Extract VEVENT blocks (ignoring nested VALARM blocks)
    let mut raw_events: Vec<RawVEvent> = Vec::new();
    let mut cur: Option<RawVEvent> = None;
    let mut alarm_depth: usize = 0;

    for line in &lines {
        let up = line.trim().to_ascii_uppercase();
        if up == "BEGIN:VEVENT" {
            cur = Some(RawVEvent {
                uid: String::new(),
                summary: String::new(),
                status: String::new(),
                dtstart: None,
                dtend: None,
                duration_secs: None,
                duration_days: None,
                color: None,
                rrule: None,
                exdates: Vec::new(),
                recurrence_id: None,
            });
            alarm_depth = 0;
            continue;
        }
        if up == "END:VEVENT" {
            if let Some(ev) = cur.take() {
                raw_events.push(ev);
            }
            alarm_depth = 0;
            continue;
        }
        if up == "BEGIN:VALARM" {
            alarm_depth += 1;
            continue;
        }
        if up == "END:VALARM" {
            alarm_depth = alarm_depth.saturating_sub(1);
            continue;
        }
        if alarm_depth > 0 {
            continue;
        }
        let Some(ref mut ev) = cur else {
            continue;
        };
        let Some((name, params, val)) = split_ical_prop(line) else {
            continue;
        };
        match name.trim().to_ascii_uppercase().as_str() {
            "UID" => ev.uid = val.trim().to_string(),
            "SUMMARY" => ev.summary = unescape_ical_text(val),
            "STATUS" => ev.status = val.trim().to_ascii_uppercase(),
            "DTSTART" => ev.dtstart = parse_ical_time(params, val, &vtz_offsets),
            "DTEND" => ev.dtend = parse_ical_time(params, val, &vtz_offsets),
            "DURATION" => {
                let (secs, days) = parse_ical_duration(val);
                ev.duration_secs = secs;
                ev.duration_days = days;
            }
            "COLOR" => ev.color = normalize_color_hex(val),
            "RRULE" => ev.rrule = Some(val.trim().to_string()),
            "EXDATE" => {
                for item in val.split(',') {
                    if let Some(t) = parse_ical_time(params, item, &vtz_offsets) {
                        ev.exdates.push(t);
                    }
                }
            }
            "RECURRENCE-ID" => ev.recurrence_id = parse_ical_time(params, val, &vtz_offsets),
            _ => {}
        }
    }

    // Track detached RECURRENCE-ID overrides so master RRULE doesn't duplicate modified instances
    let mut overridden_keys: HashSet<(String, CivilDate)> = HashSet::new();
    for ev in &raw_events {
        if let Some(ref rid) = ev.recurrence_id {
            if !ev.uid.is_empty() {
                overridden_keys.insert((ev.uid.clone(), rid.date()));
            }
        }
    }

    let today_start = target_date.local_midnight_epoch();
    let today_end = target_date.add_days(1).local_midnight_epoch();
    let cal_color_norm = calendar_color.and_then(normalize_color_hex);

    let mut result: Vec<CalendarEvent> = Vec::new();
    for ev in raw_events {
        if ev.status == "CANCELLED" {
            continue;
        }
        let Some(ref dtstart) = ev.dtstart else {
            continue;
        };
        let is_all_day = dtstart.is_date();
        let summary = if ev.summary.trim().is_empty() {
            "(No Title)".to_string()
        } else {
            ev.summary.clone()
        };
        let color = ev.color.clone().or_else(|| cal_color_norm.clone());

        if is_all_day {
            let start_d = dtstart.date();
            let span_days = if let Some(ref end_t) = ev.dtend {
                (end_t.date().to_days() - start_d.to_days()).max(1)
            } else {
                ev.duration_days.unwrap_or(1).max(1)
            };

            let occ_starts: Vec<CivilDate> = if let Some(ref rrule) = ev.rrule {
                expand_rrule_dates(dtstart, rrule, target_date, span_days, &vtz_offsets)
            } else {
                vec![start_d]
            };

            let ex_days: HashSet<CivilDate> = ev.exdates.iter().map(|t| t.date()).collect();
            for occ_d in occ_starts {
                if ex_days.contains(&occ_d) {
                    continue;
                }
                if ev.recurrence_id.is_none()
                    && !ev.uid.is_empty()
                    && overridden_keys.contains(&(ev.uid.clone(), occ_d))
                {
                    continue;
                }
                let end_d = occ_d.add_days(span_days);
                if occ_d <= target_date && target_date < end_d {
                    result.push(CalendarEvent {
                        uid: ev.uid.clone(),
                        summary: summary.clone(),
                        start_ts: today_start,
                        end_ts: today_end,
                        is_all_day: true,
                        calendar_id: calendar_id.to_string(),
                        calendar_name: calendar_name.to_string(),
                        color: color.clone(),
                        is_contacts,
                    });
                }
            }
        } else {
            let orig_start_ts = dtstart.to_epoch();
            let dur_secs = if let Some(ref end_t) = ev.dtend {
                (end_t.to_epoch() - orig_start_ts).max(0)
            } else {
                ev.duration_secs.unwrap_or(0).max(0)
            };
            let span_days = (dur_secs / 86_400) + 1;

            let occ_starts: Vec<CivilDate> = if let Some(ref rrule) = ev.rrule {
                expand_rrule_dates(dtstart, rrule, target_date, span_days, &vtz_offsets)
            } else {
                vec![dtstart.date()]
            };

            let ex_days: HashSet<CivilDate> = ev.exdates.iter().map(|t| t.date()).collect();
            let ex_epochs: HashSet<i64> = ev.exdates.iter().map(|t| t.to_epoch()).collect();

            for occ_d in occ_starts {
                let occ_start_t = dtstart.with_date(occ_d);
                let occ_start_ts = occ_start_t.to_epoch();
                if ex_days.contains(&occ_d) || ex_epochs.contains(&occ_start_ts) {
                    continue;
                }
                if ev.recurrence_id.is_none()
                    && !ev.uid.is_empty()
                    && overridden_keys.contains(&(ev.uid.clone(), occ_d))
                {
                    continue;
                }
                let occ_end_ts = occ_start_ts + dur_secs;
                let intersects = if dur_secs > 0 {
                    occ_start_ts < today_end && occ_end_ts > today_start
                } else {
                    occ_start_ts >= today_start && occ_start_ts < today_end
                };
                if intersects {
                    result.push(CalendarEvent {
                        uid: ev.uid.clone(),
                        summary: summary.clone(),
                        start_ts: occ_start_ts,
                        end_ts: occ_end_ts,
                        is_all_day: false,
                        calendar_id: calendar_id.to_string(),
                        calendar_name: calendar_name.to_string(),
                        color: color.clone(),
                        is_contacts,
                    });
                }
            }
        }
    }

    result
}

// ============================================================================
// Cross-DE Calendar Providers (EDS D-Bus, KDE Akonadi, Local/URL .ics)
// ============================================================================

#[derive(Debug, Clone)]
struct EdsSourceMeta {
    uid: String,
    parent: String,
    display_name: String,
    enabled: bool,
    collection_calendar_enabled: Option<bool>,
    has_calendar: bool,
    calendar_backend: String,
    calendar_color: Option<String>,
    calendar_selected: bool,
}

fn parse_eds_source_ini(uid: &str, ini: &str) -> EdsSourceMeta {
    let mut section = "";
    let mut meta = EdsSourceMeta {
        uid: uid.to_string(),
        parent: String::new(),
        display_name: String::new(),
        enabled: true,
        collection_calendar_enabled: None,
        has_calendar: false,
        calendar_backend: String::new(),
        calendar_color: None,
        calendar_selected: true,
    };

    for raw_line in ini.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = &line[1..line.len() - 1];
            if section == "Calendar" {
                meta.has_calendar = true;
            }
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match section {
            "Data Source" => match key {
                "DisplayName" => meta.display_name = val.to_string(),
                "Enabled" => meta.enabled = val.eq_ignore_ascii_case("true"),
                "Parent" => meta.parent = val.to_string(),
                _ => {}
            },
            "Collection" => {
                if key == "CalendarEnabled" {
                    meta.collection_calendar_enabled = Some(val.eq_ignore_ascii_case("true"));
                }
            }
            "Calendar" => match key {
                "BackendName" => meta.calendar_backend = val.to_string(),
                "Color" => meta.calendar_color = normalize_color_hex(val),
                "Selected" => meta.calendar_selected = val.eq_ignore_ascii_case("true"),
                _ => {}
            },
            _ => {}
        }
    }
    if meta.display_name.is_empty() {
        meta.display_name = uid.to_string();
    }
    meta
}

fn fetch_eds_calendars(
    conn: &gio::DBusConnection,
    today: CivilDate,
) -> Option<(Vec<CalendarSourceInfo>, Vec<CalendarEvent>)> {
    let reply = conn
        .call_sync(
            Some("org.gnome.evolution.dataserver.Sources5"),
            "/org/gnome/evolution/dataserver/SourceManager",
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
            None,
            Some(VariantTy::new("(a{oa{sa{sv}}})").ok()?),
            gio::DBusCallFlags::NONE,
            2500,
            gio::Cancellable::NONE,
        )
        .ok()?;

    let root = reply.child_value(0);
    let mut all_sources: HashMap<String, EdsSourceMeta> = HashMap::new();

    for i in 0..root.n_children() {
        let entry = root.child_value(i);
        let ifaces = entry.child_value(1);
        for j in 0..ifaces.n_children() {
            let iface_entry = ifaces.child_value(j);
            let iface_key_v = iface_entry.child_value(0);
            let iface_name = iface_key_v.str().unwrap_or_default();
            if iface_name != "org.gnome.evolution.dataserver.Source" {
                continue;
            }
            let props = iface_entry.child_value(1);
            let mut uid = String::new();
            let mut data = String::new();
            for k in 0..props.n_children() {
                let p = props.child_value(k);
                let pname_v = p.child_value(0);
                let pname = pname_v.str().unwrap_or_default();
                let pval_v = p.child_value(1);
                let pval = pval_v.as_variant().unwrap_or(pval_v);
                if pname == "UID" {
                    uid = pval.str().unwrap_or_default().to_string();
                } else if pname == "Data" {
                    data = pval.str().unwrap_or_default().to_string();
                }
            }
            if !uid.is_empty() && !data.is_empty() {
                let meta = parse_eds_source_ini(&uid, &data);
                all_sources.insert(uid, meta);
            }
        }
    }

    // Check enabled chain up through parent collection sources
    let is_effectively_enabled = |meta: &EdsSourceMeta| -> bool {
        if !meta.enabled || !meta.calendar_selected {
            return false;
        }
        let mut cur_parent = meta.parent.as_str();
        let mut depth = 0;
        while !cur_parent.is_empty() && depth < 6 {
            if let Some(p) = all_sources.get(cur_parent) {
                if !p.enabled || p.collection_calendar_enabled == Some(false) {
                    return false;
                }
                cur_parent = p.parent.as_str();
            } else {
                break;
            }
            depth += 1;
        }
        true
    };

    let mut cal_sources: Vec<CalendarSourceInfo> = Vec::new();
    let mut cal_metas: Vec<EdsSourceMeta> = all_sources
        .values()
        .filter(|m| m.has_calendar && is_effectively_enabled(m))
        .cloned()
        .collect();
    cal_metas.sort_by(|a, b| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()));

    let q_start = format_utc_ical_stamp(today.add_days(-2).local_midnight_epoch());
    let q_end = format_utc_ical_stamp(today.add_days(3).local_midnight_epoch());
    let query = format!("(occur-in-time-range? (make-time \"{q_start}\") (make-time \"{q_end}\"))");

    let mut all_events: Vec<CalendarEvent> = Vec::new();

    for meta in cal_metas {
        let is_contacts = meta.calendar_backend.eq_ignore_ascii_case("contacts");
        cal_sources.push(CalendarSourceInfo {
            id: meta.uid.clone(),
            name: meta.display_name.clone(),
            color: meta.calendar_color.clone(),
            backend: format!("eds:{}", meta.calendar_backend),
            is_contacts,
        });

        let open_res = conn.call_sync(
            Some("org.gnome.evolution.dataserver.Calendar8"),
            "/org/gnome/evolution/dataserver/CalendarFactory",
            "org.gnome.evolution.dataserver.CalendarFactory",
            "OpenCalendar",
            Some(&(meta.uid.as_str(),).to_variant()),
            Some(VariantTy::new("(ss)").ok()?),
            gio::DBusCallFlags::NONE,
            2500,
            gio::Cancellable::NONE,
        );
        let Ok(opened) = open_res else {
            continue;
        };
        let obj_path = opened.child_value(0).str().unwrap_or_default().to_string();
        let bus_name = opened.child_value(1).str().unwrap_or_default().to_string();
        if obj_path.is_empty() || bus_name.is_empty() {
            continue;
        }

        let _ = conn.call_sync(
            Some(bus_name.as_str()),
            obj_path.as_str(),
            "org.gnome.evolution.dataserver.Calendar",
            "Open",
            None,
            None,
            gio::DBusCallFlags::NONE,
            2500,
            gio::Cancellable::NONE,
        );

        if let Ok(list_res) = conn.call_sync(
            Some(bus_name.as_str()),
            obj_path.as_str(),
            "org.gnome.evolution.dataserver.Calendar",
            "GetObjectList",
            Some(&(query.as_str(),).to_variant()),
            Some(VariantTy::new("(as)").ok()?),
            gio::DBusCallFlags::NONE,
            3000,
            gio::Cancellable::NONE,
        ) {
            let arr = list_res.child_value(0);
            let mut combined_ics = String::new();
            for idx in 0..arr.n_children() {
                if let Some(ics_obj) = arr.child_value(idx).str() {
                    combined_ics.push_str(ics_obj);
                    combined_ics.push('\n');
                }
            }
            if !combined_ics.is_empty() {
                let mut evs = parse_ics_events_for_date(
                    &combined_ics,
                    today,
                    &meta.uid,
                    &meta.display_name,
                    meta.calendar_color.as_deref(),
                    is_contacts,
                );
                all_events.append(&mut evs);
            }
        }

        let _ = conn.call_sync(
            Some(bus_name.as_str()),
            obj_path.as_str(),
            "org.gnome.evolution.dataserver.Calendar",
            "Close",
            None,
            None,
            gio::DBusCallFlags::NONE,
            1500,
            gio::Cancellable::NONE,
        );
    }

    Some((cal_sources, all_events))
}

fn dbus_name_has_owner(conn: &gio::DBusConnection, name: &str) -> bool {
    conn.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(name,).to_variant()),
        VariantTy::new("(b)").ok(),
        gio::DBusCallFlags::NONE,
        800,
        gio::Cancellable::NONE,
    )
    .ok()
    .and_then(|v| v.child_value(0).get::<bool>())
    .unwrap_or(false)
}

fn command_in_path(bin: &str) -> bool {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.join(bin).is_file() {
                return true;
            }
        }
    }
    false
}

/// Reads KDE Plasma calendar colors from `~/.config/eventviewsrc` (`[Resources Colors]`).
pub fn read_kde_eventviews_colors() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config")
        });
    let Ok(content) = fs::read_to_string(base.join("eventviewsrc")) else {
        return map;
    };
    parse_kde_eventviews_colors_str(&content, &mut map);
    map
}

fn parse_kde_eventviews_colors_str(content: &str, out: &mut HashMap<String, String>) {
    let mut in_colors = false;
    for raw in content.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_colors = line.eq_ignore_ascii_case("[Resources Colors]");
            continue;
        }
        if !in_colors {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_string();
        let val = v.trim();
        if let Some(hex) = normalize_color_hex(val) {
            out.insert(key, hex);
        } else {
            let nums: Vec<u8> = val
                .split(',')
                .filter_map(|p| p.trim().parse::<u8>().ok())
                .collect();
            if nums.len() >= 3 {
                out.insert(key, format!("#{:02x}{:02x}{:02x}", nums[0], nums[1], nums[2]));
            }
        }
    }
}

fn fetch_kde_akonadi_calendars(
    conn: &gio::DBusConnection,
    today: CivilDate,
) -> (Vec<CalendarSourceInfo>, Vec<CalendarEvent>, Option<String>) {
    let akonadi_running = dbus_name_has_owner(conn, "org.freedesktop.Akonadi.Control");
    let kde_colors = read_kde_eventviews_colors();
    let default_kde_color = kde_colors.values().next().cloned();
    let mut sources = Vec::new();
    let mut events = Vec::new();

    if command_in_path("konsolekalendar") {
        let date_arg = format!("{:04}-{:02}-{:02}", today.year, today.month, today.day);
        if let Ok(out) = Command::new("konsolekalendar")
            .args([
                "--view",
                "--date",
                &date_arg,
                "--export-type",
                "ical",
            ])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let mut evs = parse_ics_events_for_date(
                    &text,
                    today,
                    "kde:akonadi",
                    "KDE Calendar",
                    default_kde_color.as_deref(),
                    false,
                );
                sources.push(CalendarSourceInfo {
                    id: "kde:akonadi".into(),
                    name: "KDE Calendar (Akonadi)".into(),
                    color: default_kde_color.clone(),
                    backend: "kde".into(),
                    is_contacts: false,
                });
                events.append(&mut evs);
                return (sources, events, None);
            }
        }
    }

    // Fallback to standard local KOrganizer .ics if present
    let data_home = std::env::var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/share")
        });
    let std_ics = data_home.join("korganizer/std.ics");
    if std_ics.is_file() {
        if let Ok(text) = fs::read_to_string(&std_ics) {
            let mut evs = parse_ics_events_for_date(
                &text,
                today,
                "kde:local",
                "KOrganizer Local",
                default_kde_color.as_deref(),
                false,
            );
            sources.push(CalendarSourceInfo {
                id: "kde:local".into(),
                name: "KOrganizer Local".into(),
                color: default_kde_color,
                backend: "kde-ics".into(),
                is_contacts: false,
            });
            events.append(&mut evs);
        }
    }

    let hint = if akonadi_running && !command_in_path("konsolekalendar") {
        Some(
            "KDE Akonadi detected — install 'konsolekalendar' for automatic KDE Online Accounts sync, or configure an ICS file/URL below."
                .to_string(),
        )
    } else {
        None
    };

    (sources, events, hint)
}

fn load_ics_from_dir(
    dir: &Path,
    depth: usize,
    today: CivilDate,
    inherited_color: Option<&str>,
    sources: &mut Vec<CalendarSourceInfo>,
    events: &mut Vec<CalendarEvent>,
) {
    if depth > 2 {
        return;
    }
    let dir_color = fs::read_to_string(dir.join("color"))
        .ok()
        .and_then(|s| normalize_color_hex(&s))
        .or_else(|| inherited_color.map(|s| s.to_string()));
    let cal_name = fs::read_to_string(dir.join("displayname"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            dir.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Local Calendar")
                .to_string()
        });
    let cal_id = format!("ics:{}", dir.display());

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut found_ics_here = false;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            load_ics_from_dir(
                &p,
                depth + 1,
                today,
                dir_color.as_deref(),
                sources,
                events,
            );
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("ics"))
            .unwrap_or(false)
        {
            found_ics_here = true;
            if let Ok(text) = fs::read_to_string(&p) {
                let mut evs = parse_ics_events_for_date(
                    &text,
                    today,
                    &cal_id,
                    &cal_name,
                    dir_color.as_deref(),
                    false,
                );
                events.append(&mut evs);
            }
        }
    }
    if found_ics_here {
        sources.push(CalendarSourceInfo {
            id: cal_id,
            name: cal_name,
            color: dir_color,
            backend: "ics-dir".into(),
            is_contacts: false,
        });
    }
}

fn fetch_custom_ics(
    raw_spec: &str,
    today: CivilDate,
) -> (Vec<CalendarSourceInfo>, Vec<CalendarEvent>, Option<String>) {
    let spec = raw_spec.trim();
    if spec.is_empty() {
        return (Vec::new(), Vec::new(), None);
    }

    let mut sources = Vec::new();
    let mut events = Vec::new();

    let normalized_url = if let Some(rest) = spec.strip_prefix("webcal://") {
        Some(format!("https://{rest}"))
    } else if spec.starts_with("https://") || spec.starts_with("http://") {
        Some(spec.to_string())
    } else {
        None
    };

    if let Some(url) = normalized_url {
        match Command::new("curl")
            .args(["-fsSL", "--max-time", "8", "-A", "BallistaCalendar/1.0", &url])
            .output()
        {
            Ok(out) if out.status.success() => {
                let text = String::from_utf8_lossy(&out.stdout);
                let cal_name = extract_ical_calname(&text).unwrap_or_else(|| "ICS Feed".to_string());
                let cal_color = extract_ical_calcolor(&text);
                let mut evs = parse_ics_events_for_date(
                    &text,
                    today,
                    "ics:url",
                    &cal_name,
                    cal_color.as_deref(),
                    false,
                );
                sources.push(CalendarSourceInfo {
                    id: "ics:url".into(),
                    name: cal_name,
                    color: cal_color,
                    backend: "ics-url".into(),
                    is_contacts: false,
                });
                events.append(&mut evs);
                return (sources, events, None);
            }
            _ => {
                return (
                    sources,
                    events,
                    Some("Could not fetch ICS URL — verify the link and network connectivity.".into()),
                );
            }
        }
    }

    let expanded = if let Some(rest) = spec.strip_prefix("~/") {
        PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(rest)
    } else {
        PathBuf::from(spec)
    };

    if expanded.is_file() {
        if let Ok(text) = fs::read_to_string(&expanded) {
            let cal_name = extract_ical_calname(&text).unwrap_or_else(|| {
                expanded
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Local ICS")
                    .to_string()
            });
            let cal_color = extract_ical_calcolor(&text);
            let id = format!("ics:{}", expanded.display());
            let mut evs = parse_ics_events_for_date(
                &text,
                today,
                &id,
                &cal_name,
                cal_color.as_deref(),
                false,
            );
            sources.push(CalendarSourceInfo {
                id,
                name: cal_name,
                color: cal_color,
                backend: "ics-file".into(),
                is_contacts: false,
            });
            events.append(&mut evs);
            return (sources, events, None);
        }
    } else if expanded.is_dir() {
        load_ics_from_dir(&expanded, 0, today, None, &mut sources, &mut events);
        return (sources, events, None);
    }

    (
        sources,
        events,
        Some("ICS path not found — enter a valid .ics file, folder, or https:// URL.".into()),
    )
}

fn extract_ical_calname(ics: &str) -> Option<String> {
    for line in unfold_ical_lines(ics) {
        if let Some((name, _, val)) = split_ical_prop(&line) {
            let prop = name.trim().to_ascii_uppercase();
            if prop == "X-WR-CALNAME" || prop == "NAME" {
                let clean = unescape_ical_text(val);
                if !clean.is_empty() {
                    return Some(clean);
                }
            }
        }
    }
    None
}

fn extract_ical_calcolor(ics: &str) -> Option<String> {
    for line in unfold_ical_lines(ics) {
        if let Some((name, _, val)) = split_ical_prop(&line) {
            let prop = name.trim().to_ascii_uppercase();
            if prop == "X-APPLE-CALENDAR-COLOR" || prop == "X-OUTLOOK-COLOR" {
                if let Some(c) = normalize_color_hex(val) {
                    return Some(c);
                }
            }
        }
    }
    None
}

fn dedupe_and_sort_events(events: &mut Vec<CalendarEvent>) {
    let mut seen: HashSet<(String, String, i64, bool)> = HashSet::new();
    events.retain(|e| {
        let key = (
            e.calendar_id.clone(),
            if e.uid.is_empty() {
                e.summary.clone()
            } else {
                e.uid.clone()
            },
            e.start_ts,
            e.is_all_day,
        );
        seen.insert(key)
    });
    events.sort_by(|a, b| {
        b.is_all_day
            .cmp(&a.is_all_day)
            .then_with(|| a.start_ts.cmp(&b.start_ts))
            .then_with(|| a.end_ts.cmp(&b.end_ts))
            .then_with(|| a.summary.to_lowercase().cmp(&b.summary.to_lowercase()))
    });
}

// ============================================================================
// Lazy Shared Background Calendar Service (0% CPU When Idle)
// ============================================================================

#[derive(Debug, Clone)]
pub(crate) struct CalendarSnapshot {
    date: CivilDate,
    sources: Vec<CalendarSourceInfo>,
    events: Vec<CalendarEvent>,
    status_hint: Option<String>,
    fetched_at: Option<Instant>,
    revision: u64,
}

impl Default for CalendarSnapshot {
    fn default() -> Self {
        Self {
            date: CivilDate::today_local(),
            sources: Vec::new(),
            events: Vec::new(),
            status_hint: None,
            fetched_at: None,
            revision: 0,
        }
    }
}

struct ServiceState {
    snapshot: CalendarSnapshot,
    source_mode: usize,
    custom_ics: String,
    last_requested: Option<Instant>,
    force_refresh: bool,
}

pub struct CalendarService {
    state: Arc<Mutex<ServiceState>>,
    cv: Arc<Condvar>,
}

static CALENDAR_SINGLETON: OnceLock<Arc<CalendarService>> = OnceLock::new();

impl CalendarService {
    pub fn global() -> Arc<Self> {
        CALENDAR_SINGLETON
            .get_or_init(|| {
                let state = Arc::new(Mutex::new(ServiceState {
                    snapshot: CalendarSnapshot::default(),
                    source_mode: 0,
                    custom_ics: String::new(),
                    last_requested: None,
                    force_refresh: false,
                }));
                let cv = Arc::new(Condvar::new());
                let svc = Arc::new(Self {
                    state: state.clone(),
                    cv: cv.clone(),
                });

                let st_bg = state.clone();
                let cv_bg = cv.clone();
                std::thread::spawn(move || {
                    let mut cached_bus: Option<gio::DBusConnection> = None;
                    loop {
                        let (mode, ics_spec) = {
                            let mut guard = st_bg.lock().unwrap();
                            loop {
                                let active = guard
                                    .last_requested
                                    .map(|t| t.elapsed() < Duration::from_secs(IDLE_SLEEP_AFTER_SECS))
                                    .unwrap_or(false);
                                if !active {
                                    guard = cv_bg.wait(guard).unwrap();
                                    continue;
                                }
                                let today = CivilDate::today_local();
                                let needs_now = guard.force_refresh
                                    || guard.snapshot.fetched_at.is_none()
                                    || guard.snapshot.date != today
                                    || guard
                                        .snapshot
                                        .fetched_at
                                        .map(|t| t.elapsed() >= Duration::from_secs(REFRESH_CADENCE_SECS))
                                        .unwrap_or(true);
                                if needs_now {
                                    guard.force_refresh = false;
                                    break (guard.source_mode, guard.custom_ics.clone());
                                }
                                let wait_for = Duration::from_secs(15);
                                let (g, _) = cv_bg.wait_timeout(guard, wait_for).unwrap();
                                guard = g;
                            }
                        };

                        if cached_bus.as_ref().map(|c| c.is_closed()).unwrap_or(true) {
                            cached_bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok();
                        }

                        let today = CivilDate::today_local();
                        let snap = poll_calendars(cached_bus.as_ref(), mode, &ics_spec, today);

                        {
                            let mut guard = st_bg.lock().unwrap();
                            let next_rev = guard.snapshot.revision.wrapping_add(1);
                            guard.snapshot = CalendarSnapshot {
                                revision: next_rev,
                                ..snap
                            };
                        }
                    }
                });

                svc
            })
            .clone()
    }

    pub(crate) fn snapshot(&self, source_mode: usize, custom_ics: &str) -> CalendarSnapshot {
        let mut guard = self.state.lock().unwrap();
        let was_idle = guard
            .last_requested
            .map(|t| t.elapsed() >= Duration::from_secs(IDLE_SLEEP_AFTER_SECS))
            .unwrap_or(true);
        let config_changed =
            guard.source_mode != source_mode || guard.custom_ics != custom_ics.trim();
        guard.last_requested = Some(Instant::now());
        if config_changed {
            guard.source_mode = source_mode;
            guard.custom_ics = custom_ics.trim().to_string();
            guard.force_refresh = true;
        }
        if was_idle || config_changed || guard.snapshot.fetched_at.is_none() {
            self.cv.notify_one();
        }
        guard.snapshot.clone()
    }

    pub fn request_refresh(&self, source_mode: usize, custom_ics: &str) {
        let mut guard = self.state.lock().unwrap();
        guard.last_requested = Some(Instant::now());
        guard.source_mode = source_mode;
        guard.custom_ics = custom_ics.trim().to_string();
        guard.force_refresh = true;
        self.cv.notify_one();
    }
}

fn poll_calendars(
    bus: Option<&gio::DBusConnection>,
    source_mode: usize,
    custom_ics: &str,
    today: CivilDate,
) -> CalendarSnapshot {
    let mut sources: Vec<CalendarSourceInfo> = Vec::new();
    let mut events: Vec<CalendarEvent> = Vec::new();
    let mut status_hint: Option<String> = None;

    match source_mode {
        1 => {
            // GNOME / Evolution (EDS)
            if let Some(conn) = bus {
                if let Some((s, e)) = fetch_eds_calendars(conn, today) {
                    sources = s;
                    events = e;
                } else {
                    status_hint = Some(
                        "Evolution Data Server not detected. Configure Online Accounts in Settings or switch Source to ICS File / URL."
                            .into(),
                    );
                }
            }
        }
        2 => {
            // KDE Plasma (Akonadi)
            if let Some(conn) = bus {
                let (s, e, hint) = fetch_kde_akonadi_calendars(conn, today);
                sources = s;
                events = e;
                status_hint = hint;
            }
        }
        3 => {
            // Custom ICS File / Folder / URL
            let (s, e, hint) = fetch_custom_ics(custom_ics, today);
            sources = s;
            events = e;
            status_hint = hint.or_else(|| {
                if custom_ics.trim().is_empty() {
                    Some("Enter a local .ics file, vdirsyncer/khal folder, or https:// calendar URL above.".into())
                } else {
                    None
                }
            });
        }
        _ => {
            // Auto across GNOME / Cinnamon / Budgie (EDS), KDE (Akonadi), and XFCE / WMs (.ics)
            let mut found_desktop = false;
            if let Some(conn) = bus {
                if let Some((mut s, mut e)) = fetch_eds_calendars(conn, today) {
                    if !s.is_empty() {
                        found_desktop = true;
                        sources.append(&mut s);
                        events.append(&mut e);
                    }
                }
                if !found_desktop {
                    let (mut s, mut e, hint) = fetch_kde_akonadi_calendars(conn, today);
                    if !s.is_empty() {
                        found_desktop = true;
                        sources.append(&mut s);
                        events.append(&mut e);
                    }
                    if hint.is_some() {
                        status_hint = hint;
                    }
                }
            }
            if !custom_ics.trim().is_empty() {
                let (mut s, mut e, hint) = fetch_custom_ics(custom_ics, today);
                if !s.is_empty() {
                    sources.append(&mut s);
                    events.append(&mut e);
                }
                if status_hint.is_none() {
                    status_hint = hint;
                }
            }
            if !found_desktop && sources.is_empty() && status_hint.is_none() {
                status_hint = Some(
                    "No desktop Online Accounts calendar found. Add an account in Desktop Settings (GNOME/KDE) or enter an .ics file/URL above."
                        .into(),
                );
            }
        }
    }

    dedupe_and_sort_events(&mut events);

    CalendarSnapshot {
        date: today,
        sources,
        events,
        status_hint,
        fetched_at: Some(Instant::now()),
        revision: 0,
    }
}

// ============================================================================
// Ballista Calendar Action (Paged Keys + Vertical-Scrolling Dials)
// ============================================================================

pub struct CalendarAction {
    surface: SlotSurface,
    disable_events: bool,
    source_mode: usize,
    calendar_filter: String, // "" = All Enabled Calendars, or specific calendar_id
    custom_ics: String,
    hide_past: bool,
    include_birthdays: bool,
    use_24h: bool,
    auto_return_idx: usize, // 0=5s, 1=10s (default), 2=15s, 3=30s, 4=Never
    accent_color: String,

    current_page: usize, // discrete target page: 0 = Today's Date, 1..=N = Events
    visual_pos: f64,     // continuous spring-animated scroll position
    target_pos: f64,     // continuous scroll target (supports forward wrap N -> N+1 on Keys)
    anim_active: bool,
    last_anim_step: Option<Instant>,
    last_interaction: Option<Instant>,
    last_rotate_at: Option<Instant>,
    pending_refresh_rev: Option<u64>,
    cached_snapshot: CalendarSnapshot,
    card_cache: Mutex<CardPixelCache>,
    last_rendered_key: String,
}

impl CalendarAction {
    pub fn new() -> Self {
        Self {
            surface: SlotSurface::Key,
            disable_events: false,
            source_mode: 0,
            calendar_filter: String::new(),
            custom_ics: String::new(),
            hide_past: false,
            include_birthdays: true,
            use_24h: false,
            auto_return_idx: 1, // 10 seconds default
            accent_color: "#9146ff".to_string(),
            current_page: 0,
            visual_pos: 0.0,
            target_pos: 0.0,
            anim_active: false,
            last_anim_step: None,
            last_interaction: None,
            last_rotate_at: None,
            pending_refresh_rev: None,
            cached_snapshot: CalendarSnapshot::default(),
            card_cache: Mutex::new(CardPixelCache::default()),
            last_rendered_key: String::new(),
        }
    }

    fn animate_to(&mut self, target_page: usize, continuous_target: f64) {
        self.current_page = target_page;
        self.target_pos = continuous_target;
        if (self.target_pos - self.visual_pos).abs() < 0.004 {
            self.visual_pos = target_page as f64;
            self.target_pos = target_page as f64;
            self.anim_active = false;
            self.last_anim_step = None;
        } else {
            self.anim_active = true;
            if self.last_anim_step.is_none() {
                self.last_anim_step = Some(Instant::now());
            }
        }
    }

    fn snap_to_page(&mut self, page: usize) {
        self.current_page = page;
        self.visual_pos = page as f64;
        self.target_pos = page as f64;
        self.anim_active = false;
        self.last_anim_step = None;
    }

    /// Advances the continuous spring one tick. Returns `true` if a redraw frame should be emitted.
    fn step_spring(&mut self) -> bool {
        if !self.anim_active {
            return false;
        }
        let now = Instant::now();
        let dt = self
            .last_anim_step
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(0.016)
            .clamp(0.004, 0.05);
        self.last_anim_step = Some(now);

        let diff = self.target_pos - self.visual_pos;
        let factor = 1.0 - (-SPRING_STIFFNESS * dt).exp();
        self.visual_pos += diff * factor;

        if (self.target_pos - self.visual_pos).abs() < 0.004 {
            // Land crisply on final integer page (normalizing wrapped N+1 -> 0 seamlessly)
            self.visual_pos = self.current_page as f64;
            self.target_pos = self.current_page as f64;
            self.anim_active = false;
            self.last_anim_step = None;
        }
        true
    }

    fn card_cache_key(&self, today: CivilDate) -> String {
        let now_min = unsafe { libc::time(std::ptr::null_mut()) } / 60;
        format!(
            "{}-{}-{}:{}:{}:{}:{}:{}:{}:{}:{}",
            today.year,
            today.month,
            today.day,
            now_min,
            self.disable_events as u8,
            self.cached_snapshot.revision,
            self.use_24h as u8,
            self.hide_past as u8,
            self.include_birthdays as u8,
            self.calendar_filter,
            self.accent_color
        )
    }

    fn cached_key_card_pixels(
        &self,
        today: CivilDate,
        events: &[&CalendarEvent],
        page: usize,
    ) -> Option<Vec<u8>> {
        let key = self.card_cache_key(today);
        {
            let mut cache = self.card_cache.lock().unwrap();
            if cache.cache_key != key {
                cache.cache_key = key.clone();
                cache.key_cards.clear();
                cache.dial_cards.clear();
            } else if let Some(bytes) = cache.key_cards.get(&page) {
                return Some(bytes.clone());
            }
        }

        let surf =
            cairo::ImageSurface::create(cairo::Format::ARgb32, KEY_CACHE_SIZE, KEY_CACHE_SIZE)
                .ok()?;
        {
            let cr = cairo::Context::new(&surf).ok()?;
            self.render_key_card_body(
                &cr,
                KEY_CACHE_SIZE as f64,
                KEY_CACHE_SIZE as f64,
                today,
                events,
                page,
            );
        }
        let data = surf.take_data().ok()?.to_vec();
        {
            let mut cache = self.card_cache.lock().unwrap();
            if cache.cache_key == key {
                cache.key_cards.insert(page, data.clone());
            }
        }
        Some(data)
    }

    fn cached_dial_card_pixels(
        &self,
        today: CivilDate,
        events: &[&CalendarEvent],
        rail_reserve: f64,
        page: usize,
    ) -> Option<Vec<u8>> {
        let key = self.card_cache_key(today);
        {
            let mut cache = self.card_cache.lock().unwrap();
            if cache.cache_key != key {
                cache.cache_key = key.clone();
                cache.key_cards.clear();
                cache.dial_cards.clear();
            } else if let Some(bytes) = cache.dial_cards.get(&page) {
                return Some(bytes.clone());
            }
        }

        let surf =
            cairo::ImageSurface::create(cairo::Format::ARgb32, DIAL_CACHE_W, DIAL_CACHE_H).ok()?;
        {
            let cr = cairo::Context::new(&surf).ok()?;
            self.render_dial_card_body(
                &cr,
                DIAL_CACHE_W as f64,
                DIAL_CACHE_H as f64,
                rail_reserve,
                today,
                events,
                page,
            );
        }
        let data = surf.take_data().ok()?.to_vec();
        {
            let mut cache = self.card_cache.lock().unwrap();
            if cache.cache_key == key {
                cache.dial_cards.insert(page, data.clone());
            }
        }
        Some(data)
    }

    fn blit_cached_surface(
        cr: &cairo::Context,
        pixels: Vec<u8>,
        w: i32,
        h: i32,
        dx: f64,
        dy: f64,
        scale: f64,
        pivot_x: f64,
        pivot_y: f64,
        alpha: f64,
    ) {
        let stride = w * 4;
        if let Ok(surf) =
            cairo::ImageSurface::create_for_data(pixels, cairo::Format::ARgb32, w, h, stride)
        {
            let _ = cr.save();
            cr.translate(pivot_x + dx, pivot_y + dy);
            if (scale - 1.0).abs() > 0.0005 {
                cr.scale(scale, scale);
            }
            cr.translate(-pivot_x, -pivot_y);
            let _ = cr.set_source_surface(&surf, 0.0, 0.0);
            if alpha >= 0.995 {
                let _ = cr.paint();
            } else {
                let _ = cr.paint_with_alpha(alpha.clamp(0.0, 1.0));
            }
            let _ = cr.restore();
        }
    }

    fn auto_return_duration(&self) -> Option<Duration> {
        match self.auto_return_idx {
            0 => Some(Duration::from_secs(5)),
            1 => Some(Duration::from_secs(10)),
            2 => Some(Duration::from_secs(15)),
            3 => Some(Duration::from_secs(30)),
            _ => None,
        }
    }

    fn sync_from_settings(&mut self, ctx: &ActionContext) {
        self.surface = ctx.surface;
        self.disable_events = ctx.get_bool("disable_events", false);
        self.source_mode = ctx
            .get_usize("source_mode", 0)
            .min(SOURCE_MODE_OPTIONS.len() - 1);
        self.calendar_filter = ctx.get_str("calendar_id", "");
        self.custom_ics = ctx.get_str("custom_ics", "");
        self.hide_past = ctx.get_bool("hide_past", false);
        self.include_birthdays = ctx.get_bool("include_birthdays", true);
        self.use_24h = ctx.get_usize("time_format", 0) == 1;
        self.auto_return_idx = ctx
            .get_usize("auto_return", 1)
            .min(AUTO_RETURN_OPTIONS.len() - 1);
        self.accent_color = ctx.get_str("accent_color", "#9146ff");
    }

    fn visible_events(&self) -> Vec<&CalendarEvent> {
        if self.disable_events {
            return Vec::new();
        }
        let now_ts = unsafe { libc::time(std::ptr::null_mut()) };
        self.cached_snapshot
            .events
            .iter()
            .filter(|ev| {
                if !self.include_birthdays && ev.is_contacts {
                    return false;
                }
                if !self.calendar_filter.is_empty() && ev.calendar_id != self.calendar_filter {
                    return false;
                }
                if self.hide_past && ev.is_past(now_ts) {
                    return false;
                }
                true
            })
            .collect()
    }

    fn event_rgb(&self, ev: &CalendarEvent) -> (f64, f64, f64) {
        ev.color
            .as_deref()
            .and_then(parse_hex)
            .or_else(|| parse_hex(&self.accent_color))
            .unwrap_or((0.569, 0.275, 1.0))
    }

    fn accent_rgb(&self) -> (f64, f64, f64) {
        parse_hex(&self.accent_color).unwrap_or((0.569, 0.275, 1.0))
    }

    fn compute_render_key(&self) -> String {
        let today = CivilDate::today_local();
        let now_min = unsafe { libc::time(std::ptr::null_mut()) } / 60;
        let ev_count = self.visible_events().len();
        format!(
            "{}-{}-{}:{}:{}:{}:{}:{}:{}:{}:{}",
            today.year,
            today.month,
            today.day,
            now_min,
            self.disable_events as u8,
            self.cached_snapshot.revision,
            self.current_page,
            ev_count,
            self.use_24h as u8,
            self.hide_past as u8,
            self.accent_color
        )
    }

    fn draw_wrapped_text(
        cr: &cairo::Context,
        text: &str,
        x: f64,
        y: f64,
        w: f64,
        max_h: f64,
        px_size: f64,
        rgb: (f64, f64, f64),
        bold: bool,
        align: pango::Alignment,
    ) {
        let layout = pc::create_layout(cr);
        let mut fd = pango::FontDescription::new();
        fd.set_family("Cantarell");
        fd.set_absolute_size(px_size * pango::SCALE as f64);
        fd.set_weight(if bold {
            pango::Weight::Bold
        } else {
            pango::Weight::Semibold
        });
        layout.set_font_description(Some(&fd));
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_ellipsize(pango::EllipsizeMode::End);
        layout.set_alignment(align);
        layout.set_width((w.max(12.0) as i32) * pango::SCALE);
        layout.set_height((max_h.max(px_size) as i32) * pango::SCALE);
        layout.set_text(text);

        cr.set_source_rgba(0.0, 0.0, 0.0, 0.55);
        cr.move_to(x + 1.0, y + 1.0);
        pc::show_layout(cr, &layout);

        cr.set_source_rgb(rgb.0, rgb.1, rgb.2);
        cr.move_to(x, y);
        pc::show_layout(cr, &layout);
        cr.new_path();
    }

    /// Horizontal color-coded indicator dots at the bottom of a square Key (logical `120×120`),
    /// with a smoothly gliding active highlight synced to `visual_pos`.
    fn draw_key_bottom_dots(
        &self,
        cr: &cairo::Context,
        w: f64,
        h: f64,
        events: &[&CalendarEvent],
        active_pos_f: f64,
    ) {
        if events.is_empty() {
            return;
        }
        let dot_y = h - 10.5;
        let (ar, ag, ab) = self.accent_rgb();

        let n = events.len();
        let max_dots = 6usize;

        if n <= max_dots {
            let total_items = n + 1; // index 0 = Date, 1..=n = Events
            let gap = if total_items <= 5 { 11.0 } else { 9.5 };
            let total_w = (total_items - 1) as f64 * gap;
            let start_x = (w - total_w) / 2.0;

            // Smoothly map wrap-around (negative or > N) onto 0..N
            let wrapped_pos = if active_pos_f < 0.0 {
                let frac = (1.0 + active_pos_f).clamp(0.0, 1.0);
                (n as f64) * (1.0 - frac)
            } else if active_pos_f > n as f64 {
                let frac = (active_pos_f - n as f64).clamp(0.0, 1.0);
                (n as f64) * (1.0 - frac)
            } else {
                active_pos_f
            };

            for i in 0..total_items {
                let cx = start_x + i as f64 * gap;
                let dist = (i as f64 - wrapped_pos).abs();
                let focus = (1.0 - dist).clamp(0.0, 1.0);
                cr.new_path();
                if i == 0 {
                    if focus > 0.5 {
                        let pw = 4.6 + 3.4 * focus;
                        draw_pill(cr, cx - pw / 2.0, dot_y - 2.0, pw, 4.0, 2.0);
                        cr.set_source_rgba(1.0, 1.0, 1.0, 0.7 + 0.26 * focus);
                        let _ = cr.fill();
                    } else {
                        cr.set_source_rgba(ar, ag, ab, 0.72);
                        cr.set_line_width(1.3);
                        cr.arc(cx, dot_y, 2.4, 0.0, std::f64::consts::TAU);
                        let _ = cr.stroke();
                    }
                } else {
                    let (er, eg, eb) = self.event_rgb(events[i - 1]);
                    let base_alpha = if self.current_page == 0 && !self.anim_active {
                        0.95
                    } else {
                        0.45 + 0.55 * focus
                    };
                    let radius = 2.5 + 0.9 * focus;
                    cr.set_source_rgba(er, eg, eb, base_alpha);
                    cr.arc(cx, dot_y, radius, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                }
            }

            // Smoothly gliding white highlight ring around the active event dot
            if wrapped_pos > 0.15 {
                let ring_alpha = ((wrapped_pos - 0.15) / 0.85).clamp(0.0, 1.0) * 0.88;
                let ring_x = start_x + wrapped_pos * gap;
                cr.new_path();
                cr.set_source_rgba(1.0, 1.0, 1.0, ring_alpha);
                cr.set_line_width(1.15);
                cr.arc(ring_x, dot_y, 3.9, 0.0, std::f64::consts::TAU);
                let _ = cr.stroke();
            }
        } else {
            // Sliding 5-dot window + compact count label so 8+ events never overflow
            let label = if self.current_page == 0 {
                format!("{n} events")
            } else {
                format!("{}/{n}", self.current_page)
            };
            let window_start = if self.current_page <= 2 {
                0
            } else {
                (self.current_page - 3).min(n.saturating_sub(5))
            };
            let show_count = (n - window_start).min(5);
            let gap = 8.5;
            let dots_w = (show_count.saturating_sub(1)) as f64 * gap;
            let start_x = 12.0;
            for k in 0..show_count {
                let ev_idx = window_start + k;
                let (er, eg, eb) = self.event_rgb(events[ev_idx]);
                let cx = start_x + k as f64 * gap;
                let active = self.current_page == ev_idx + 1;
                cr.new_path();
                cr.set_source_rgba(
                    er,
                    eg,
                    eb,
                    if active || self.current_page == 0 { 1.0 } else { 0.45 },
                );
                cr.arc(cx, dot_y, if active { 3.3 } else { 2.3 }, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
            }
            let txt_x = start_x + dots_w + 8.0;
            draw_cairo_text(
                cr,
                &label,
                txt_x,
                dot_y - 6.0,
                9.5,
                (0.76, 0.78, 0.86),
                true,
                pango::Alignment::Right,
                (w - txt_x - 8.0).max(24.0),
            );
        }
        cr.new_path();
    }

    /// Vertical color-coded scroll rail along the right edge of a Dial card (logical `200×100`),
    /// with a smoothly gliding active indicator synced to `visual_pos`.
    fn draw_dial_vertical_rail(
        &self,
        cr: &cairo::Context,
        w: f64,
        h: f64,
        events: &[&CalendarEvent],
        active_page_f: f64,
    ) {
        if events.is_empty() {
            return;
        }
        let rx = w - 10.0;
        let clamped_f = active_page_f.clamp(0.0, events.len() as f64);
        let can_up = clamped_f > 0.05;
        let can_down = clamped_f < (events.len() as f64 - 0.05);

        // Top up-arrow hint (scroll up)
        cr.set_source_rgba(1.0, 1.0, 1.0, if can_up { 0.85 } else { 0.18 });
        cr.new_path();
        cr.move_to(rx, 8.0);
        cr.line_to(rx - 3.5, 13.0);
        cr.line_to(rx + 3.5, 13.0);
        cr.close_path();
        let _ = cr.fill();

        // Bottom down-arrow hint (scroll down)
        cr.set_source_rgba(1.0, 1.0, 1.0, if can_down { 0.85 } else { 0.18 });
        cr.new_path();
        cr.move_to(rx, h - 8.0);
        cr.line_to(rx - 3.5, h - 13.0);
        cr.line_to(rx + 3.5, h - 13.0);
        cr.close_path();
        let _ = cr.fill();

        // Vertical color-coded dots between arrows
        let top_y = 21.0;
        let bot_y = h - 21.0;
        let total_pages = events.len() + 1; // 0 = Date, 1..=N = Events
        let max_vis = 6usize;
        let (win_start, win_len) = if total_pages <= max_vis {
            (0, total_pages)
        } else {
            let s = (clamped_f.round() as usize)
                .saturating_sub(max_vis / 2)
                .min(total_pages - max_vis);
            (s, max_vis)
        };

        let gap = if win_len > 1 {
            ((bot_y - top_y) / (win_len - 1) as f64).min(11.5)
        } else {
            0.0
        };
        let used_h = gap * (win_len.saturating_sub(1)) as f64;
        let start_y = (h - used_h) / 2.0;
        let (ar, ag, ab) = self.accent_rgb();

        for k in 0..win_len {
            let page_idx = win_start + k;
            let cy = start_y + k as f64 * gap;
            let dist = (page_idx as f64 - clamped_f).abs();
            let focus = (1.0 - dist).clamp(0.0, 1.0);
            cr.new_path();
            if page_idx == 0 {
                if focus > 0.5 {
                    let ph = 4.6 + 2.8 * focus;
                    draw_pill(cr, rx - 2.0, cy - ph / 2.0, 4.0, ph, 2.0);
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.7 + 0.26 * focus);
                    let _ = cr.fill();
                } else {
                    cr.set_source_rgba(ar, ag, ab, 0.72);
                    cr.set_line_width(1.2);
                    cr.arc(rx, cy, 2.3, 0.0, std::f64::consts::TAU);
                    let _ = cr.stroke();
                }
            } else {
                let (er, eg, eb) = self.event_rgb(events[page_idx - 1]);
                let alpha = if self.current_page == 0 && !self.anim_active {
                    0.92
                } else {
                    0.45 + 0.55 * focus
                };
                let radius = 2.3 + 0.9 * focus;
                cr.set_source_rgba(er, eg, eb, alpha);
                cr.arc(rx, cy, radius, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
            }
        }

        // Smoothly gliding white highlight ring along the vertical rail
        let rel_f = clamped_f - win_start as f64;
        if clamped_f > 0.15 && rel_f >= 0.0 && rel_f <= (win_len - 1) as f64 {
            let ring_alpha = ((clamped_f - 0.15) / 0.85).clamp(0.0, 1.0) * 0.88;
            let ring_y = start_y + rel_f * gap;
            cr.new_path();
            cr.set_source_rgba(1.0, 1.0, 1.0, ring_alpha);
            cr.set_line_width(1.05);
            cr.arc(rx, ring_y, 3.75, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
        }
        cr.new_path();
    }

    fn render_key_card_body(
        &self,
        cr: &cairo::Context,
        w: f64,
        h: f64,
        today: CivilDate,
        events: &[&CalendarEvent],
        page: usize,
    ) {
        let (ar, ag, ab) = self.accent_rgb();
        if page == 0 {
            let hdr_h = 31.0;
            // Subtle dark card surface
            cr.set_source_rgba(0.11, 0.12, 0.16, 0.96);
            cr.new_path();
            cr.rectangle(0.0, 0.0, w, h);
            let _ = cr.fill();

            // Accent header strip
            cr.set_source_rgba(ar, ag, ab, 0.92);
            cr.new_path();
            cr.rectangle(0.0, 0.0, w, hdr_h + 3.0);
            let _ = cr.fill();

            let month_str = MONTHS_SHORT
                .get((today.month as usize).saturating_sub(1))
                .copied()
                .unwrap_or("JAN");
            let wday_str = WEEKDAYS_SHORT
                .get(today.weekday() as usize)
                .copied()
                .unwrap_or("DAY");
            let hdr_text = format!("{month_str} · {wday_str}");
            let hdr_sz = 13.5;
            draw_cairo_text(
                cr,
                &hdr_text,
                6.0,
                3.0 + (hdr_h - hdr_sz) * 0.42,
                hdr_sz,
                (1.0, 1.0, 1.0),
                true,
                pango::Alignment::Center,
                w - 12.0,
            );

            // Bold day number
            let day_str = format!("{}", today.day);
            if self.disable_events {
                // Clean Date-Only tear-off card: larger, vertically centered day number with no "No events" footer
                let day_sz = 52.0;
                let day_y = hdr_h + ((h - hdr_h) - day_sz) * 0.36;
                draw_cairo_text(
                    cr,
                    &day_str,
                    4.0,
                    day_y,
                    day_sz,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    w - 8.0,
                );
            } else {
                let day_sz = 44.0;
                let day_y = hdr_h + ((h - hdr_h - 18.0) - day_sz) * 0.36;
                draw_cairo_text(
                    cr,
                    &day_str,
                    4.0,
                    day_y,
                    day_sz,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    w - 8.0,
                );

                if events.is_empty() {
                    draw_cairo_text(
                        cr,
                        "No events",
                        6.0,
                        h - 19.0,
                        11.0,
                        (0.62, 0.65, 0.74),
                        false,
                        pango::Alignment::Center,
                        w - 12.0,
                    );
                }
            }
        } else {
            let ev = events[page - 1];
            let (er, eg, eb) = self.event_rgb(ev);
            let now_ts = unsafe { libc::time(std::ptr::null_mut()) };
            let is_now = ev.is_happening_now(now_ts);

            // Dark base + soft calendar-color wash
            cr.set_source_rgba(0.09, 0.10, 0.14, 0.96);
            cr.new_path();
            cr.rectangle(0.0, 0.0, w, h);
            let _ = cr.fill();

            let wash = cairo::LinearGradient::new(0.0, 0.0, 0.0, h);
            wash.add_color_stop_rgba(0.0, er, eg, eb, 0.24);
            wash.add_color_stop_rgba(1.0, er, eg, eb, 0.06);
            let _ = cr.set_source(&wash);
            cr.new_path();
            cr.rectangle(0.0, 0.0, w, h);
            let _ = cr.fill();

            // Top calendar color accent bar
            cr.set_source_rgba(er, eg, eb, 0.98);
            cr.new_path();
            cr.rectangle(0.0, 0.0, w, 7.0);
            let _ = cr.fill();

            let pad = 10.0;
            let time_str = format_time_range(ev, self.use_24h, false);
            let time_y = 13.0;
            let time_sz = 13.0;

            if is_now {
                cr.new_path();
                draw_pill(cr, pad, time_y, 32.0, 14.5, 4.0);
                cr.set_source_rgba(er, eg, eb, 0.95);
                let _ = cr.fill();
                draw_cairo_text(
                    cr,
                    "NOW",
                    pad,
                    time_y + 1.5,
                    9.0,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    32.0,
                );
                draw_cairo_text(
                    cr,
                    &time_str,
                    pad + 35.0,
                    time_y + 0.5,
                    11.0,
                    (0.92, 0.94, 0.98),
                    true,
                    pango::Alignment::Left,
                    (w - pad * 2.0 - 35.0).max(20.0),
                );
            } else {
                draw_cairo_text(
                    cr,
                    &time_str,
                    pad,
                    time_y,
                    time_sz,
                    (
                        (er * 0.45 + 0.55).min(1.0),
                        (eg * 0.45 + 0.55).min(1.0),
                        (eb * 0.45 + 0.55).min(1.0),
                    ),
                    true,
                    pango::Alignment::Left,
                    w - pad * 2.0,
                );
            }

            // Wrapped 2-3 line event summary
            let title_y = time_y + time_sz + 6.0;
            let max_title_h = (h - title_y - 22.0).max(24.0);
            Self::draw_wrapped_text(
                cr,
                &ev.summary,
                pad,
                title_y,
                w - pad * 2.0,
                max_title_h,
                15.0,
                (1.0, 1.0, 1.0),
                true,
                pango::Alignment::Left,
            );
        }
    }

    fn render_key(&self, cr: &cairo::Context, raw_w: f64, raw_h: f64) {
        let _ = cr.save();
        let w = KEY_CACHE_SIZE as f64;
        let h = KEY_CACHE_SIZE as f64;
        let scale = (raw_w / w).min(raw_h / h).max(0.1);
        let ox = (raw_w - w * scale) * 0.5;
        let oy = (raw_h - h * scale) * 0.5;
        cr.translate(ox, oy);
        cr.scale(scale, scale);

        let today = CivilDate::today_local();
        let events = self.visible_events();
        let total_pages = events.len() + 1;

        // Clip cleanly inside the rounded key card frame
        let _ = cr.save();
        cr.new_path();
        draw_pill(cr, 3.0, 3.0, w - 6.0, h - 6.0, 13.0);
        cr.clip();

        cr.set_source_rgba(0.08, 0.09, 0.13, 0.96);
        let _ = cr.paint();

        let pos = if events.is_empty() {
            0.0
        } else {
            self.visual_pos
        };
        let floor_idx = pos.floor() as isize;
        let frac = pos - floor_idx as f64;
        let page_a = floor_idx.rem_euclid(total_pages as isize) as usize;
        let page_b = (floor_idx + 1).rem_euclid(total_pages as isize) as usize;

        if frac < 0.002 || page_a == page_b {
            if let Some(px) = self.cached_key_card_pixels(today, &events, page_a) {
                Self::blit_cached_surface(
                    cr,
                    px,
                    KEY_CACHE_SIZE,
                    KEY_CACHE_SIZE,
                    0.0,
                    0.0,
                    1.0,
                    w * 0.5,
                    h * 0.5,
                    1.0,
                );
            }
        } else {
            // Ultra-fast 60 FPS cached-surface horizontal carousel slide (zero Pango rebuilds!)
            let travel = w - 6.0;
            let dx_a = -frac * travel;
            let s_a = 1.0 - 0.03 * frac;
            let a_a = 1.0 - 0.28 * frac;
            if let Some(px_a) = self.cached_key_card_pixels(today, &events, page_a) {
                Self::blit_cached_surface(
                    cr,
                    px_a,
                    KEY_CACHE_SIZE,
                    KEY_CACHE_SIZE,
                    dx_a,
                    0.0,
                    s_a,
                    w * 0.5,
                    h * 0.5,
                    a_a,
                );
            }

            let dx_b = (1.0 - frac) * travel;
            let s_b = 0.97 + 0.03 * frac;
            let a_b = 0.72 + 0.28 * frac;
            if let Some(px_b) = self.cached_key_card_pixels(today, &events, page_b) {
                Self::blit_cached_surface(
                    cr,
                    px_b,
                    KEY_CACHE_SIZE,
                    KEY_CACHE_SIZE,
                    dx_b,
                    0.0,
                    s_b,
                    w * 0.5,
                    h * 0.5,
                    a_b,
                );
            }
        }
        let _ = cr.restore();

        // Pinned horizontal color-coded dots with smoothly gliding active indicator
        self.draw_key_bottom_dots(cr, w, h, &events, pos);
        let _ = cr.restore();
    }

    fn render_dial_card_body(
        &self,
        cr: &cairo::Context,
        w: f64,
        h: f64,
        rail_reserve: f64,
        today: CivilDate,
        events: &[&CalendarEvent],
        page: usize,
    ) {
        let (ar, ag, ab) = self.accent_rgb();
        let content_w = (w - rail_reserve - 8.0).max(60.0);

        if page == 0 {
            if self.disable_events {
                // Dedicated Date-Only Dial Card: tear-off calendar block left + full date typography right
                let tile_x = 8.0;
                let tile_y = 8.0;
                let tile_w = 70.0;
                let tile_h = h - 16.0;
                let hdr_h = 22.0;

                let _ = cr.save();
                cr.new_path();
                draw_pill(cr, tile_x, tile_y, tile_w, tile_h, 10.0);
                cr.clip();
                cr.set_source_rgba(0.13, 0.14, 0.19, 0.94);
                let _ = cr.paint();
                cr.set_source_rgba(ar, ag, ab, 0.94);
                cr.rectangle(tile_x, tile_y, tile_w, hdr_h);
                let _ = cr.fill();
                let _ = cr.restore();

                let month_short = MONTHS_SHORT
                    .get((today.month as usize).saturating_sub(1))
                    .copied()
                    .unwrap_or("JAN");
                draw_cairo_text(
                    cr,
                    month_short,
                    tile_x + 2.0,
                    tile_y + 4.0,
                    11.0,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    tile_w - 4.0,
                );
                let day_sz = 38.0;
                let body_h = tile_h - hdr_h;
                draw_cairo_text(
                    cr,
                    &format!("{}", today.day),
                    tile_x + 2.0,
                    tile_y + hdr_h + (body_h - day_sz) * 0.30,
                    day_sz,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    tile_w - 4.0,
                );

                let rx = tile_x + tile_w + 11.0;
                let rw = (w - rx - rail_reserve).max(40.0);
                let wday_full = WEEKDAYS_FULL
                    .get(today.weekday() as usize)
                    .copied()
                    .unwrap_or("DAY");
                let month_full = MONTHS_FULL
                    .get((today.month as usize).saturating_sub(1))
                    .copied()
                    .unwrap_or("January");
                let md_text = format!("{month_full} {}", today.day);
                let md_sz = if md_text.len() >= 11 { 13.5 } else { 15.5 };
                let week_num = today.iso_week_number();

                draw_cairo_text(
                    cr,
                    wday_full,
                    rx,
                    17.0,
                    11.5,
                    (ar, ag, ab),
                    true,
                    pango::Alignment::Left,
                    rw,
                );
                draw_cairo_text(
                    cr,
                    &md_text,
                    rx,
                    36.0,
                    md_sz,
                    (0.96, 0.97, 1.0),
                    true,
                    pango::Alignment::Left,
                    rw,
                );
                draw_cairo_text(
                    cr,
                    &format!("{} · Week {week_num}", today.year),
                    rx,
                    61.0,
                    11.0,
                    (0.64, 0.68, 0.78),
                    false,
                    pango::Alignment::Left,
                    rw,
                );
                return;
            }

            // Top of vertical scroll: Today's Date block (left) + Today agenda summary (right)
            let tile_x = 7.0;
            let tile_y = 8.0;
            let tile_w = 66.0;
            let tile_h = h - 16.0;
            let hdr_h = 22.0;

            let _ = cr.save();
            cr.new_path();
            draw_pill(cr, tile_x, tile_y, tile_w, tile_h, 10.0);
            cr.clip();
            cr.set_source_rgba(0.13, 0.14, 0.19, 0.94);
            let _ = cr.paint();
            cr.set_source_rgba(ar, ag, ab, 0.94);
            cr.rectangle(tile_x, tile_y, tile_w, hdr_h);
            let _ = cr.fill();
            let _ = cr.restore();

            let month_str = MONTHS_SHORT
                .get((today.month as usize).saturating_sub(1))
                .copied()
                .unwrap_or("JAN");
            let wday_str = WEEKDAYS_SHORT
                .get(today.weekday() as usize)
                .copied()
                .unwrap_or("DAY");
            draw_cairo_text(
                cr,
                &format!("{month_str} · {wday_str}"),
                tile_x + 2.0,
                tile_y + 4.5,
                10.0,
                (1.0, 1.0, 1.0),
                true,
                pango::Alignment::Center,
                tile_w - 4.0,
            );
            let day_sz = 34.0;
            let body_h = tile_h - hdr_h;
            draw_cairo_text(
                cr,
                &format!("{}", today.day),
                tile_x + 2.0,
                tile_y + hdr_h + (body_h - day_sz) * 0.34,
                day_sz,
                (1.0, 1.0, 1.0),
                true,
                pango::Alignment::Center,
                tile_w - 4.0,
            );

            // Right summary column
            let rx = tile_x + tile_w + 9.0;
            let rw = (w - rx - rail_reserve).max(40.0);
            if events.is_empty() {
                draw_cairo_text(
                    cr,
                    "TODAY",
                    rx,
                    18.0,
                    10.5,
                    (ar, ag, ab),
                    true,
                    pango::Alignment::Left,
                    rw,
                );
                draw_cairo_text(
                    cr,
                    "No events",
                    rx,
                    38.0,
                    14.5,
                    (0.88, 0.90, 0.95),
                    true,
                    pango::Alignment::Left,
                    rw,
                );
                draw_cairo_text(
                    cr,
                    "All clear today",
                    rx,
                    60.0,
                    10.5,
                    (0.60, 0.63, 0.72),
                    false,
                    pango::Alignment::Left,
                    rw,
                );
            } else {
                let count_txt = if events.len() == 1 {
                    "1 EVENT".to_string()
                } else {
                    format!("{} EVENTS", events.len())
                };
                draw_cairo_text(
                    cr,
                    &count_txt,
                    rx,
                    10.0,
                    10.5,
                    (ar, ag, ab),
                    true,
                    pango::Alignment::Left,
                    rw,
                );

                let now_ts = unsafe { libc::time(std::ptr::null_mut()) };
                let preview_start = events
                    .iter()
                    .position(|e| !e.is_past(now_ts))
                    .unwrap_or(0);
                for (row_i, ev) in events.iter().skip(preview_start).take(2).enumerate() {
                    let py = 30.0 + row_i as f64 * 31.0;
                    let (er, eg, eb) = self.event_rgb(ev);
                    cr.new_path();
                    draw_pill(cr, rx, py + 2.0, 3.0, 21.0, 1.5);
                    cr.set_source_rgba(er, eg, eb, 0.98);
                    let _ = cr.fill();

                    let t_lbl = format_time_range(ev, self.use_24h, false);
                    draw_cairo_text(
                        cr,
                        &ev.summary,
                        rx + 7.5,
                        py,
                        11.5,
                        (0.96, 0.97, 1.0),
                        true,
                        pango::Alignment::Left,
                        (rw - 7.5).max(20.0),
                    );
                    draw_cairo_text(
                        cr,
                        &t_lbl,
                        rx + 7.5,
                        py + 13.5,
                        9.5,
                        (0.68, 0.71, 0.80),
                        false,
                        pango::Alignment::Left,
                        (rw - 7.5).max(20.0),
                    );
                }
            }
        } else {
            // Vertical-scrolled Event Card (1..=N)
            let ev = events[page - 1];
            let (er, eg, eb) = self.event_rgb(ev);
            let now_ts = unsafe { libc::time(std::ptr::null_mut()) };
            let is_now = ev.is_happening_now(now_ts);

            let _ = cr.save();
            cr.new_path();
            draw_pill(cr, 4.0, 4.0, w - rail_reserve - 2.0, h - 8.0, 10.0);
            cr.clip();
            cr.set_source_rgba(0.10, 0.11, 0.15, 0.94);
            let _ = cr.paint();
            let wash = cairo::LinearGradient::new(4.0, 0.0, w - rail_reserve, 0.0);
            wash.add_color_stop_rgba(0.0, er, eg, eb, 0.24);
            wash.add_color_stop_rgba(1.0, er, eg, eb, 0.04);
            let _ = cr.set_source(&wash);
            let _ = cr.paint();

            // Left vertical calendar color stripe
            cr.set_source_rgba(er, eg, eb, 0.98);
            cr.rectangle(4.0, 4.0, 5.5, h - 8.0);
            let _ = cr.fill();
            let _ = cr.restore();

            let tx = 16.0;
            let tw = (content_w - 14.0).max(50.0);
            let time_str = format_time_range(ev, self.use_24h, true);

            if is_now {
                cr.new_path();
                draw_pill(cr, tx, 10.0, 34.0, 15.0, 4.0);
                cr.set_source_rgba(er, eg, eb, 0.96);
                let _ = cr.fill();
                draw_cairo_text(
                    cr,
                    "NOW",
                    tx,
                    11.5,
                    9.5,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    34.0,
                );
                draw_cairo_text(
                    cr,
                    &time_str,
                    tx + 39.0,
                    10.5,
                    11.0,
                    (0.92, 0.94, 0.98),
                    true,
                    pango::Alignment::Left,
                    (tw - 39.0).max(20.0),
                );
            } else {
                draw_cairo_text(
                    cr,
                    &time_str,
                    tx,
                    10.0,
                    11.5,
                    (
                        (er * 0.45 + 0.55).min(1.0),
                        (eg * 0.45 + 0.55).min(1.0),
                        (eb * 0.45 + 0.55).min(1.0),
                    ),
                    true,
                    pango::Alignment::Left,
                    tw,
                );
            }

            // Crisp 2-line wrapped event title
            Self::draw_wrapped_text(
                cr,
                &ev.summary,
                tx,
                29.0,
                tw,
                42.0,
                14.5,
                (1.0, 1.0, 1.0),
                true,
                pango::Alignment::Left,
            );

            // Bottom calendar name + counter
            let footer = format!("{}  ·  {}/{}", ev.calendar_name, page, events.len());
            draw_cairo_text(
                cr,
                &footer,
                tx,
                h - 21.0,
                9.5,
                (0.68, 0.72, 0.80),
                false,
                pango::Alignment::Left,
                tw,
            );
        }
    }

    fn render_dial(&self, cr: &cairo::Context, raw_w: f64, raw_h: f64) {
        // Render in exact centered logical 200×100 coordinate space so Studio Canvas previews
        // match physical Stream Deck + / + XL hardware 1:1 with zero squishing or clipping.
        let _ = cr.save();
        let w = DIAL_CACHE_W as f64;
        let h = DIAL_CACHE_H as f64;
        let scale = (raw_w / w).min(raw_h / h).max(0.1);
        let ox = (raw_w - w * scale) * 0.5;
        let oy = (raw_h - h * scale) * 0.5;
        cr.translate(ox, oy);
        cr.scale(scale, scale);

        let today = CivilDate::today_local();
        let events = self.visible_events();
        let total_pages = events.len() + 1;
        let rail_reserve = if events.is_empty() { 8.0 } else { 20.0 };

        // Clip cleanly around the dial card viewport while keeping the right vertical rail pinned
        let _ = cr.save();
        cr.new_path();
        draw_pill(cr, 3.0, 3.0, w - rail_reserve, h - 6.0, 10.0);
        cr.clip();

        let pos = if events.is_empty() {
            0.0
        } else {
            self.visual_pos.clamp(0.0, events.len() as f64)
        };
        let floor_idx = pos.floor() as usize;
        let frac = pos - floor_idx as f64;
        let page_a = floor_idx.min(total_pages - 1);
        let page_b = (floor_idx + 1).min(total_pages - 1);
        let cx = (w - rail_reserve) * 0.5 + 3.0;
        let cy = h * 0.5;

        if frac < 0.002 || page_a == page_b {
            if let Some(px) = self.cached_dial_card_pixels(today, &events, rail_reserve, page_a) {
                Self::blit_cached_surface(
                    cr,
                    px,
                    DIAL_CACHE_W,
                    DIAL_CACHE_H,
                    0.0,
                    0.0,
                    1.0,
                    cx,
                    cy,
                    1.0,
                );
            }
        } else {
            // Ultra-fast 60 FPS continuous vertical roller slide using pre-rendered card surfaces
            let travel = h - 6.0;
            let dy_a = -frac * travel;
            let s_a = 1.0 - 0.03 * frac;
            let a_a = 1.0 - 0.28 * frac;
            if let Some(px_a) = self.cached_dial_card_pixels(today, &events, rail_reserve, page_a) {
                Self::blit_cached_surface(
                    cr,
                    px_a,
                    DIAL_CACHE_W,
                    DIAL_CACHE_H,
                    0.0,
                    dy_a,
                    s_a,
                    cx,
                    cy,
                    a_a,
                );
            }

            let dy_b = (1.0 - frac) * travel;
            let s_b = 0.97 + 0.03 * frac;
            let a_b = 0.72 + 0.28 * frac;
            if let Some(px_b) = self.cached_dial_card_pixels(today, &events, rail_reserve, page_b) {
                Self::blit_cached_surface(
                    cr,
                    px_b,
                    DIAL_CACHE_W,
                    DIAL_CACHE_H,
                    0.0,
                    dy_b,
                    s_b,
                    cx,
                    cy,
                    a_b,
                );
            }
        }
        let _ = cr.restore();

        // Pinned right-edge vertical scroll rail with smoothly gliding active halo
        self.draw_dial_vertical_rail(cr, w, h, &events, pos);
        let _ = cr.restore();
    }
}

impl BallistaAction for CalendarAction {
    fn on_load(&mut self, ctx: &mut ActionContext) {
        self.sync_from_settings(ctx);
        if self.disable_events {
            self.cached_snapshot = CalendarSnapshot::default();
            self.pending_refresh_rev = None;
            self.last_interaction = None;
            self.snap_to_page(0);
        } else {
            self.cached_snapshot =
                CalendarService::global().snapshot(self.source_mode, &self.custom_ics);
            let ev_count = self.visible_events().len();
            if self.current_page > ev_count {
                self.snap_to_page(0);
            }
        }
        self.last_rendered_key = self.compute_render_key();
        ctx.mark_dirty();
    }

    fn on_key_down(&mut self, ctx: &mut ActionContext) {
        if self.disable_events {
            return;
        }
        let ev_count = self.visible_events().len();
        if ev_count == 0 {
            self.pending_refresh_rev = Some(self.cached_snapshot.revision);
            CalendarService::global().request_refresh(self.source_mode, &self.custom_ics);
            return;
        }
        // Page 0 (Today's Date) -> Event 1 -> ... -> Event N -> Page 0 with continuous forward glide
        let total_pages = ev_count + 1;
        let next = (self.current_page + 1) % total_pages;
        // Keep forward carousel momentum when wrapping N -> 0 (targets N+1, then normalizes to 0.0 on landing)
        let cont_target = if self.current_page == ev_count && next == 0 {
            total_pages as f64
        } else {
            if self.visual_pos >= ev_count as f64 && next == 1 {
                self.visual_pos -= total_pages as f64;
            }
            next as f64
        };
        self.animate_to(next, cont_target);
        self.last_interaction = if self.current_page > 0 {
            Some(Instant::now())
        } else {
            None
        };
        self.last_rendered_key = self.compute_render_key();
        ctx.mark_dirty();
    }

    fn on_dial_rotate(&mut self, ctx: &mut ActionContext, delta: i32) {
        if delta == 0 {
            return;
        }
        let ev_count = self.visible_events().len();
        if ev_count == 0 {
            return;
        }
        let now = Instant::now();
        if let Some(last) = self.last_rotate_at {
            if now.duration_since(last) < Duration::from_millis(40) {
                return;
            }
        }
        self.last_rotate_at = Some(now);

        // CW (delta > 0) scrolls DOWN (Date -> Event 1 -> ... -> Event N);
        // CCW (delta < 0) scrolls UP back toward Today's Date (clamped at 0..=N).
        let target = if delta > 0 {
            (self.current_page + 1).min(ev_count)
        } else {
            self.current_page.saturating_sub(1)
        };
        if target != self.current_page {
            self.animate_to(target, target as f64);
            self.last_interaction = if self.current_page > 0 {
                Some(now)
            } else {
                None
            };
            self.last_rendered_key = self.compute_render_key();
            ctx.mark_dirty();
        }
    }

    fn on_dial_press(&mut self, ctx: &mut ActionContext) {
        if self.disable_events {
            return;
        }
        if self.current_page > 0 {
            self.animate_to(0, 0.0);
            self.last_interaction = None;
            self.last_rendered_key = self.compute_render_key();
            ctx.mark_dirty();
        } else {
            self.pending_refresh_rev = Some(self.cached_snapshot.revision);
            CalendarService::global().request_refresh(self.source_mode, &self.custom_ics);
        }
    }

    fn tick_interval(&self) -> Option<Duration> {
        if self.disable_events {
            return Some(Duration::from_secs(10));
        }
        if self.anim_active {
            Some(Duration::from_millis(16))
        } else if self.cached_snapshot.fetched_at.is_none() || self.pending_refresh_rev.is_some() {
            Some(Duration::from_millis(500))
        } else if self.current_page > 0 && self.auto_return_duration().is_some() {
            Some(Duration::from_secs(1))
        } else {
            Some(Duration::from_secs(10))
        }
    }

    fn on_tick(&mut self, ctx: &mut ActionContext) {
        if self.disable_events {
            let next_key = self.compute_render_key();
            if next_key != self.last_rendered_key {
                self.last_rendered_key = next_key;
                ctx.mark_dirty();
            }
            return;
        }
        // Fast-path during active 60 FPS spring animation: advance visual_pos without polling D-Bus
        if self.anim_active {
            if self.step_spring() {
                if !self.anim_active {
                    self.last_rendered_key = self.compute_render_key();
                }
                ctx.mark_dirty();
            }
            return;
        }

        let prev_rev = self.cached_snapshot.revision;
        let prev_sources_len = self.cached_snapshot.sources.len();
        let prev_hint = self.cached_snapshot.status_hint.clone();
        self.cached_snapshot =
            CalendarService::global().snapshot(self.source_mode, &self.custom_ics);

        if let Some(wait_rev) = self.pending_refresh_rev {
            if self.cached_snapshot.revision != wait_rev {
                self.pending_refresh_rev = None;
            }
        }

        let ev_count = self.visible_events().len();
        if self.current_page > ev_count {
            self.snap_to_page(0);
            self.last_interaction = None;
        } else if self.current_page > 0 {
            if let (Some(timeout), Some(last_at)) =
                (self.auto_return_duration(), self.last_interaction)
            {
                if last_at.elapsed() >= timeout {
                    // Smooth spring glide back home to Today's Date on 10s idle
                    self.animate_to(0, 0.0);
                    self.last_interaction = None;
                    ctx.mark_dirty();
                    return;
                }
            }
        }

        if self.cached_snapshot.revision != prev_rev
            && (self.cached_snapshot.sources.len() != prev_sources_len
                || self.cached_snapshot.status_hint != prev_hint)
        {
            ctx.push(HostCommand::RefreshConfigRows);
        }

        let next_key = self.compute_render_key();
        if next_key != self.last_rendered_key {
            self.last_rendered_key = next_key;
            ctx.mark_dirty();
        }
    }

    fn config_rows(&self, ctx: &ConfigContext) -> Vec<BridgeConfigRow> {
        if ctx.get_bool("disable_events", false) {
            return build_calendar_config_rows(ctx, &CalendarSnapshot::default());
        }
        let source_mode = ctx
            .get_usize("source_mode", 0)
            .min(SOURCE_MODE_OPTIONS.len() - 1);
        let custom_ics = ctx.get_str("custom_ics", "");
        let snap = CalendarService::global().snapshot(source_mode, &custom_ics);
        build_calendar_config_rows(ctx, &snap)
    }

    fn on_config_changed(&mut self, ctx: &mut ActionContext, row_idx: usize, change: ConfigChange) {
        let mut trigger_refresh = false;
        let prev_disabled = self.disable_events;
        match row_idx {
            ROW_DISABLE_EVENTS => {
                if let Some(act) = change.active {
                    ctx.set_setting("disable_events", json!(act));
                    if !act && prev_disabled {
                        trigger_refresh = true;
                    }
                }
            }
            0 => {
                if let Some(sel) = change.selected {
                    ctx.set_setting("source_mode", json!(sel));
                    ctx.set_setting("calendar_id", json!(""));
                    trigger_refresh = true;
                }
            }
            1 => {
                if let Some(sel) = change.selected {
                    if sel == 0 {
                        ctx.set_setting("calendar_id", json!(""));
                    } else if let Some(src) = self.cached_snapshot.sources.get(sel - 1) {
                        ctx.set_setting("calendar_id", json!(src.id));
                    }
                }
            }
            2 => {
                if let Some(txt) = change.text {
                    ctx.set_setting("custom_ics", json!(txt));
                    trigger_refresh = true;
                }
            }
            3 => {
                if let Some(act) = change.active {
                    ctx.set_setting("hide_past", json!(act));
                }
            }
            4 => {
                if let Some(act) = change.active {
                    ctx.set_setting("include_birthdays", json!(act));
                }
            }
            5 => {
                if let Some(sel) = change.selected {
                    ctx.set_setting("time_format", json!(sel));
                }
            }
            6 => {
                if let Some(sel) = change.selected {
                    ctx.set_setting("auto_return", json!(sel));
                }
            }
            7 => {
                if let Some(col) = change.color {
                    ctx.set_setting("accent_color", json!(col));
                }
            }
            _ => {}
        }

        self.sync_from_settings(ctx);
        if self.disable_events {
            self.cached_snapshot = CalendarSnapshot::default();
            self.pending_refresh_rev = None;
            self.last_interaction = None;
            self.snap_to_page(0);
        } else {
            if trigger_refresh {
                self.pending_refresh_rev = Some(self.cached_snapshot.revision);
                CalendarService::global().request_refresh(self.source_mode, &self.custom_ics);
            }
            self.cached_snapshot =
                CalendarService::global().snapshot(self.source_mode, &self.custom_ics);
            let ev_count = self.visible_events().len();
            if self.current_page > ev_count {
                self.snap_to_page(0);
                self.last_interaction = None;
            }
        }
        self.last_rendered_key = self.compute_render_key();
        ctx.push(HostCommand::RefreshConfigRows);
        ctx.mark_dirty();
    }

    fn on_button_clicked(&mut self, ctx: &mut ActionContext, row_idx: usize) {
        if row_idx == 8 && !self.disable_events {
            self.sync_from_settings(ctx);
            self.pending_refresh_rev = Some(self.cached_snapshot.revision);
            CalendarService::global().request_refresh(self.source_mode, &self.custom_ics);
            ctx.mark_dirty();
        }
    }

    fn render_visual(&self, cr: &cairo::Context, w: f64, h: f64) -> bool {
        let surf = if w > h * 1.35 {
            SlotSurface::Dial
        } else {
            self.surface
        };
        self.render_visual_for_surface(cr, w, h, surf)
    }

    fn render_visual_for_surface(
        &self,
        cr: &cairo::Context,
        w: f64,
        h: f64,
        surface: SlotSurface,
    ) -> bool {
        if surface == SlotSurface::Dial || w > h * 1.35 {
            self.render_dial(cr, w, h);
        } else {
            self.render_key(cr, w, h);
        }
        true
    }
}

fn build_calendar_config_rows(
    ctx: &ConfigContext,
    snap: &CalendarSnapshot,
) -> Vec<BridgeConfigRow> {
    let disable_events = ctx.get_bool("disable_events", false);
    let source_mode = ctx
        .get_usize("source_mode", 0)
        .min(SOURCE_MODE_OPTIONS.len() - 1);
    let saved_cal_id = ctx.get_str("calendar_id", "");
    let custom_ics = ctx.get_str("custom_ics", "");

    let mut r_disable = make_row(ROW_DISABLE_EVENTS, "SwitchRow", "Disable Events");
    r_disable.subtitle = "Show today's date only without syncing or displaying events".into();
    r_disable.active = disable_events;

    let mut r0 = make_row(0, "ComboRow", "Source");
    r0.options = SOURCE_MODE_OPTIONS.iter().map(|s| s.to_string()).collect();
    r0.selected = source_mode;
    r0.visible = !disable_events;

    let mut cal_opts = vec!["All Enabled Calendars".to_string()];
    let mut cal_sel = 0usize;
    for (i, s) in snap.sources.iter().enumerate() {
        cal_opts.push(s.name.clone());
        if !saved_cal_id.is_empty() && s.id == saved_cal_id {
            cal_sel = i + 1;
        }
    }
    let mut r1 = make_row(1, "ComboRow", "Calendar");
    r1.options = cal_opts;
    r1.selected = cal_sel;
    r1.visible = !disable_events && source_mode != 3 && !snap.sources.is_empty();

    let mut r2 = make_row(2, "EntryRow", "ICS File / URL");
    r2.text = custom_ics.clone();
    // Shown in explicit ICS mode, or in Auto mode when no desktop calendar daemon is active (e.g. XFCE / tiling WM)
    r2.visible = !disable_events
        && (source_mode == 3
            || (source_mode == 0 && (snap.sources.is_empty() || !custom_ics.trim().is_empty())));

    let mut r3 = make_row(3, "SwitchRow", "Hide Past Events");
    r3.active = ctx.get_bool("hide_past", false);
    r3.visible = !disable_events;

    let mut r4 = make_row(4, "SwitchRow", "Include Birthdays");
    r4.active = ctx.get_bool("include_birthdays", true);
    r4.visible = !disable_events && source_mode != 3 && snap.sources.iter().any(|s| s.is_contacts);

    let mut r5 = make_row(5, "ComboRow", "Time Format");
    r5.options = TIME_FORMAT_OPTIONS.iter().map(|s| s.to_string()).collect();
    r5.selected = ctx.get_usize("time_format", 0).min(1);
    r5.visible = !disable_events;

    let mut r6 = make_row(6, "ComboRow", "Auto-Return");
    r6.options = AUTO_RETURN_OPTIONS.iter().map(|s| s.to_string()).collect();
    r6.selected = ctx
        .get_usize("auto_return", 1)
        .min(AUTO_RETURN_OPTIONS.len() - 1);
    r6.visible = !disable_events;

    let mut r7 = make_row(7, "ColorRow", "Date Color");
    r7.color = ctx.get_str("accent_color", "#9146ff");

    let mut r8 = make_row(8, "ButtonRow", "");
    r8.button_label = "Refresh".into();
    r8.subtitle = "Refresh today's calendar events now".into();
    r8.inline = true;
    r8.visible = !disable_events;

    let mut rows = vec![r_disable, r0, r1, r2, r3, r4, r5, r6, r7, r8];

    if !disable_events {
        if let Some(ref hint) = snap.status_hint {
            let mut r_hint = make_row(9, "CalloutRow", "Calendar Setup");
            r_hint.subtitle = hint.clone();
            r_hint.button_icon = "x-office-calendar-symbolic".into();
            rows.push(r_hint);
        }

        if ctx.surface == SlotSurface::Dial {
            let mut r_info = make_row(10, "ActionRow", "Dial Controls");
            r_info.subtitle =
                "Rotate: Scroll Events Up / Down · Press: Return to Date / Refresh".into();
            rows.push(r_info);
        }
    }

    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_day_timed_rrule_exdate_recurrence_override_and_colors() {
        let target = CivilDate {
            year: 2026,
            month: 12,
            day: 7, // Monday
        };
        let ics = "\
BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
BEGIN:VEVENT\r\n\
UID:allday-1\r\n\
SUMMARY:Company Offsite\r\n\
DTSTART;VALUE=DATE:20261206\r\n\
DTEND;VALUE=DATE:20261208\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:weekly-standup\r\n\
SUMMARY:Engineering Standup\\, Core\r\n\
DTSTART:20261130T093000\r\n\
DTEND:20261130T100000\r\n\
RRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR\r\n\
BEGIN:VALARM\r\n\
SUMMARY:Alarm Should Not Overwrite Title\r\n\
DURATION:PT15M\r\n\
END:VALARM\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:daily-excluded\r\n\
SUMMARY:Skipped Routine\r\n\
DTSTART:20261201T080000\r\n\
DTEND:20261201T083000\r\n\
RRULE:FREQ=DAILY\r\n\
EXDATE:20261207T080000\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:moved-master\r\n\
SUMMARY:Original 1:1\r\n\
DTSTART:20261130T140000\r\n\
DTEND:20261130T143000\r\n\
RRULE:FREQ=WEEKLY;BYDAY=MO\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:moved-master\r\n\
RECURRENCE-ID:20261207T140000\r\n\
SUMMARY:Rescheduled 1:1\r\n\
DTSTART:20261207T160000\r\n\
DTEND:20261207T163000\r\n\
COLOR:#ff5500\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:cancelled-1\r\n\
SUMMARY:Cancelled Meeting\r\n\
STATUS:CANCELLED\r\n\
DTSTART:20261207T110000\r\n\
DTEND:20261207T120000\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

        let mut events =
            parse_ics_events_for_date(ics, target, "cal-work", "Work", Some("#16a765"), false);
        dedupe_and_sort_events(&mut events);

        assert_eq!(events.len(), 3);
        // All-day comes first, inheriting calendar color
        assert!(events[0].is_all_day);
        assert_eq!(events[0].summary, "Company Offsite");
        assert_eq!(events[0].color.as_deref(), Some("#16a765"));

        // Weekly standup expanded onto Monday Dec 7 (VALARM summary ignored, \, unescaped)
        assert!(!events[1].is_all_day);
        assert_eq!(events[1].summary, "Engineering Standup, Core");
        assert_eq!(events[1].color.as_deref(), Some("#16a765"));

        // RECURRENCE-ID replaced master occurrence and applied per-event COLOR override
        assert_eq!(events[2].summary, "Rescheduled 1:1");
        assert_eq!(events[2].color.as_deref(), Some("#ff5500"));
    }

    #[test]
    fn parses_eds_source_ini_and_kde_eventviews_colors() {
        let eds_ini = "\
[Data Source]\n\
DisplayName=Work (Microsoft 365)\n\
Enabled=true\n\
Parent=goa-parent-1\n\
[Calendar]\n\
BackendName=ews\n\
Color=#16A765\n\
Selected=true\n";
        let meta = parse_eds_source_ini("cal-uid-1", eds_ini);
        assert!(meta.has_calendar);
        assert_eq!(meta.display_name, "Work (Microsoft 365)");
        assert_eq!(meta.calendar_backend, "ews");
        assert_eq!(meta.calendar_color.as_deref(), Some("#16a765"));
        assert!(meta.enabled && meta.calendar_selected);

        let kde_rc = "[Resources Colors]\n14=205,116,230\n22=#16a765\n";
        let mut colors = HashMap::new();
        parse_kde_eventviews_colors_str(kde_rc, &mut colors);
        assert_eq!(colors.get("14").map(String::as_str), Some("#cd74e6"));
        assert_eq!(colors.get("22").map(String::as_str), Some("#16a765"));
    }

    #[test]
    fn calendar_key_pages_dial_vertical_scroll_and_auto_return_work() {
        let today = CivilDate::today_local();
        let base = today.local_midnight_epoch();
        let mut act = CalendarAction::new();
        act.cached_snapshot = CalendarSnapshot {
            date: today,
            sources: vec![CalendarSourceInfo {
                id: "work".into(),
                name: "Work".into(),
                color: Some("#16a765".into()),
                backend: "eds:caldav".into(),
                is_contacts: false,
            }],
            events: vec![
                CalendarEvent {
                    uid: "1".into(),
                    summary: "Morning Standup".into(),
                    start_ts: base + 9 * 3600,
                    end_ts: base + 9 * 3600 + 1800,
                    is_all_day: false,
                    calendar_id: "work".into(),
                    calendar_name: "Work".into(),
                    color: Some("#16a765".into()),
                    is_contacts: false,
                },
                CalendarEvent {
                    uid: "2".into(),
                    summary: "Design Review".into(),
                    start_ts: base + 14 * 3600,
                    end_ts: base + 15 * 3600,
                    is_all_day: false,
                    calendar_id: "work".into(),
                    calendar_name: "Work".into(),
                    color: Some("#cd74e6".into()),
                    is_contacts: false,
                },
            ],
            status_hint: None,
            fetched_at: Some(Instant::now()),
            revision: 1,
        };

        let mut settings = HashMap::new();
        let profiles = vec!["Default".to_string()];

        // Key press cycles 0 -> 1 -> 2 -> 0
        assert_eq!(act.current_page, 0);
        {
            let mut ctx = ActionContext::new("key_0", &mut settings, &profiles, "Default", 0, 1, 80);
            act.on_key_down(&mut ctx);
            assert_eq!(act.current_page, 1);
            act.on_key_down(&mut ctx);
            assert_eq!(act.current_page, 2);
            act.on_key_down(&mut ctx);
            assert_eq!(act.current_page, 0);
        }

        // Dial rotation scrolls vertically down (CW) and up (CCW), clamped at 0..=2
        {
            let mut ctx = ActionContext::new("dial_0", &mut settings, &profiles, "Default", 0, 1, 80);
            act.last_rotate_at = None;
            act.on_dial_rotate(&mut ctx, 1);
            assert_eq!(act.current_page, 1);
            act.last_rotate_at = None;
            act.on_dial_rotate(&mut ctx, 1);
            assert_eq!(act.current_page, 2);
            act.last_rotate_at = None;
            act.on_dial_rotate(&mut ctx, 1);
            assert_eq!(act.current_page, 2); // clamped at bottom
            act.last_rotate_at = None;
            act.on_dial_rotate(&mut ctx, -1);
            assert_eq!(act.current_page, 1);
        }

        // Cairo rendering succeeds on both Key and Dial across Date, Event, and mid-spring frames
        let key_surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 120, 120).unwrap();
        let key_cr = cairo::Context::new(&key_surf).unwrap();
        let dial_surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 140, 70).unwrap();
        let dial_cr = cairo::Context::new(&dial_surf).unwrap();
        for p in 0..=2 {
            act.snap_to_page(p);
            assert!(act.render_visual_for_surface(&key_cr, 120.0, 120.0, SlotSurface::Key));
            assert!(act.render_visual_for_surface(&dial_cr, 140.0, 70.0, SlotSurface::Dial));
        }

        // Continuous spring animation requests 16ms (60 FPS) tick, advances smoothly, and settles cleanly
        act.snap_to_page(0);
        act.animate_to(1, 1.0);
        assert_eq!(act.tick_interval(), Some(Duration::from_millis(16)));
        act.last_anim_step = Some(Instant::now() - Duration::from_millis(16));
        assert!(act.step_spring());
        assert!(act.visual_pos > 0.1 && act.visual_pos < 1.0);
        assert!(act.render_visual_for_surface(&key_cr, 120.0, 120.0, SlotSurface::Key));
        assert!(act.render_visual_for_surface(&dial_cr, 140.0, 70.0, SlotSurface::Dial));

        // 10s idle auto-return resets back to Page 0 (Today's Date)
        act.snap_to_page(1);
        act.last_interaction = Some(Instant::now() - Duration::from_secs(11));
        assert!(act
            .auto_return_duration()
            .map(|d| act.last_interaction.unwrap().elapsed() >= d)
            .unwrap_or(false));
    }

    #[test]
    fn disable_events_mode_hides_event_rows_skips_polling_and_renders_date_only() {
        // ISO-8601 week calculation edge cases
        assert_eq!(
            CivilDate { year: 2025, month: 12, day: 29 }.iso_week_number(),
            1
        );
        assert_eq!(
            CivilDate { year: 2026, month: 1, day: 1 }.iso_week_number(),
            1
        );
        assert_eq!(
            CivilDate { year: 2026, month: 12, day: 13 }.iso_week_number(),
            50
        );

        let mut settings = HashMap::new();
        settings.insert("disable_events".into(), json!(true));
        let profiles = vec!["Default".to_string()];

        let mut act = CalendarAction::new();
        act.snap_to_page(2);
        {
            let mut ctx = ActionContext::new("key_0", &mut settings, &profiles, "Default", 0, 1, 80);
            act.on_load(&mut ctx);
            assert!(act.disable_events);
            assert_eq!(act.current_page, 0);
            assert!(act.visible_events().is_empty());
            assert_eq!(act.tick_interval(), Some(Duration::from_secs(10)));

            // Presses & rotations are clean no-ops when events are disabled
            act.on_key_down(&mut ctx);
            assert_eq!(act.current_page, 0);
            act.on_dial_rotate(&mut ctx, 1);
            assert_eq!(act.current_page, 0);
            act.on_dial_press(&mut ctx);
            assert_eq!(act.current_page, 0);
        }

        // Config rows collapse to ONLY "Disable Events" and "Date Color" (even on Dial and with a status hint)
        let snap_with_hint = CalendarSnapshot {
            status_hint: Some("No desktop Online Accounts calendar found.".into()),
            ..CalendarSnapshot::default()
        };
        let cfg_ctx = ConfigContext {
            slot: "dial_0",
            surface: SlotSurface::Dial,
            settings: &settings,
            available_profiles: &profiles,
            active_profile_name: "Default",
            current_page_idx: 0,
            total_pages: 1,
            current_brightness: 80,
            device_key: "dev",
            available_decks: &[],
        };
        let rows = build_calendar_config_rows(&cfg_ctx, &snap_with_hint);
        let visible_titles: Vec<&str> = rows
            .iter()
            .filter(|r| r.visible)
            .map(|r| r.title.as_str())
            .collect();
        assert_eq!(visible_titles, vec!["Disable Events", "Date Color"]);

        // Both Date-Only Key and Date-Only Dial render cleanly via Cairo
        let key_surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 120, 120).unwrap();
        let key_cr = cairo::Context::new(&key_surf).unwrap();
        assert!(act.render_visual_for_surface(&key_cr, 120.0, 120.0, SlotSurface::Key));

        let dial_surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 200, 100).unwrap();
        let dial_cr = cairo::Context::new(&dial_surf).unwrap();
        assert!(act.render_visual_for_surface(&dial_cr, 200.0, 100.0, SlotSurface::Dial));
    }
}
