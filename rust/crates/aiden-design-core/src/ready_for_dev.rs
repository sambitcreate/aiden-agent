//! Ready for Dev frame status (`renderer/shared/design-canvas/ready-for-dev.ts`).

use aiden_core::utf16_len;
use aiden_json::Value;
use serde::{Deserialize, Serialize};

use crate::schema::{DesignAuthor, DesignColorScheme, DesignFrame, DesignFrameKind};
use crate::unicode_prefix::slice_utf16_floor;

/// Limits for `readyForDev` fields.
pub struct DesignReadyForDevLimits;

impl DesignReadyForDevLimits {
    /// Maximum UTF-16 length of `markedAt`.
    pub const MARKED_AT_CHARS: usize = 64;
    /// Maximum UTF-16 length of `fingerprint`.
    pub const FINGERPRINT_CHARS: usize = 512;
}

/// Approval stamp for engineering handoff on an app, component card, or file frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignReadyForDev {
    /// ISO-8601 timestamp when the frame was marked ready for dev.
    pub marked_at: String,
    /// Who marked the frame ready for dev.
    pub marked_by: DesignAuthor,
    /// Deterministic fingerprint of the frame's approved route/file, viewport/width, look, and tweaks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

/// Reasons a Ready for Dev frame has become stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReadyForDevStaleReason {
    /// Frame configuration (route, viewport, look, tweaks, etc.) changed since approval.
    ConfigChanged,
    /// Underlying page or app code was saved after approval.
    CodeSaved,
    /// One or more unresolved comments exist on the frame.
    OpenComments,
}

/// Evaluated Ready for Dev state for a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadyForDevStatus {
    /// Frame is not marked Ready for Dev (or cannot be marked).
    None,
    /// Frame is marked Ready for Dev and clean.
    Ready {
        /// Approval timestamp.
        marked_at: String,
        /// Who approved it.
        marked_by: DesignAuthor,
    },
    /// Frame was marked Ready for Dev but is now stale.
    Stale {
        /// Approval timestamp.
        marked_at: String,
        /// Who approved it.
        marked_by: DesignAuthor,
        /// Reasons the approval is stale.
        reasons: Vec<ReadyForDevStaleReason>,
    },
}

/// Context inputs for evaluating `ready_for_dev_status`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReadyForDevContext {
    /// Wall-clock epoch ms when the frame's live page or file last changed.
    pub last_saved_at_ms: Option<f64>,
    /// Number of unresolved (open or sent) comments anchored to this frame.
    pub open_comments: usize,
}

/// Frame kinds that can carry a Ready for Dev approval state.
pub fn can_mark_ready_for_dev(kind: DesignFrameKind) -> bool {
    matches!(kind, DesignFrameKind::App | DesignFrameKind::Component | DesignFrameKind::File)
}

const FNV1A_128_OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
const FNV1A_128_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

fn fnv1a_128_hex(input: &str) -> String {
    let mut hash = FNV1A_128_OFFSET;
    for &byte in input.as_bytes() {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(FNV1A_128_PRIME);
    }
    format!("{hash:032x}")
}

