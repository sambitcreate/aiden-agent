//! Sparse settings patch builder for Settings → Scheduled tasks.
//!
//! 1:1 port of `main/services/scheduled-settings-core.ts`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::types::{ScheduledTaskMode, ScheduledTaskPermission};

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_default_timezone: Option<String>,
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
    if let Some(raw_tz) = input.get("defaultTimezone") {
        let Some(tz_str) = raw_tz.as_str().filter(|s| !s.trim().is_empty()) else {
            return Err("Expected a non-empty string for \"defaultTimezone\".".to_owned());
        };
        patch.scheduled_default_timezone = Some(validate_timezone(tz_str)?);
    }
    Ok(patch)
}
