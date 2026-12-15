//! Frequency-first Bot routine schedules (`renderer/shared/bot-routine-schedule.ts`).
//!
//! People pick one of these in the routine editor; main derives the cron expression. Days of the
//! week use 0 = Sunday … 6 = Saturday. Raw cron never reaches a Bot surface.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::{Mutex, OnceLock};

use aiden_json::Value;

use super::util::has_exact_keys;

/// `BOT_ROUTINE_MAX_MONTH_DAY`.
pub const BOT_ROUTINE_MAX_MONTH_DAY: u8 = 28;

/// The error every invalid schedule throws (`"Invalid routine schedule."`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleError(pub String);

impl ScheduleError {
    /// Create the standard invalid-schedule error.
    pub fn invalid() -> Self {
        Self("Invalid routine schedule.".to_owned())
    }
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ScheduleError {}

/// `BotRoutineSchedule`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotRoutineSchedule {
    /// A one-off date and time.
    Once {
        /// `YYYY-MM-DD`.
        date: String,
        /// `HH:MM`.
        time: String,
    },
    /// Every day.
    Daily {
        /// `HH:MM`.
        time: String,
    },
    /// Monday through Friday.
    Weekdays {
        /// `HH:MM`.
        time: String,
    },
    /// Chosen weekdays.
    Weekly {
        /// 0 = Sunday … 6 = Saturday, sorted and unique.
        days: Vec<u8>,
        /// `HH:MM`.
        time: String,
    },
    /// One day a month (1–28).
    Monthly {
        /// Day of month.
        day: u8,
        /// `HH:MM`.
        time: String,
    },
}

impl BotRoutineSchedule {
    /// The schedule's kind string.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Once { .. } => "once",
            Self::Daily { .. } => "daily",
            Self::Weekdays { .. } => "weekdays",
            Self::Weekly { .. } => "weekly",
            Self::Monthly { .. } => "monthly",
        }
    }

    /// The `HH:MM` time.
    pub fn time(&self) -> &str {
        match self {
            Self::Once { time, .. }
            | Self::Daily { time }
            | Self::Weekdays { time }
            | Self::Weekly { time, .. }
            | Self::Monthly { time, .. } => time,
        }
    }
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// `parseBotRoutineTime` over a JSON schedule value.
pub fn parse_bot_routine_time_value(value: &Value) -> Result<(u8, u8), ScheduleError> {
    let Some(text) = value.as_str() else { return Err(ScheduleError::invalid()) };
    parse_bot_routine_time(text)
}

/// `parseBotRoutineTime` over `HH:MM`.
pub fn parse_bot_routine_time(text: &str) -> Result<(u8, u8), ScheduleError> {
    let bytes = text.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return Err(ScheduleError::invalid());
    }
    let digit = |byte: u8| -> Option<u8> { byte.is_ascii_digit().then(|| byte - b'0') };
    let (Some(h1), Some(h0), Some(m1), Some(m0)) = (digit(bytes[0]), digit(bytes[1]), digit(bytes[3]), digit(bytes[4]))
    else {
        return Err(ScheduleError::invalid());
    };
    let hour = h1 * 10 + h0;
    let minute = m1 * 10 + m0;
    if hour > 23 || minute > 59 {
        return Err(ScheduleError::invalid());
    }
    Ok((hour, minute))
}

/// `parseBotRoutineDate` over a JSON schedule value.
pub fn parse_bot_routine_date_value(value: &Value) -> Result<(i32, u8, u8), ScheduleError> {
    let Some(text) = value.as_str() else { return Err(ScheduleError::invalid()) };
    parse_bot_routine_date(text)
}