/// Deterministic fixed-length fingerprint of the frame properties that affect its rendered output.
pub fn ready_for_dev_fingerprint(frame: &DesignFrame) -> String {
    let payload = match frame.kind {
        DesignFrameKind::App => {
            let vp = match &frame.viewport {
                Some(vp) => Value::Array(vec![Value::Number(vp.width as f64), Value::Number(vp.height as f64)]),
                None => Value::Null,
            };
            let scheme = match frame.color_scheme {
                Some(DesignColorScheme::Dark) => "dark",
                _ => "light",
            };
            Value::Array(vec![
                Value::String("app".into()),
                Value::String(frame.app_root.as_deref().unwrap_or(".").into()),
                Value::String(frame.route.as_deref().unwrap_or("/").into()),
                vp,
                Value::String(scheme.into()),
            ])
        }
        DesignFrameKind::Component => {
            let vp = match &frame.viewport {
                Some(vp) => Value::Array(vec![Value::Number(vp.width as f64), Value::Number(vp.height as f64)]),
                None => Value::Null,
            };
            let scheme = match frame.color_scheme {
                Some(DesignColorScheme::Dark) => "dark",
                _ => "light",
            };
            Value::Array(vec![
                Value::String("component".into()),
                Value::String(frame.app_root.as_deref().unwrap_or(".").into()),
                Value::String(frame.component_file.as_deref().unwrap_or("").into()),
                Value::String(frame.export_name.as_deref().unwrap_or("").into()),
                vp,
                Value::String(scheme.into()),
            ])
        }
        _ => {
            let mut entries: Vec<(&str, &str)> = frame
                .tweaks
                .as_ref()
                .map(|m| m.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect())
                .unwrap_or_default();
            entries.sort_by_key(|(a, _)| *a);
            let tweaks_val = Value::Array(
                entries
                    .into_iter()
                    .map(|(k, v)| Value::Array(vec![Value::String(k.into()), Value::String(v.into())]))
                    .collect(),
            );
            let dw = match frame.design_width {
                Some(w) => Value::Number(w as f64),
                None => Value::Null,
            };
            let dark = if frame.dark == Some(true) { "dark" } else { "light" };
            Value::Array(vec![
                Value::String("file".into()),
                Value::String(frame.path.as_deref().unwrap_or("").into()),
                dw,
                Value::String(dark.into()),
                tweaks_val,
            ])
        }
    };
    let serialized = aiden_json::to_string(&payload);
    format!("v1:{}", fnv1a_128_hex(&serialized))
}

fn has_control_char(value: &str) -> bool {
    value.chars().any(|c| (c as u32) < 0x20)
}

