//! Pure-Rust IANA timezone validation and UTC-offset lookup via system TZif files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

/// Parsed TZif transition table (RFC 8536 v1/v2/v3).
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
            Err(0) => {
                // Before first transition: first non-DST or index 0.
                return self.offsets.first().copied().unwrap_or(0);
            }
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

fn zoneinfo_path(tz: &str) -> Option<PathBuf> {
    if tz.is_empty() || tz.starts_with('/') || tz.contains("..") || tz.contains('\\') || tz.contains('\0') {
        return None;
    }
    let roots = [
        Path::new("/usr/share/zoneinfo"),
        Path::new("/var/db/timezone/zoneinfo"),
        Path::new("/usr/share/lib/zoneinfo"),
    ];
    for root in roots {
        let candidate = root.join(tz);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn load_tz(tz: &str) -> Option<TzData> {
    if matches!(tz, "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "Etc/GMT+0" | "Etc/GMT-0" | "Z") {
        return Some(TzData::utc());
    }
    static CACHE: OnceLock<Mutex<HashMap<String, Option<TzData>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(cached) = guard.get(tz)
    {
        return cached.clone();
    }
    let loaded = zoneinfo_path(tz).and_then(|p| std::fs::read(p).ok()).and_then(|b| TzData::parse(&b));
    if let Ok(mut guard) = cache.lock() {
        guard.insert(tz.to_owned(), loaded.clone());
    }
    loaded
}

/// Best-effort local IANA timezone name (defaults to `"UTC"`).
pub fn system_timezone() -> String {
    if let Ok(link) = std::fs::read_link("/etc/localtime") {
        let s = link.to_string_lossy();
        if let Some((_, tail)) = s.split_once("zoneinfo/")
            && load_tz(tail).is_some()
        {
            return tail.to_owned();
        }
    }
    "UTC".to_owned()
}

/// Validate an IANA timezone name (empty defaults to [`system_timezone`]).
pub fn validate_timezone(value: &str) -> Result<String, String> {
    let trimmed = value.trim();
    let tz = if trimmed.is_empty() { system_timezone() } else { trimmed.to_owned() };
    if load_tz(&tz).is_some() { Ok(tz) } else { Err(format!("Unknown timezone \"{tz}\".")) }
}

/// UTC offset in seconds at `unix_secs` for the validated timezone `tz`.
pub fn utc_offset_secs(tz: &str, unix_secs: i64) -> Option<i32> {
    load_tz(tz).map(|data| data.offset_secs(unix_secs))
}

/// Convert a Unix timestamp (seconds) into wall-clock `PrimitiveDateTime` in `tz`.
pub fn to_local_datetime(tz: &str, unix_secs: i64) -> Option<PrimitiveDateTime> {
    let offset_secs = utc_offset_secs(tz, unix_secs)?;
    let offset = UtcOffset::from_whole_seconds(offset_secs).ok()?;
    let dt = OffsetDateTime::from_unix_timestamp(unix_secs).ok()?.to_offset(offset);
    Some(PrimitiveDateTime::new(dt.date(), dt.time()))
}

/// Convert a wall-clock `PrimitiveDateTime` in `tz` back to Unix seconds (choosing earliest valid
/// instant on fall-back, or advancing past spring-forward gap).
pub fn from_local_datetime(tz: &str, local: PrimitiveDateTime) -> Option<i64> {
    let naive_utc = local.assume_utc().unix_timestamp();
    // Estimate offset using naive_utc, refine once for DST boundaries.
    let data = load_tz(tz)?;
    let off1 = i64::from(data.offset_secs(naive_utc));
    let cand1 = naive_utc - off1;
    let off2 = i64::from(data.offset_secs(cand1));
    let cand2 = naive_utc - off2;
    let check_off = i64::from(data.offset_secs(cand2));
    if check_off == off2 {
        Some(cand2)
    } else {
        // Spring-forward gap: use the later offset.
        Some(naive_utc - check_off)
    }
}

/// Calendar year of `timestamp_ms` in `tz`.
pub fn year_in_timezone(timestamp_ms: i64, tz: &str) -> Option<i32> {
    let secs = timestamp_ms.div_euclid(1_000);
    to_local_datetime(tz, secs).map(|dt| dt.year())
}

/// Helper to construct a `PrimitiveDateTime`.
pub fn make_local(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Option<PrimitiveDateTime> {
    let m = Month::try_from(month).ok()?;
    let d = Date::from_calendar_date(year, m, day).ok()?;
    let t = Time::from_hms(hour, minute, second).ok()?;
    Some(PrimitiveDateTime::new(d, t))
}

/// `new Date(at).toLocaleString("en-US", { timeZone })`: `1/2/2026, 3:04:05 PM`.
pub fn format_local_datetime(at_ms: i64, tz: &str) -> String {
    let Some(at) = to_local_datetime(tz, at_ms.div_euclid(1_000)) else { return String::new() };
    let hour = at.hour();
    format!(
        "{}/{}/{}, {}:{:02}:{:02} {}",
        u8::from(at.month()),
        at.day(),
        at.year(),
        if hour % 12 == 0 { 12 } else { hour % 12 },
        at.minute(),
        at.second(),
        if hour < 12 { "AM" } else { "PM" }
    )
}

/// `Intl.DateTimeFormat("en-US", …)` as the approval card spells a time: `Jan 2, 2026, 3:04 PM`.
pub fn format_short_datetime(at_ms: i64, tz: &str) -> String {
    let Some(at) = to_local_datetime(tz, at_ms.div_euclid(1_000)) else { return String::new() };
    let hour = at.hour();
    format!(
        "{} {}, {}, {}:{:02} {}",
        &at.month().to_string()[..3],
        at.day(),
        at.year(),
        if hour % 12 == 0 { 12 } else { hour % 12 },
        at.minute(),
        if hour < 12 { "AM" } else { "PM" }
    )
}

/// The time zones this computer knows, by IANA name (`Intl.supportedValuesOf("timeZone")`), sorted;
/// empty where the system's zone table is missing.
pub fn available_timezones() -> &'static [String] {
    static ZONES: OnceLock<Vec<String>> = OnceLock::new();
    ZONES.get_or_init(|| {
        let table = ["/usr/share/zoneinfo/zone.tab", "/var/db/timezone/zoneinfo/zone.tab"]
            .iter()
            .find_map(|path| std::fs::read_to_string(path).ok())
            .unwrap_or_default();
        let mut zones: Vec<String> = table
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.split('\t').nth(2))
            .map(|zone| zone.trim().to_owned())
            .filter(|zone| !zone.is_empty())
            .collect();
        zones.sort_unstable();
        zones.dedup();
        zones
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_listed_zones_are_ones_a_task_can_be_saved_with() {
        let zones = available_timezones();
        assert!(zones.iter().any(|zone| zone == "Asia/Tokyo"), "{} zones", zones.len());
        assert!(zones.is_sorted());
        for zone in zones {
            assert_eq!(validate_timezone(zone).as_ref(), Ok(zone));
        }
    }
}