/// `parseBotRoutineDate` over `YYYY-MM-DD`: a real calendar date.
pub fn parse_bot_routine_date(text: &str) -> Result<(i32, u8, u8), ScheduleError> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(ScheduleError::invalid());
    }
    let digits = |range: std::ops::Range<usize>| -> Option<u32> {
        let part = text.get(range)?;
        part.bytes().all(|byte| byte.is_ascii_digit()).then(|| part.parse().ok()).flatten()
    };
    let (Some(year), Some(month), Some(day)) = (digits(0..4), digits(5..7), digits(8..10)) else {
        return Err(ScheduleError::invalid());
    };
    if !(1..=12).contains(&month) || day < 1 {
        return Err(ScheduleError::invalid());
    }
    let month = u8::try_from(month).map_err(|_| ScheduleError::invalid())?;
    if day > u32::from(days_in_month(year as i32, month)) {
        return Err(ScheduleError::invalid());
    }
    Ok((year as i32, month, u8::try_from(day).map_err(|_| ScheduleError::invalid())?))
}

/// `parseBotRoutineSchedule`: strict parser for untrusted (IPC, Remote, tool) schedule input.
pub fn parse_bot_routine_schedule(value: &Value) -> Result<BotRoutineSchedule, ScheduleError> {
    let Some(record) = value.as_object() else { return Err(ScheduleError::invalid()) };
    match record.get("kind").and_then(Value::as_str) {
        Some("daily") | Some("weekdays") => {
            if !has_exact_keys(record, &["kind", "time"], &[]) {
                return Err(ScheduleError::invalid());
            }
            parse_bot_routine_time_value(record.get("time").unwrap_or(&Value::Null))?;
            let time = record.get("time").and_then(Value::as_str).unwrap_or_default().to_owned();
            if record.get("kind").and_then(Value::as_str) == Some("daily") {
                Ok(BotRoutineSchedule::Daily { time })
            } else {
                Ok(BotRoutineSchedule::Weekdays { time })
            }
        }
        Some("weekly") => {
            if !has_exact_keys(record, &["kind", "days", "time"], &[]) {
                return Err(ScheduleError::invalid());
            }
            parse_bot_routine_time_value(record.get("time").unwrap_or(&Value::Null))?;
            let Some(days) = record.get("days").and_then(Value::as_array) else {
                return Err(ScheduleError::invalid());
            };
            if days.is_empty() || days.len() > 7 {
                return Err(ScheduleError::invalid());
            }
            let mut unique = BTreeSet::new();
            for day in days {
                let Some(day) =
                    day.as_f64().filter(|day| day.is_finite() && day.fract() == 0.0 && (0.0..=6.0).contains(day))
                else {
                    return Err(ScheduleError::invalid());
                };
                unique.insert(day as u8);
            }
            Ok(BotRoutineSchedule::Weekly {
                days: unique.into_iter().collect(),
                time: record.get("time").and_then(Value::as_str).unwrap_or_default().to_owned(),
            })
        }
        Some("monthly") => {
            if !has_exact_keys(record, &["kind", "day", "time"], &[]) {
                return Err(ScheduleError::invalid());
            }
            parse_bot_routine_time_value(record.get("time").unwrap_or(&Value::Null))?;
            let Some(day) = record.get("day").and_then(Value::as_f64).filter(|day| {
                day.is_finite() && day.fract() == 0.0 && (1.0..=f64::from(BOT_ROUTINE_MAX_MONTH_DAY)).contains(day)
            }) else {
                return Err(ScheduleError::invalid());
            };
            Ok(BotRoutineSchedule::Monthly {
                day: day as u8,
                time: record.get("time").and_then(Value::as_str).unwrap_or_default().to_owned(),
            })
        }
        Some("once") => {
            if !has_exact_keys(record, &["kind", "date", "time"], &[]) {
                return Err(ScheduleError::invalid());
            }
            parse_bot_routine_time_value(record.get("time").unwrap_or(&Value::Null))?;
            parse_bot_routine_date_value(record.get("date").unwrap_or(&Value::Null))?;
            Ok(BotRoutineSchedule::Once {
                date: record.get("date").and_then(Value::as_str).unwrap_or_default().to_owned(),
                time: record.get("time").and_then(Value::as_str).unwrap_or_default().to_owned(),
            })
        }
        _ => Err(ScheduleError::invalid()),
    }
}