/// Civil date (year, month 1..=12, day 1..=31) to days since 1970-01-01 (Howard Hinnant algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Parse an ISO-8601 date/time string into Unix epoch milliseconds.
///
/// Supported forms:
/// - `YYYY`, `YYYY-MM`, `YYYY-MM-DD`, or `±YYYYYY-MM-DD` (expanded 6-digit year).
/// - Optional time separated by `T`, `t`, or space: `HH:MM`, `HH:MM:SS`, `HH:MM:SS.sss...`
///   (including `24:00:00(.000)`).
/// - Optional timezone suffix: `Z`/`z`, `±HH:MM`, or `±HHMM`.
/// - Days `1..=31` roll over across shorter months (e.g. `2026-02-31T00:00:00Z` -> `2026-03-03T00:00:00Z`),
///   matching V8 `Date.parse`.
///
/// Intentional differences from V8 `Date.parse`:
/// - Date-time strings without an explicit timezone suffix are parsed as UTC rather than host local time
///   so results stay deterministic and timezone-independent (all callers stamp UTC ISO strings with `Z`).
/// - Non-ISO legacy `Date.parse` formats (such as `"Jan 1 2026"`) return `None`.
pub fn parse_iso_timestamp_ms(s: &str) -> Option<f64> {
    let s = aiden_shared::js::trim(s);
    if s.len() < 4 {
        return None;
    }
    let bytes = s.as_bytes();
    // Require YYYY-MM-DD (or YYYY-MM or YYYY)
    let mut pos = 0;
    let sign = if bytes[0] == b'+' || bytes[0] == b'-' {
        pos = 1;
        if bytes[0] == b'-' { -1i64 } else { 1i64 }
    } else {
        1i64
    };
    let year_digits = if sign == -1 || bytes[0] == b'+' { 6 } else { 4 };
    if pos + year_digits > bytes.len() || !bytes[pos..pos + year_digits].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let year: i64 = sign * s[pos..pos + year_digits].parse::<i64>().ok()?;
    pos += year_digits;

    let mut month: u32 = 1;
    let mut day: u32 = 1;
    if pos < bytes.len() && bytes[pos] == b'-' {
        pos += 1;
        if pos + 2 > bytes.len() || !bytes[pos..pos + 2].iter().all(u8::is_ascii_digit) {
            return None;
        }
        month = s[pos..pos + 2].parse::<u32>().ok()?;
        pos += 2;
        if !(1..=12).contains(&month) {
            return None;
        }
        if pos < bytes.len() && bytes[pos] == b'-' {
            pos += 1;
            if pos + 2 > bytes.len() || !bytes[pos..pos + 2].iter().all(u8::is_ascii_digit) {
                return None;
            }
            day = s[pos..pos + 2].parse::<u32>().ok()?;
            pos += 2;
            if !(1..=31).contains(&day) {
                return None;
            }
        }
    }

    let mut hour: u32 = 0;
    let mut minute: u32 = 0;
    let mut second: u32 = 0;
    let mut millis: u32 = 0;
    let mut tz_offset_mins: i64 = 0;

    if pos < bytes.len() {
        if bytes[pos] != b'T' && bytes[pos] != b't' && bytes[pos] != b' ' {
            return None;
        }
        pos += 1;
        if pos + 5 > bytes.len()
            || !bytes[pos..pos + 2].iter().all(u8::is_ascii_digit)
            || bytes[pos + 2] != b':'
            || !bytes[pos + 3..pos + 5].iter().all(u8::is_ascii_digit)
        {
            return None;
        }
        hour = s[pos..pos + 2].parse::<u32>().ok()?;
        minute = s[pos + 3..pos + 5].parse::<u32>().ok()?;
        pos += 5;
        if hour > 24 || minute > 59 || (hour == 24 && minute > 0) {
            return None;
        }
        if pos < bytes.len() && bytes[pos] == b':' {
            pos += 1;
            if pos + 2 > bytes.len() || !bytes[pos..pos + 2].iter().all(u8::is_ascii_digit) {
                return None;
            }
            second = s[pos..pos + 2].parse::<u32>().ok()?;
            pos += 2;
            if second > 59 || (hour == 24 && second > 0) {
                return None;
            }
            if pos < bytes.len() && bytes[pos] == b'.' {
                pos += 1;
                let frac_start = pos;
                while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                    pos += 1;
                }
                if pos == frac_start {
                    return None;
                }
                let frac = &s[frac_start..pos];
                let mut ms_str = String::with_capacity(3);
                for ch in frac.chars().take(3) {
                    ms_str.push(ch);
                }
                while ms_str.len() < 3 {
                    ms_str.push('0');
                }
                millis = ms_str.parse::<u32>().ok()?;
                if hour == 24 && millis > 0 {
                    return None;
                }
            }
        }
        if pos < bytes.len() {
            match bytes[pos] {
                b'Z' | b'z' => {
                    pos += 1;
                }
                b'+' | b'-' => {
                    let tz_sign = if bytes[pos] == b'-' { -1i64 } else { 1i64 };
                    pos += 1;
                    if pos + 2 > bytes.len() || !bytes[pos..pos + 2].iter().all(u8::is_ascii_digit) {
                        return None;
                    }
                    let tz_h = s[pos..pos + 2].parse::<i64>().ok()?;
                    pos += 2;
                    if pos < bytes.len() && bytes[pos] == b':' {
                        pos += 1;
                    }
                    if pos + 2 > bytes.len() || !bytes[pos..pos + 2].iter().all(u8::is_ascii_digit) {
                        return None;
                    }
                    let tz_m = s[pos..pos + 2].parse::<i64>().ok()?;
                    if tz_h > 23 || tz_m > 59 {
                        return None;
                    }
                    tz_offset_mins = tz_sign * (tz_h * 60 + tz_m);
                    pos += 2;
                }
                _ => return None,
            }
        }
    }
    if pos != bytes.len() {
        return None;
    }

    let days = days_from_civil(year, month, 1) + i64::from(day - 1);
    let secs =
        days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second) - tz_offset_mins * 60;
    let total_ms = secs * 1000 + i64::from(millis);
    Some(total_ms as f64)
}

