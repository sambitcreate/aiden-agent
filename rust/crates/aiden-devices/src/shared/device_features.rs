//! Fail-closed device power features (erase, clipboard, screen recording, screenshot files).
//! Port of `renderer/shared/device-features.ts`.

use std::sync::LazyLock;

use icu_normalizer::ComposingNormalizer;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::devices::{DEVICE_HOST_ID_PATTERN, DEVICE_ID_PATTERN, DevicePlatform};

/// Text larger than this is refused by Paste to device and Copy from device.
pub const DEVICE_CLIPBOARD_MAX_BYTES: usize = 64 * 1024;
/// An iOS screen recording stops by itself after this long.
pub const DEVICE_RECORDING_MAX_MS: u64 = 10 * 60_000;
/// Android's `screenrecord` caps one segment at 180 s.
pub const ANDROID_RECORDING_MAX_MS: u64 = 3 * 60_000;

const CHAT_ID_MAX_LENGTH: usize = 256;
const ANDROID_CLIPBOARD_COPY_REASON: &str = "Android Emulators do not let adb read their clipboard.";

static RECORDING_ID_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{8,64}$").unwrap_or_else(|_| unreachable!("static regex")));

static NON_SAFE_FILENAME_CHARS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}._ -]+").unwrap_or_else(|_| unreachable!("static regex")));

static WHITESPACE_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").unwrap_or_else(|_| unreachable!("static regex")));

static LEADING_DOT_DASH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[.-]+").unwrap_or_else(|_| unreachable!("static regex")));

