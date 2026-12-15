//! Minimal IANA timezone wall-clock lookup via the system TZif files.
//!
//! Ports the `Intl.DateTimeFormat` use in `main/services/bot-delivery/gate.ts` without adding a
//! runtime dependency: read the zoneinfo transition table, cache it, and offset a Unix instant.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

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
        let index = match self.transitions.binary_search(&unix_secs) {
            Ok(i) => i,
            Err(0) => return self.offsets.first().copied().unwrap_or(0),
            Err(i) => i - 1,
        };
        let type_index = self.type_indices.get(index).copied().unwrap_or(0) as usize;
        self.offsets.get(type_index).copied().unwrap_or(0)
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

fn read_u32(bytes: &[u8], offset: usize) -> Option<usize> {
    let slice: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(slice) as usize)
}

fn read_i32(bytes: &[u8], offset: usize) -> Option<i32> {
    let slice: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
    Some(i32::from_be_bytes(slice))
}

fn read_i64(bytes: &[u8], offset: usize) -> Option<i64> {
    let slice: [u8; 8] = bytes.get(offset..offset + 8)?.try_into().ok()?;
    Some(i64::from_be_bytes(slice))
}

fn header_block_len(bytes: &[u8], offset: usize, is_v2: bool) -> Option<usize> {
    if bytes.get(offset..offset + 4)? != b"TZif" {
        return None;
    }
    let isutcnt = read_u32(bytes, offset + 20)?;
    let isstdcnt = read_u32(bytes, offset + 24)?;
    let leapcnt = read_u32(bytes, offset + 28)?;
    let timecnt = read_u32(bytes, offset + 32)?;
    let typecnt = read_u32(bytes, offset + 36)?;
    let charcnt = read_u32(bytes, offset + 40)?;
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
    let mut position = 44;
    let mut transitions = Vec::with_capacity(timecnt);
    for _ in 0..timecnt {
        let t = if is_v2 { read_i64(bytes, position)? } else { i64::from(read_i32(bytes, position)?) };
        transitions.push(t);
        position += time_size;
    }
    let type_indices = bytes.get(position..position + timecnt)?.to_vec();
    position += timecnt;
    let mut offsets = Vec::with_capacity(typecnt);
    for _ in 0..typecnt {
        offsets.push(read_i32(bytes, position)?);
        position += 6;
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
    let loaded = zoneinfo_path(tz).and_then(|path| std::fs::read(path).ok()).and_then(|bytes| TzData::parse(&bytes));
    if let Ok(mut guard) = cache.lock() {
        guard.insert(tz.to_owned(), loaded.clone());
    }
    loaded
}

/// UTC offset in seconds at `unix_secs` for `tz`.
pub fn utc_offset_secs(tz: &str, unix_secs: i64) -> Option<i32> {
    load_tz(tz).map(|data| data.offset_secs(unix_secs))
}

/// Local wall-clock `(year, month, day, hour, minute)` in `tz` at `unix_secs`.
pub fn local_parts(tz: &str, unix_secs: i64) -> Option<(i32, u8, u8, u8, u8)> {
    let offset = i64::from(utc_offset_secs(tz, unix_secs)?);
    let dt = time::OffsetDateTime::from_unix_timestamp(unix_secs.checked_add(offset)?).ok()?;
    Some((dt.year(), u8::from(dt.month()), dt.day(), dt.hour(), dt.minute()))
}