/// Parses and validates a persisted `readyForDev` payload; drops only a malformed fingerprint
/// while keeping valid timestamps/attribution.
pub fn parse_ready_for_dev(value: Option<&Value>) -> Option<DesignReadyForDev> {
    let obj = value?.as_object()?;
    let marked_at = obj.get("markedAt").and_then(Value::as_str)?;
    let marked_len = utf16_len(marked_at);
    if marked_len == 0
        || marked_len > DesignReadyForDevLimits::MARKED_AT_CHARS
        || parse_iso_timestamp_ms(marked_at).is_none()
    {
        return None;
    }
    let marked_by = match obj.get("markedBy").and_then(Value::as_str)? {
        "person" => DesignAuthor::Person,
        "aiden" => DesignAuthor::Aiden,
        _ => return None,
    };
    let fingerprint = obj
        .get("fingerprint")
        .and_then(Value::as_str)
        .filter(|fp| !fp.is_empty() && !has_control_char(fp))
        .map(|fp| slice_utf16_floor(fp, DesignReadyForDevLimits::FINGERPRINT_CHARS).to_owned());
    Some(DesignReadyForDev { marked_at: marked_at.to_owned(), marked_by, fingerprint })
}

/// Creates a fresh `DesignReadyForDev` stamp for `frame` at `marked_at_iso`.
pub fn create_ready_for_dev(
    frame: &DesignFrame,
    marked_by: DesignAuthor,
    marked_at_iso: impl Into<String>,
) -> DesignReadyForDev {
    DesignReadyForDev {
        marked_at: marked_at_iso.into(),
        marked_by,
        fingerprint: Some(ready_for_dev_fingerprint(frame)),
    }
}

/// Evaluates whether a frame is unmarked, cleanly ready for dev, or stale.
pub fn ready_for_dev_status(frame: &DesignFrame, context: ReadyForDevContext) -> ReadyForDevStatus {
    let Some(ready) = frame.ready_for_dev.as_ref() else {
        return ReadyForDevStatus::None;
    };
    if !can_mark_ready_for_dev(frame.kind) {
        return ReadyForDevStatus::None;
    }
    let mut reasons = Vec::new();
    if let Some(ref fp) = ready.fingerprint
        && fp != &ready_for_dev_fingerprint(frame)
    {
        reasons.push(ReadyForDevStaleReason::ConfigChanged);
    }
    let marked_at_ms = parse_iso_timestamp_ms(&ready.marked_at);
    if let (Some(last_saved), Some(marked_ms)) = (context.last_saved_at_ms, marked_at_ms)
        && last_saved.is_finite()
        && marked_ms.is_finite()
        && last_saved > marked_ms
    {
        reasons.push(ReadyForDevStaleReason::CodeSaved);
    }
    if context.open_comments > 0 {
        reasons.push(ReadyForDevStaleReason::OpenComments);
    }
    if reasons.is_empty() {
        ReadyForDevStatus::Ready { marked_at: ready.marked_at.clone(), marked_by: ready.marked_by }
    } else {
        ReadyForDevStatus::Stale { marked_at: ready.marked_at.clone(), marked_by: ready.marked_by, reasons }
    }
}

/// Returns the latest finite positive epoch ms among optional per-frame and per-app save timestamps.
pub fn latest_save_epoch_ms(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    let valid_a = a.filter(|v| v.is_finite() && *v > 0.0);
    let valid_b = b.filter(|v| v.is_finite() && *v > 0.0);
    match (valid_a, valid_b) {
        (None, b) => b,
        (a, None) => a,
        (Some(a), Some(b)) => Some(a.max(b)),
    }
}

/// Human-readable explanation of why a Ready for Dev frame needs re-review.
pub fn ready_for_dev_stale_summary(reasons: &[ReadyForDevStaleReason], open_comments: usize) -> String {
    let mut parts = Vec::new();
    if reasons.contains(&ReadyForDevStaleReason::CodeSaved) {
        parts.push("code updated since approval".to_owned());
    }
    if reasons.contains(&ReadyForDevStaleReason::ConfigChanged) {
        parts.push("frame settings changed".to_owned());
    }
    if reasons.contains(&ReadyForDevStaleReason::OpenComments) {
        if open_comments > 0 {
            let noun = if open_comments == 1 { "comment" } else { "comments" };
            parts.push(format!("{open_comments} unresolved {noun}"));
        } else {
            parts.push("unresolved comments".to_owned());
        }
    }
    parts.join(", ")
}