/// How long a recording on this platform may run before it stops by itself.
pub fn device_recording_max_ms(platform: DevicePlatform) -> u64 {
    match platform {
        DevicePlatform::Android => ANDROID_RECORDING_MAX_MS,
        DevicePlatform::Ios => DEVICE_RECORDING_MAX_MS,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DeviceFeatureAvailability {
    Available { available: bool },
    Unavailable { available: bool, reason: String },
}

impl DeviceFeatureAvailability {
    pub fn available() -> Self {
        Self::Available { available: true }
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self::Unavailable { available: false, reason: reason.into() }
    }

    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available { available: true })
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Unavailable { reason, .. } => Some(reason.as_str()),
            Self::Available { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceFeatureCapabilities {
    pub ax_overlay: bool,
    pub event_log: bool,
    pub multi_touch: bool,
    pub erase: bool,
    pub clipboard_paste: bool,
    pub clipboard_copy: DeviceFeatureAvailability,
    pub recording: bool,
    pub recording_max_ms: u64,
    pub screenshot_save: bool,
}

pub fn device_feature_capabilities(platform: DevicePlatform, local: bool) -> DeviceFeatureCapabilities {
    DeviceFeatureCapabilities {
        ax_overlay: true,
        event_log: true,
        multi_touch: true,
        erase: local,
        clipboard_paste: local,
        clipboard_copy: match platform {
            DevicePlatform::Android => DeviceFeatureAvailability::unavailable(ANDROID_CLIPBOARD_COPY_REASON),
            DevicePlatform::Ios => DeviceFeatureAvailability::available(),
        },
        recording: local,
        recording_max_ms: device_recording_max_ms(platform),
        screenshot_save: true,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceFeatureTarget {
    pub platform: DevicePlatform,
    pub host_id: String,
    pub device_id: String,
}

pub fn parse_device_feature_target(value: &Value) -> Option<DeviceFeatureTarget> {
    let obj = value.as_object()?;
    let platform = DevicePlatform::parse(obj.get("platform")?.as_str()?)?;
    let host_id = obj.get("hostId")?.as_str()?;
    let device_id = obj.get("deviceId")?.as_str()?;
    if !DEVICE_HOST_ID_PATTERN.is_match(host_id) || !DEVICE_ID_PATTERN.is_match(device_id) {
        return None;
    }
    Some(DeviceFeatureTarget { platform, host_id: host_id.to_string(), device_id: device_id.to_string() })
}

pub fn is_device_recording_id(value: &str) -> bool {
    RECORDING_ID_PATTERN.is_match(value)
}

pub fn is_device_chat_id(value: &str) -> bool {
    !value.is_empty() && value.chars().count() <= CHAT_ID_MAX_LENGTH
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceClipboardCheck {
    Ok { text: String, bytes: usize },
    Err { reason: String },
}

impl DeviceClipboardCheck {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok { .. })
    }
}

/// Only non-empty text up to `DEVICE_CLIPBOARD_MAX_BYTES` of UTF-8 crosses to or from a device.
pub fn check_device_clipboard_text(value: &Value) -> DeviceClipboardCheck {
    let Some(s) = value.as_str() else {
        return DeviceClipboardCheck::Err { reason: "Only text can be pasted to the device.".to_string() };
    };
    check_device_clipboard_str(s)
}

pub fn check_device_clipboard_str(s: &str) -> DeviceClipboardCheck {
    if s.is_empty() {
        return DeviceClipboardCheck::Err { reason: "The clipboard has no text.".to_string() };
    }
    let bytes = s.len();
    if bytes > DEVICE_CLIPBOARD_MAX_BYTES {
        return DeviceClipboardCheck::Err {
            reason: format!("The clipboard text is larger than {} KB.", DEVICE_CLIPBOARD_MAX_BYTES / 1024),
        };
    }
    DeviceClipboardCheck::Ok { text: s.to_string(), bytes }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceRecordingStatus {
    Recording,
    Stopping,
    Ready,
    Failed,
}

impl DeviceRecordingStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "recording" => Some(Self::Recording),
            "stopping" => Some(Self::Stopping),
            "ready" => Some(Self::Ready),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceRecordingStopReason {
    User,
    MaxDuration,
    Exited,
}

impl DeviceRecordingStopReason {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "user" => Some(Self::User),
            "max-duration" => Some(Self::MaxDuration),
            "exited" => Some(Self::Exited),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRecordingInfo {
    pub id: String,
    pub chat_id: String,
    pub platform: DevicePlatform,
    pub host_id: String,
    pub device_id: String,
    pub status: DeviceRecordingStatus,
    pub started_at: i64,
    pub ends_by: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<DeviceRecordingStopReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn finite_i64(value: &Value) -> Option<i64> {
    let f = value.as_f64()?;
    if f.is_finite() { Some(f as i64) } else { None }
}

pub fn parse_device_recording_info(value: &Value) -> Option<DeviceRecordingInfo> {
    let obj = value.as_object()?;
    let target = parse_device_feature_target(value)?;
    let id = obj.get("id")?.as_str()?;
    let chat_id = obj.get("chatId")?.as_str()?;
    if !is_device_recording_id(id) || !is_device_chat_id(chat_id) {
        return None;
    }
    let status = DeviceRecordingStatus::parse(obj.get("status")?.as_str()?)?;
    let started_at = finite_i64(obj.get("startedAt")?)?;
    let ends_by = finite_i64(obj.get("endsBy")?)?;
    let stopped_at = match obj.get("stoppedAt") {
        None => None,
        Some(v) => Some(finite_i64(v)?),
    };
    let reason = match obj.get("reason") {
        None => None,
        Some(v) => Some(DeviceRecordingStopReason::parse(v.as_str()?)?),
    };
    let error = match obj.get("error") {
        None => None,
        Some(v) => Some(v.as_str()?.to_string()),
    };
    Some(DeviceRecordingInfo {
        id: id.to_string(),
        chat_id: chat_id.to_string(),
        platform: target.platform,
        host_id: target.host_id,
        device_id: target.device_id,
        status,
        started_at,
        ends_by,
        stopped_at,
        reason,
        error,
    })
}

pub fn parse_device_recording_list(value: &Value) -> Option<Vec<DeviceRecordingInfo>> {
    let arr = value.as_array()?;
    if arr.len() > 64 {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(parse_device_recording_info(item)?);
    }
    Some(out)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum DeviceSaveResult {
    Saved { path: String },
    Cancelled,
}

pub fn parse_device_save_result(value: &Value) -> Option<DeviceSaveResult> {
    let obj = value.as_object()?;
    match obj.get("status")?.as_str()? {
        "cancelled" => Some(DeviceSaveResult::Cancelled),
        "saved" => {
            let path = obj.get("path")?.as_str()?;
            if path.starts_with('/') { Some(DeviceSaveResult::Saved { path: path.to_string() }) } else { None }
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTimestamp {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl LocalTimestamp {
    /// The wall-clock parts of `epoch_ms` in the zone `utc_offset_ms` ahead of UTC.
    pub fn from_epoch_ms(epoch_ms: i64, utc_offset_ms: i64) -> Self {
        let seconds = (epoch_ms + utc_offset_ms).div_euclid(1000);
        let (days, in_day) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
        // Days to a Gregorian date, counting years from March (Howard Hinnant's `civil_from_days`).
        let shifted = days + 719_468;
        let day_of_era = shifted.rem_euclid(146_097);
        let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_from_march = (5 * day_of_year + 2) / 153;
        let month = if month_from_march < 10 { month_from_march + 3 } else { month_from_march - 9 };
        let year = year_of_era + shifted.div_euclid(146_097) * 400 + i64::from(month <= 2);
        Self {
            year: year as i32,
            month: month as u8,
            day: (day_of_year - (153 * month_from_march + 2) / 5 + 1) as u8,
            hour: (in_day / 3_600) as u8,
            minute: (in_day / 60 % 60) as u8,
            second: (in_day % 60) as u8,
        }
    }
}

/// `Name-2026-10-08-142530.ext`: the device name kept readable and safe for every file system.
pub fn device_capture_file_name(device_name: &str, at: LocalTimestamp, extension: &str) -> String {
    let normalizer = ComposingNormalizer::new_nfkc();
    let normalized = normalizer.normalize(device_name);
    let replaced = NON_SAFE_FILENAME_CHARS.replace_all(&normalized, " ");
    let trimmed = replaced.trim();
    let dashed = WHITESPACE_RUN.replace_all(trimmed, "-");
    let stripped = LEADING_DOT_DASH.replace(&dashed, "");
    let truncated: String = stripped.chars().take(80).collect();
    let name = if truncated.is_empty() { "Simulator".to_string() } else { truncated };
    format!(
        "{name}-{:04}-{:02}-{:02}-{:02}{:02}{:02}.{extension}",
        at.year, at.month, at.day, at.hour, at.minute, at.second
    )
}
