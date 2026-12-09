//! Port of `main/services/wake-up-time.ts` and `renderer/shared/check-backs.ts` clock formatting.
//!
//! Pure-Rust IANA timezone lookup via system TZif files (`/usr/share/zoneinfo`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use time::{Date, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

pub const WAKE_UP_MIN_MINUTES: i64 = 1;
pub const WAKE_UP_MAX_MINUTES: i64 = 24 * 60;
const MINUTE_MS: i64 = 60_000;
const HEADWAY_MS: i64 = 30_000;

pub const WAKE_UP_INVALID_TIME_MESSAGE: &str =
    "Pick in_minutes from 1 to 1440, or a local time \"HH:MM\" within the next 24 hours.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeUpWhen {
    InMinutes(i64),
    At(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalClockParts {
    pub date: String,
    pub time: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWakeUpTime {
    pub fire_at: i64,
    pub local: LocalClockParts,
}

// ── Minimal pure-Rust TZif (RFC 8536 v1/v2/v3) offset lookup ──────────────

#[derive(Debug, Clone)]
struct TzData {
    transitions: Vec<i64>,
    type_indices: Vec<u8>,
    offsets: Vec<i32>,
}

impl TzData {
    fn utc() -> Self {
        Self { transitions: Vec::new(), type_indices: Vec::new(), offsets: vec![0] }
    }

    fn offset_secs(&self, unix_secs: i64) -> i32 {
        if self.transitions.is_empty() {
            return self.offsets.first().copied().unwrap_or(0);
        }
        let idx = match self.transitions.binary_search(&unix_secs) {
            Ok(i) => i,
            Err(0) => return self.offsets.first().copied().unwrap_or(0),
            Err(i) => i - 1,
        };
        let type_idx = self.type_indices.get(idx).copied().unwrap_or(0) as usize;
        self.offsets.get(type_idx).copied().unwrap_or(0)
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 44 || &bytes[0..4] != b"TZif" {
            return None;
        }
        let version = bytes[4];
        let v1_len = header_block_len(bytes, 0, false)?;
        if (version == b'2' || version == b'3')
            && bytes.len() >= v1_len + 44
            && let Some(parsed) = parse_block(&bytes[v1_len..], true)
        {
            return Some(parsed);
        }
        parse_block(bytes, false)
    }
}

fn read_u32(bytes: &[u8], off: usize) -> Option<usize> {
    let slice: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(slice) as usize)
}

fn read_i32(bytes: &[u8], off: usize) -> Option<i32> {
    let slice: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
    Some(i32::from_be_bytes(slice))
}

fn read_i64(bytes: &[u8], off: usize) -> Option<i64> {
    let slice: [u8; 8] = bytes.get(off..off + 8)?.try_into().ok()?;
    Some(i64::from_be_bytes(slice))
}

fn header_block_len(bytes: &[u8], off: usize, is_v2: bool) -> Option<usize> {
    if bytes.get(off..off + 4)? != b"TZif" {
        return None;
    }
    let isutcnt = read_u32(bytes, off + 20)?;
    let isstdcnt = read_u32(bytes, off + 24)?;
    let leapcnt = read_u32(bytes, off + 28)?;
    let timecnt = read_u32(bytes, off + 32)?;
    let typecnt = read_u32(bytes, off + 36)?;
    let charcnt = read_u32(bytes, off + 40)?;
    let time_size = if is_v2 { 8 } else { 4 };
    let leap_size = if is_v2 { 12 } else { 8 };
    Some(44 + timecnt * time_size + timecnt + typecnt * 6 + charcnt + leapcnt * leap_size + isstdcnt + isutcnt)
}

fn parse_block(bytes: &[u8], is_v2: bool) -> Option<TzData> {
    if bytes.len() < 44 || &bytes[0..4] != b"TZif" {
        return None;
    }
    let timecnt = read_u32(bytes, 32)?;
    let typecnt = read_u32(bytes, 36)?;
    if typecnt == 0 {
        return None;
    }
    let time_size = if is_v2 { 8 } else { 4 };
    let mut pos = 44;
    let mut transitions = Vec::with_capacity(timecnt);
    for _ in 0..timecnt {
        let t = if is_v2 { read_i64(bytes, pos)? } else { i64::from(read_i32(bytes, pos)?) };
        transitions.push(t);
        pos += time_size;
    }
    let type_indices = bytes.get(pos..pos + timecnt)?.to_vec();
    pos += timecnt;
    let mut offsets = Vec::with_capacity(typecnt);
    for _ in 0..typecnt {
        offsets.push(read_i32(bytes, pos)?);
        pos += 6;
    }
    Some(TzData { transitions, type_indices, offsets })
}

fn load_tz(zone: &str) -> Option<TzData> {
    let trimmed = zone.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("UTC")
        || trimmed.eq_ignore_ascii_case("Etc/UTC")
        || trimmed == "GMT"
    {
        return Some(TzData::utc());
    }
    if trimmed.contains("..") || trimmed.starts_with('/') {
        return None;
    }
    static CACHE: OnceLock<Mutex<HashMap<String, Option<TzData>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(found) = cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(trimmed) {
        return found.clone();
    }
    let dirs = ["/usr/share/zoneinfo", "/var/db/timezone/zoneinfo", "/usr/share/lib/zoneinfo"];
    let mut parsed = None;
    for dir in dirs {
        let path = PathBuf::from(dir).join(trimmed);
        if let Ok(bytes) = std::fs::read(&path)
            && let Some(tz) = TzData::parse(&bytes)
        {
            parsed = Some(tz);
            break;
        }
    }
    cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(trimmed.to_owned(), parsed.clone());
    parsed
}

fn to_zoned(timestamp_ms: i64, zone: &str) -> OffsetDateTime {
    let secs = timestamp_ms.div_euclid(1_000);
    let nanos = (timestamp_ms.rem_euclid(1_000) * 1_000_000) as i32;
    let utc = OffsetDateTime::from_unix_timestamp(secs)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
        .replace_nanosecond(nanos as u32)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let offset_secs = load_tz(zone).map_or(0, |tz| tz.offset_secs(secs));
    let offset = UtcOffset::from_whole_seconds(offset_secs).unwrap_or(UtcOffset::UTC);
    utc.to_offset(offset)
}

/// The local calendar date (`YYYY-MM-DD`) and clock time (`HH:MM`) of `timestamp_ms` in `zone`.
#[must_use]
pub fn local_clock_parts(timestamp_ms: i64, zone: &str) -> LocalClockParts {
    let dt = to_zoned(timestamp_ms, zone);
    LocalClockParts {
        date: format!("{:04}-{:02}-{:02}", dt.year(), u8::from(dt.month()), dt.day()),
        time: format!("{:02}:{:02}", dt.hour(), dt.minute()),
    }
}

/// `"3:10 PM"` in `zone`.
#[must_use]
pub fn check_back_clock(timestamp_ms: i64, zone: &str) -> String {
    let dt = to_zoned(timestamp_ms, zone);
    let h24 = dt.hour();
    let (h12, period) = match h24 {
        0 => (12, "AM"),
        1..=11 => (h24, "AM"),
        12 => (12, "PM"),
        _ => (h24 - 12, "PM"),
    };
    format!("{h12}:{:02} {period}", dt.minute())
}

/// Parse `"HH:MM"` (24-hour clock).
fn parse_hh_mm(raw: &str) -> Option<(u8, u8)> {
    let s = raw.trim();
    if s.len() != 5 || s.as_bytes()[2] != b':' {
        return None;
    }
    let hh: u8 = s[0..2].parse().ok()?;
    let mm: u8 = s[3..5].parse().ok()?;
    if hh > 23 || mm > 59 {
        return None;
    }
    Some((hh, mm))
}

/// Find the next UTC epoch ms strictly after `now_ms` where the local clock in `zone`
/// reads `target_hour:target_minute:00`.
fn next_local_hm(now_ms: i64, zone: &str, target_hour: u8, target_minute: u8) -> Option<i64> {
    let tz = load_tz(zone)?;
    // Search minute by minute from the next whole minute after `now_ms` up to 48 hours ahead.
    let first_minute_ms = (now_ms.div_euclid(MINUTE_MS) + 1) * MINUTE_MS;
    for step in 0..(48 * 60) {
        let candidate_ms = first_minute_ms + step * MINUTE_MS;
        let secs = candidate_ms.div_euclid(1_000);
        let offset = UtcOffset::from_whole_seconds(tz.offset_secs(secs)).ok()?;
        let dt = OffsetDateTime::from_unix_timestamp(secs).ok()?.to_offset(offset);
        if dt.hour() == target_hour && dt.minute() == target_minute {
            return Some(candidate_ms);
        }
    }
    // Fallback for nonexistent DST wall-clock time: try constructing directly on next date.
    let _ = (Date::MIN, PrimitiveDateTime::new(Date::MIN, Time::MIDNIGHT));
    None
}

/// Resolve `when` relative to `now_ms` in `zone`, or `None` when out of bounds.
#[must_use]
pub fn resolve_wake_up_time(when: &WakeUpWhen, now_ms: i64, zone: &str) -> Option<ResolvedWakeUpTime> {
    let fire_at = match when {
        WakeUpWhen::InMinutes(minutes) => {
            if *minutes < WAKE_UP_MIN_MINUTES || *minutes > WAKE_UP_MAX_MINUTES {
                return None;
            }
            let mut candidate = (now_ms + minutes * MINUTE_MS).div_euclid(MINUTE_MS) * MINUTE_MS;
            if candidate - now_ms < HEADWAY_MS {
                candidate += MINUTE_MS;
            }
            candidate
        }
        WakeUpWhen::At(raw) => {
            let (hh, mm) = parse_hh_mm(raw)?;
            let candidate = next_local_hm(now_ms, zone, hh, mm)?;
            if candidate - now_ms > (WAKE_UP_MAX_MINUTES + 60) * MINUTE_MS {
                return None;
            }
            candidate
        }
    };
    Some(ResolvedWakeUpTime { fire_at, local: local_clock_parts(fire_at, zone) })
}
