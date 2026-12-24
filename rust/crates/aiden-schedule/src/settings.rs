//! Sparse settings patch builder for Settings → Scheduled tasks.
//!
//! 1:1 port of `main/services/scheduled-settings-core.ts`.

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::types::{ScheduledTaskMode, ScheduledTaskPermission, ScheduledTaskQuietHours};

/// Maximum integer accepted for `dailyNotificationLimit` (`0` = unlimited).
pub const SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX: u32 = 50;

fn hh_mm_24h(value: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "compile-time constant regex")]
        Regex::new(r"^(?:[01]\d|2[0-3]):[0-5]\d$").expect("valid HH:MM regex")
    });
    re.is_match(value)
}

/// Strictly parse `quietHours`: `{ enabled: boolean, start: "HH:MM", end: "HH:MM" }`.
pub fn parse_scheduled_quiet_hours(value: &Value) -> Result<ScheduledTaskQuietHours, String> {
    let Some(record) = value.as_object() else {
        return Err(
            "Invalid \"quietHours\": expected { enabled: boolean, start: \"HH:MM\", end: \"HH:MM\" }.".to_owned()
        );
    };
    if record.len() != 3 || !record.keys().all(|k| matches!(k.as_str(), "enabled" | "start" | "end")) {
        return Err(
            "Invalid \"quietHours\": expected { enabled: boolean, start: \"HH:MM\", end: \"HH:MM\" } in 24-hour format."
                .to_owned(),
        );
    }
    let Some(enabled) = record.get("enabled").and_then(Value::as_bool) else {
        return Err(
            "Invalid \"quietHours\": expected { enabled: boolean, start: \"HH:MM\", end: \"HH:MM\" } in 24-hour format."
                .to_owned(),
        );
    };
    let Some(start) = record.get("start").and_then(Value::as_str).filter(|s| hh_mm_24h(s)) else {
        return Err(
            "Invalid \"quietHours\": expected { enabled: boolean, start: \"HH:MM\", end: \"HH:MM\" } in 24-hour format."
                .to_owned(),
        );
    };
    let Some(end) = record.get("end").and_then(Value::as_str).filter(|s| hh_mm_24h(s)) else {
        return Err(
            "Invalid \"quietHours\": expected { enabled: boolean, start: \"HH:MM\", end: \"HH:MM\" } in 24-hour format."
                .to_owned(),
        );
    };
    Ok(ScheduledTaskQuietHours { enabled, start: start.to_owned(), end: end.to_owned() })
}

/// Strictly parse `dailyNotificationLimit` (integer `0..=50`; `0` = unlimited).
pub fn parse_scheduled_daily_notification_limit(value: &Value) -> Result<u32, String> {
    let err = || {
        format!(
            "Invalid \"dailyNotificationLimit\": expected an integer between 0 and {SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX}."
        )
    };
    let Some(num) = value.as_u64() else {
        return Err(err());
    };
    let Ok(limit) = u32::try_from(num) else {
        return Err(err());
    };
    if limit > SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX {
        return Err(err());
    }
    Ok(limit)
}

/// Sparse patch to apply to `AppSettings` for scheduled-task preferences.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledSettingsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_tasks_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_default_mode: Option<ScheduledTaskMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_default_permission: Option<ScheduledTaskPermission>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_default_mcp_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_default_notify: Option<bool>,
    /// `Some(Some(false))` = explicitly off; `Some(None)` = cleared (default on); `None` = untouched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_check_backs: Option<Option<bool>>,
    /// `Some(Some(false))` = explicitly off; `Some(None)` = cleared (default on); `None` = untouched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_awake_while_working: Option<Option<bool>>,
    /// `Some(Some(true))` = explicitly on (AC-only); `Some(None)` = cleared (default off); `None` = untouched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_awake_for_bot_routines: Option<Option<bool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_default_timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_quiet_hours: Option<ScheduledTaskQuietHours>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_daily_notification_limit: Option<u32>,
}

/// Parse an untrusted settings patch map into a validated sparse [`ScheduledSettingsPatch`].
pub fn scheduled_settings_patch<F>(
    input: &Map<String, Value>,
    validate_timezone: F,
) -> Result<ScheduledSettingsPatch, String>
where
    F: Fn(&str) -> Result<String, String>,
{
    let mut patch = ScheduledSettingsPatch::default();
    if let Some(enabled) = input.get("enabled").and_then(Value::as_bool) {
        patch.scheduled_tasks_enabled = Some(enabled);
    }
    if let Some(mode) = input.get("defaultMode").and_then(Value::as_str).and_then(ScheduledTaskMode::parse) {
        patch.scheduled_default_mode = Some(mode);
    }
    if let Some(perm) = input.get("defaultPermission").and_then(Value::as_str).and_then(ScheduledTaskPermission::parse)
    {
        patch.scheduled_default_permission = Some(perm);
    }
    if let Some(mcp) = input.get("defaultMcpEnabled").and_then(Value::as_bool) {
        patch.scheduled_default_mcp_enabled = Some(mcp);
    }
    if let Some(notify) = input.get("defaultNotify").and_then(Value::as_bool) {
        patch.scheduled_default_notify = Some(notify);
    }
    if let Some(check_backs) = input.get("chatCheckBacks").and_then(Value::as_bool) {
        patch.chat_check_backs = Some(if check_backs { None } else { Some(false) });
    }
    if let Some(keep_awake) = input.get("keepAwakeWhileWorking").and_then(Value::as_bool) {
        patch.keep_awake_while_working = Some(if keep_awake { None } else { Some(false) });
    }
    if let Some(for_routines) = input.get("keepAwakeForBotRoutines").and_then(Value::as_bool) {
        patch.keep_awake_for_bot_routines = Some(if for_routines { Some(true) } else { None });
    }
    if let Some(raw_tz) = input.get("defaultTimezone") {
        let Some(tz_str) = raw_tz.as_str().filter(|s| !s.trim().is_empty()) else {
            return Err("Expected a non-empty string for \"defaultTimezone\".".to_owned());
        };
        patch.scheduled_default_timezone = Some(validate_timezone(tz_str)?);
    }
    if let Some(raw_quiet) = input.get("quietHours") {
        patch.scheduled_quiet_hours = Some(parse_scheduled_quiet_hours(raw_quiet)?);
    }
    if let Some(raw_limit) = input.get("dailyNotificationLimit") {
        patch.scheduled_daily_notification_limit = Some(parse_scheduled_daily_notification_limit(raw_limit)?);
    }
    Ok(patch)
}