/// `botRoutineCron`: five-part cron expression for a parsed schedule, interpreted in the
/// routine's timezone.
pub fn bot_routine_cron(schedule: &BotRoutineSchedule) -> Result<String, ScheduleError> {
    let (hour, minute) = parse_bot_routine_time(schedule.time())?;
    Ok(match schedule {
        BotRoutineSchedule::Daily { .. } => format!("{minute} {hour} * * *"),
        BotRoutineSchedule::Weekdays { .. } => format!("{minute} {hour} * * 1-5"),
        BotRoutineSchedule::Weekly { days, .. } => {
            let list = days.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
            format!("{minute} {hour} * * {list}")
        }
        BotRoutineSchedule::Monthly { day, .. } => format!("{minute} {hour} {day} * *"),
        BotRoutineSchedule::Once { date, .. } => {
            let (_, month, day) = parse_bot_routine_date(date)?;
            format!("{minute} {hour} {day} {month} *")
        }
    })
}

// ---------------------------------------------------------------------------
// Next-fire calculation (the production counterpart the routine scheduler and label share with
// croner). Uses system TZif files for IANA zone offsets.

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
            Ok(index) => index,
            Err(0) => return self.offsets.first().copied().unwrap_or(0),
            Err(index) => index - 1,
        };
        let type_index = self.type_indices.get(idx).copied().unwrap_or(0) as usize;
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

fn header_block_len(bytes: &[u8], offset: usize, v2: bool) -> Option<usize> {
    if bytes.get(offset..offset + 4)? != b"TZif" {
        return None;
    }
    let isutcnt = read_u32(bytes, offset + 20)?;
    let isstdcnt = read_u32(bytes, offset + 24)?;
    let leapcnt = read_u32(bytes, offset + 28)?;
    let timecnt = read_u32(bytes, offset + 32)?;
    let typecnt = read_u32(bytes, offset + 36)?;
    let charcnt = read_u32(bytes, offset + 40)?;
    let time_size = if v2 { 8 } else { 4 };
    let leap_size = if v2 { 12 } else { 8 };
    Some(44 + timecnt * time_size + timecnt + typecnt * 6 + charcnt + leapcnt * leap_size + isstdcnt + isutcnt)
}

fn parse_block(bytes: &[u8], v2: bool) -> Option<TzData> {
    if bytes.len() < 44 || &bytes[0..4] != b"TZif" {
        return None;
    }
    let timecnt = read_u32(bytes, 32)?;
    let typecnt = read_u32(bytes, 36)?;
    if typecnt == 0 {
        return None;
    }
    let time_size = if v2 { 8 } else { 4 };
    let mut position = 44;
    let mut transitions = Vec::with_capacity(timecnt);
    for _ in 0..timecnt {
        let transition = if v2 { read_i64(bytes, position)? } else { i64::from(read_i32(bytes, position)?) };
        transitions.push(transition);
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

fn load_tz(tz: &str) -> Option<TzData> {
    if matches!(tz, "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "GMT+0" | "GMT-0" | "Z" | "UCT" | "Universal") {
        return Some(TzData::utc());
    }
    if tz.is_empty() || tz.starts_with('/') || tz.contains("..") || tz.contains('\\') || tz.contains('\0') {
        return None;
    }
    static CACHE: OnceLock<Mutex<HashMap<String, Option<TzData>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(cached) = guard.get(tz)
    {
        return cached.clone();
    }
    let loaded = ["/usr/share/zoneinfo", "/var/db/timezone/zoneinfo", "/usr/share/lib/zoneinfo"]
        .iter()
        .map(|root| std::path::Path::new(root).join(tz))
        .find(|path| path.is_file())
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| TzData::parse(&bytes));
    if let Ok(mut guard) = cache.lock() {
        guard.insert(tz.to_owned(), loaded.clone());
    }
    loaded
}

/// UTC offset in seconds for `tz` at `unix_secs`.
pub fn utc_offset_secs(tz: &str, unix_secs: i64) -> Option<i64> {
    load_tz(tz).map(|data| i64::from(data.offset_secs(unix_secs)))
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, u8, u8) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month as u8, day as u8)
}

