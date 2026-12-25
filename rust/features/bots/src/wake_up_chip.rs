//! A wake-up the Bot set for itself (`renderer/components/bots/wake-up-chip.tsx`,
//! `renderer/shared/bot-wake-ups.ts`): a receipt line, "Wake-up at 3:10 PM · Cancel".
//! Cancel shows only while the wake-up is known to be waiting and still ahead.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use aiden_icons::lucide;
use aiden_ui::pal::Pal;
use aiden_ui::typo::Type;
use rune::{Cx, El, Tx};

use crate::Look;
use crate::shared_cards::{NoticeCard, ReceiptActionSpec, notice_card, receipt_line};
use aiden_ui::live_guard::live_guard_you;

/// `BOT_WAKE_UP_TOOL_NAME`.
pub const BOT_WAKE_UP_TOOL_NAME: &str = "wake_up";
/// `BOT_WAKE_UP_ENTRY_KIND`: the transcript entry the tool appends (the chat chip).
pub const BOT_WAKE_UP_ENTRY_KIND: &str = "aiden.wake-up";
/// `BOT_WAKE_UP_ROUTINE_NAME`: the routine name every wake-up carries.
pub const BOT_WAKE_UP_ROUTINE_NAME: &str = "Wake-up";
/// `BOT_WAKE_UP_LIMITS.minMinutes`.
pub const BOT_WAKE_UP_MIN_MINUTES: i64 = 1;
/// `BOT_WAKE_UP_LIMITS.maxMinutes` (24 hours).
pub const BOT_WAKE_UP_MAX_MINUTES: i64 = 24 * 60;
/// `BOT_WAKE_UP_LIMITS.maxPending`.
pub const BOT_WAKE_UP_MAX_PENDING: usize = 3;
/// `BOT_WAKE_UP_LIMITS.noteChars`.
pub const BOT_WAKE_UP_NOTE_CHARS: usize = 500;

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// A parsed TZif transition table.
#[derive(Clone, Debug, Default)]
struct TzData {
    transitions: Vec<i64>,
    type_indices: Vec<u8>,
    offsets: Vec<i32>,
}

