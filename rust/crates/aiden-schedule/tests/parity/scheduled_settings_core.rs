//! port-of: main/services/scheduled-settings-core.test.ts

use aiden_schedule::{ScheduledSettingsPatch, scheduled_settings_patch};
use serde_json::json;

fn id_tz(tz: &str) -> Result<String, String> {
    Ok(tz.to_owned())
}

/// ts: an unrelated scheduler edit produces a sparse settings patch
#[test]
fn unrelated_scheduler_edit_produces_sparse_patch() {
    let input = json!({ "enabled": true }).as_object().unwrap().clone();
    assert_eq!(
        scheduled_settings_patch(&input, id_tz).unwrap(),
        ScheduledSettingsPatch { scheduled_tasks_enabled: Some(true), ..Default::default() }
    );
}

/// ts: unknown future scheduler enum values are never projected back as undefined
#[test]
fn unknown_future_enum_values_ignored() {
    let input = json!({
        "enabled": false,
        "defaultMode": "future-mode",
        "defaultPermission": "future-permission"
    })
    .as_object()
    .unwrap()
    .clone();
    assert_eq!(
        scheduled_settings_patch(&input, id_tz).unwrap(),
        ScheduledSettingsPatch { scheduled_tasks_enabled: Some(false), ..Default::default() }
    );
}

/// ts: default MCP access is accepted only as an explicit boolean
#[test]
fn default_mcp_access_explicit_boolean_only() {
    let input = json!({ "defaultMcpEnabled": true, "defaultNotify": false }).as_object().unwrap().clone();
    assert_eq!(
        scheduled_settings_patch(&input, id_tz).unwrap(),
        ScheduledSettingsPatch {
            scheduled_default_mcp_enabled: Some(true),
            scheduled_default_notify: Some(false),
            ..Default::default()
        }
    );
    let bad = json!({ "defaultMcpEnabled": "true" }).as_object().unwrap().clone();
    assert_eq!(scheduled_settings_patch(&bad, id_tz).unwrap(), ScheduledSettingsPatch::default());
}

/// ts: the check-back switch is accepted only as an explicit boolean
#[test]
fn check_back_switch_explicit_boolean_only() {
    let off = json!({ "chatCheckBacks": false }).as_object().unwrap().clone();
    assert_eq!(
        scheduled_settings_patch(&off, id_tz).unwrap(),
        ScheduledSettingsPatch { chat_check_backs: Some(Some(false)), ..Default::default() }
    );
    let bad = json!({ "chatCheckBacks": "off" }).as_object().unwrap().clone();
    assert_eq!(scheduled_settings_patch(&bad, id_tz).unwrap(), ScheduledSettingsPatch::default());
}