fn weekday_of_days(days: i64) -> u8 {
    (days + 4).rem_euclid(7) as u8
}

fn local_wall_to_utc_secs(tz: &str, wall_secs: i64) -> Option<i64> {
    let first_offset = utc_offset_secs(tz, wall_secs)?;
    let mut utc = wall_secs - first_offset;
    let second_offset = utc_offset_secs(tz, utc)?;
    if second_offset != first_offset {
        utc = wall_secs - second_offset;
    }
    Some(utc)
}

/// The next time a schedule fires at or after `from_ms` (strictly after), in `timezone`.
pub fn next_bot_routine_fire(
    schedule: &BotRoutineSchedule,
    from_ms: i64,
    timezone: &str,
) -> Result<i64, ScheduleError> {
    let (hour, minute) = parse_bot_routine_time(schedule.time())?;
    let once = match schedule {
        BotRoutineSchedule::Once { date, .. } => Some(parse_bot_routine_date(date)?),
        _ => None,
    };
    let tz_offset = utc_offset_secs(timezone, from_ms.div_euclid(1000))
        .ok_or_else(|| ScheduleError(format!("Unknown timezone \"{timezone}\".")))?;
    let local_secs = from_ms.div_euclid(1000) + tz_offset;
    let start_days = local_secs.div_euclid(86_400);
    for day_offset in 0..=400i64 {
        let days = start_days + day_offset;
        let (year, month, day) = civil_from_days(days);
        let matches = match schedule {
            BotRoutineSchedule::Daily { .. } => true,
            BotRoutineSchedule::Weekdays { .. } => (1..=5).contains(&weekday_of_days(days)),
            BotRoutineSchedule::Weekly { days: allowed, .. } => allowed.contains(&weekday_of_days(days)),
            BotRoutineSchedule::Monthly { day: wanted, .. } => day == *wanted,
            BotRoutineSchedule::Once { .. } => {
                once.is_some_and(|(y, m, d)| i64::from(y) == year && m == month && d == day)
            }
        };
        if !matches {
            continue;
        }
        let wall = days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60;
        let Some(utc) = local_wall_to_utc_secs(timezone, wall) else {
            continue;
        };
        let fire_ms = utc * 1_000;
        if fire_ms > from_ms {
            return Ok(fire_ms);
        }
    }
    Err(ScheduleError::invalid())
}

/// Parse `YYYY-MM-DDTHH:MM:SS(.mmm)?Z` into Unix milliseconds.
pub fn parse_utc_iso_ms(text: &str) -> Option<i64> {
    if text.len() < 20 || !text.ends_with('Z') {
        return None;
    }
    let date = text.get(0..10)?;
    let time = text.get(11..)?.strip_suffix('Z')?;
    let (year, month, day) = parse_bot_routine_date(date).ok()?;
    let (clock, millis) = match time.split_once('.') {
        Some((clock, fraction)) => {
            if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) || fraction.len() > 9 {
                return None;
            }
            let padded = format!("{fraction:0<3}");
            let ms: i64 = padded.get(0..3)?.parse().ok()?;
            (clock, ms)
        }
        None => (time, 0),
    };
    let bytes = clock.as_bytes();
    if bytes.len() != 8 || bytes[2] != b':' || bytes[5] != b':' {
        return None;
    }
    let field = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = clock.get(range)?;
        part.bytes().all(|b| b.is_ascii_digit()).then(|| part.parse().ok()).flatten()
    };
    let (hour, minute, second) = (field(0..2)?, field(3..5)?, field(6..8)?);
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(i64::from(year), i64::from(month), i64::from(day));
    Some((days * 86_400 + hour * 3_600 + minute * 60 + second) * 1_000 + millis)
}

/// Format Unix milliseconds as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn format_utc_iso_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1_000);
    let millis = ms.rem_euclid(1_000);
    let days = secs.div_euclid(86_400);
    let time = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = time / 3_600;
    let minute = (time % 3_600) / 60;
    let second = time % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}