impl TzData {
    fn offset_at(&self, unix_secs: i64) -> i32 {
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
    let len = 44usize
        .checked_add(timecnt.checked_mul(time_size)?)?
        .checked_add(timecnt)?
        .checked_add(typecnt.checked_mul(6)?)?
        .checked_add(charcnt)?
        .checked_add(leapcnt.checked_mul(leap_size)?)?
        .checked_add(isstdcnt)?
        .checked_add(isutcnt)?;
    (len <= bytes.len()).then_some(len)
}

fn parse_block(bytes: &[u8], off: usize, is_v2: bool) -> Option<TzData> {
    if bytes.get(off..off + 4)? != b"TZif" {
        return None;
    }
    let timecnt = read_u32(bytes, off + 32)?;
    let typecnt = read_u32(bytes, off + 36)?;
    if typecnt == 0 {
        return None;
    }
    let time_size = if is_v2 { 8 } else { 4 };
    let mut pos = off + 44;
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

fn parse_tzif(bytes: &[u8]) -> Option<TzData> {
    if bytes.len() < 44 || &bytes[0..4] != b"TZif" {
        return None;
    }
    let version = bytes[4];
    let v1_len = header_block_len(bytes, 0, false)?;
    if (version == b'2' || version == b'3')
        && bytes.len() >= v1_len + 44
        && let Some(parsed) = parse_block(bytes, v1_len, true)
    {
        return Some(parsed);
    }
    parse_block(bytes, 0, false)
}

fn zoneinfo_path(tz: &str) -> Option<PathBuf> {
    if tz.is_empty() || tz.starts_with('/') || tz.contains("..") || tz.contains('\\') || tz.contains('\0') {
        return None;
    }
    let roots = [
        std::path::Path::new("/usr/share/zoneinfo"),
        std::path::Path::new("/var/db/timezone/zoneinfo"),
        std::path::Path::new("/usr/share/lib/zoneinfo"),
    ];
    for root in roots {
        let candidate = root.join(tz);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn is_utc_name(zone: &str) -> bool {
    let bare = zone.strip_prefix("Etc/").unwrap_or(zone);
    ["UTC", "UCT", "GMT", "Zulu", "Universal", "Z", "GMT+0", "GMT-0"].iter().any(|name| name.eq_ignore_ascii_case(bare))
}

fn load_local_tzif() -> Option<TzData> {
    if let Some(tz) = aiden_core::EnvSnapshot::capture(["TZ"]).get("TZ").map(str::to_owned)
        && !tz.is_empty()
        && let Some(path) = zoneinfo_path(&tz)
        && let Ok(bytes) = std::fs::read(path)
    {
        return parse_tzif(&bytes);
    }
    let bytes = std::fs::read("/etc/localtime").ok()?;
    parse_tzif(&bytes)
}

fn cached_zone(zone: Option<&str>) -> Option<TzData> {
    static LOCAL: OnceLock<Option<TzData>> = OnceLock::new();
    static ZONES: OnceLock<Mutex<HashMap<String, Option<TzData>>>> = OnceLock::new();
    if let Some(zone) = zone {
        if is_utc_name(zone) {
            return None;
        }
        let zones = ZONES.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = zones.lock().ok()?;
        let entry = guard
            .entry(zone.to_owned())
            .or_insert_with(|| zoneinfo_path(zone).and_then(|p| std::fs::read(p).ok()).and_then(|b| parse_tzif(&b)));
        entry.clone()
    } else {
        LOCAL.get_or_init(load_local_tzif).clone()
    }
}

/// The UTC offset in seconds for an instant in `zone` (default: the system zone).
pub fn local_offset_secs(unix_secs: i64, zone: Option<&str>) -> i32 {
    if zone.is_some_and(is_utc_name) {
        return 0;
    }
    cached_zone(zone).map_or(0, |tz| tz.offset_at(unix_secs))
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (mp + if mp < 10 { 3 } else { -9 }) as u32;
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month as i64 - 3 } else { month as i64 + 9 };
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The local calendar date and clock of an instant.
pub fn local_parts(ms: i64, zone: Option<&str>) -> (i64, u32, u32, u32, u32) {
    let unix_secs = ms.div_euclid(1_000);
    let offset = local_offset_secs(unix_secs, zone) as i64;
    let local = unix_secs + offset;
    let days = local.div_euclid(86_400);
    let sec = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    ((year), month, day, (sec / 3_600) as u32, ((sec % 3_600) / 60) as u32)
}

/// The epoch milliseconds of a local wall-clock time in `zone` (default: the system zone).
pub fn local_wall_ms(year: i64, month: u32, day: u32, hour: u32, minute: u32, zone: Option<&str>) -> i64 {
    let local_secs = days_from_civil(year, month, day) * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60;
    let mut offset = local_offset_secs(local_secs, zone) as i64;
    offset = local_offset_secs(local_secs - offset, zone) as i64;
    (local_secs - offset) * 1_000
}

fn clock_12h(hour: u32, minute: u32) -> String {
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let h12 = match hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{h12}:{minute:02} {suffix}")
}

/// When a wake-up fires, worded to follow "Wake-up": "at 3:10 PM" today, "tomorrow at 9:00 AM"
/// the next day, and the date otherwise (`botWakeUpWhen`).
pub fn bot_wake_up_when(fire_at_ms: i64, now_ms: i64, zone: Option<&str>) -> String {
    let (fy, fm, fd, fh, fmin) = local_parts(fire_at_ms, zone);
    let (ny, nm, nd, _, _) = local_parts(now_ms, zone);
    let (ty, tm, td, _, _) = local_parts(now_ms + 86_400_000, zone);
    let clock = clock_12h(fh, fmin);
    if (fy, fm, fd) == (ny, nm, nd) {
        return format!("at {clock}");
    }
    if (fy, fm, fd) == (ty, tm, td) {
        return format!("tomorrow at {clock}");
    }
    let month = MONTHS.get(fm.saturating_sub(1) as usize).copied().unwrap_or("Jan");
    format!("on {month} {fd} at {clock}")
}

/// What `WakeUpChip` needs from the chat.
pub trait WakeUpChipHost {
    fn wake_up_fire_at_ms(&self) -> i64;
    /// Still waiting to fire; `None` while the Bot's routines load.
    fn wake_up_pending(&self) -> Option<bool>;
    fn wake_up_now_ms(&self) -> i64;
    /// The time zone the chip words the clock in; `None` is the system zone.
    fn wake_up_zone(&self) -> Option<&str> {
        None
    }
    /// Whether Cancel was pressed and is still shown (put back if the cancel fails).
    fn wake_up_cancelled(&self) -> bool {
        false
    }
    fn set_wake_up_cancelled(&mut self, cancelled: bool);
    /// Whether the person can cancel from this chat (`onCancel` passed).
    fn wake_up_has_cancel(&self) -> bool {
        false
    }
    fn wake_up_cancel(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// Data marker on the wake-up chip (`data-bot-wake-up`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakeUpChipMarker;

fn cancel<H: WakeUpChipHost>(h: &mut H, _tx: &mut Tx) {
    h.set_wake_up_cancelled(true);
    if h.wake_up_cancel().is_err() {
        h.set_wake_up_cancelled(false);
    }
}

/// The chip's element: "Wake-up at 3:10 PM · Cancel" as a receipt line.
pub fn wake_up_chip_with<H: WakeUpChipHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let now = h.wake_up_now_ms();
    let fire_at = h.wake_up_fire_at_ms();
    let due = fire_at <= now;
    let when = bot_wake_up_when(fire_at, now, h.wake_up_zone());
    let cancelled = h.wake_up_cancelled();
    let line = if cancelled { format!("Wake-up {when} (cancelled)") } else { format!("Wake-up {when}") };
    let mut actions = Vec::new();
    if h.wake_up_has_cancel() && h.wake_up_pending() == Some(true) && !due && !cancelled {
        actions.push((
            ReceiptActionSpec {
                key: "wake-up-cancel".to_owned(),
                label: "Cancel".to_owned(),
                aria_label: Some(format!("Cancel wake-up {when}")),
                disabled: false,
            },
            Some(Box::new(|s: &mut H, tx: &mut Tx| cancel(s, tx)) as Box<dyn Fn(&mut H, &mut Tx)>),
        ));
    }
    live_guard_you(
        receipt_line::<H>("wake-up-chip", Some(&lucide::ALARM_CLOCK), &line, actions, p, t).data(WakeUpChipMarker),
    )
}

/// The mounted view function for tests and hosts.
pub fn wake_up_chip<H: WakeUpChipHost + 'static>(h: &H, cx: &mut Cx<H>) -> El {
    let look = Look::fallback(cx.system_dark());
    wake_up_chip_with(h, &look.p, &look.t)
}

/// A standalone notice variant kept for surfaces that show a cancelled wake-up as a card.
pub fn wake_up_notice(title: impl Into<String>, body: impl Into<String>, p: &Pal, t: &Type) -> El {
    notice_card(
        NoticeCard::new("wake-up-notice", title, body)
            .icon(&lucide::ALARM_CLOCK, crate::shared_cards::NoticeTone::Neutral),
        p,
        t,
    )
}

/// A small text-only variant for tests that inspect the plain text of a chip.
pub fn wake_up_chip_text(fire_at_ms: i64, now_ms: i64, cancelled: bool, zone: Option<&str>) -> String {
    let when = bot_wake_up_when(fire_at_ms, now_ms, zone);
    if cancelled { format!("Wake-up {when} (cancelled)") } else { format!("Wake-up {when}") }
}
