//! Behavioral tests for the workspace-only MCP refusal on `mcp_event` (B-18 M1), quiet hours, daily
//! notification cap, deferral queue (max 50), and morning digest timer (B-21, PR #1084).
//!
//! port-of: main/services/schedule-notification-gate.test.ts

use std::sync::Arc;

use aiden_schedule::application::{
    AppMcpServer, AppWorkspaceInfo, LifecycleSaveOptions, ScheduledTaskAppDeps, ScheduledTaskApplicationService,
};
use aiden_schedule::mcp_push::RESOURCE_UPDATED_NOTIFICATION;
use aiden_schedule::notification_gate::{
    DEFAULT_SCHEDULED_DAILY_NOTIFICATION_LIMIT, DIGEST_TIMER_SLICE_MS, MAX_DEFERRED_SCHEDULED_NOTIFICATIONS,
    NotificationGateAction, NotificationGatePolicy, SCHEDULED_DIGEST_TITLE, ScheduledNotificationDecision,
    ScheduledNotificationGate, decide_scheduled_notification, format_scheduled_digest_body, in_quiet_hours,
    quiet_hours_end_ms,
};
use aiden_schedule::settings::{
    SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX, parse_scheduled_daily_notification_limit, parse_scheduled_quiet_hours,
    scheduled_settings_patch,
};
use aiden_schedule::trigger::ScheduledTaskTrigger;
use aiden_schedule::types::{
    ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission, ScheduledTaskQuietHours,
    ScheduledTaskSettings,
};
use async_trait::async_trait;
use serde_json::{Value, json};

// 2026-05-28T00:00:00Z
const DAY_START_UTC: i64 = 1_779_926_400_000;
const HOUR_MS: i64 = 3_600_000;

// ── B-18 M1 isolation: `mcp_event` trigger must refuse workspace-only MCP server ────────────

struct WorkspaceIsolationAppDeps;
#[async_trait]
impl ScheduledTaskAppDeps for WorkspaceIsolationAppDeps {
    async fn list_tasks(&self) -> Result<Vec<ScheduledTask>, String> {
        Ok(Vec::new())
    }
    async fn get_task(&self, _id: &str) -> Result<Option<ScheduledTask>, String> {
        Ok(None)
    }
    async fn list_runs(&self, _id: &str) -> Result<Vec<aiden_schedule::ScheduledRun>, String> {
        Ok(Vec::new())
    }
    async fn clear_origin_chat(&self, _id: &str, _expected: Option<i64>) -> Result<Option<ScheduledTask>, String> {
        Ok(None)
    }
    async fn save_task(&self, input: ScheduledTaskInput, _expected: Option<i64>) -> Result<ScheduledTask, String> {
        Ok(ScheduledTask {
            id: "saved-1".into(),
            name: input.name,
            trigger: input.trigger.flatten(),
            codemode_binding: input.codemode_binding,
            ..ScheduledTask::default()
        })
    }
    async fn remove_task(&self, _id: &str, _expected: Option<i64>) -> Result<(), String> {
        Ok(())
    }
    async fn pause_task(&self, _id: &str, _expected: Option<i64>) -> Result<ScheduledTask, String> {
        Err("unused".into())
    }
    async fn resume_task(&self, _id: &str, _expected: Option<i64>) -> Result<ScheduledTask, String> {
        Err("unused".into())
    }
    async fn run_now(&self, _id: &str, _options: LifecycleSaveOptions) -> Result<aiden_schedule::ScheduledRun, String> {
        Err("unused".into())
    }
    async fn set_global_enabled(&self, _enabled: bool) -> Result<(), String> {
        Ok(())
    }
    async fn get_settings(&self) -> Result<ScheduledTaskSettings, String> {
        Ok(ScheduledTaskSettings::default())
    }
    async fn apply_settings_patch(
        &self,
        _patch: aiden_schedule::settings::ScheduledSettingsPatch,
    ) -> Result<ScheduledTaskSettings, String> {
        Ok(ScheduledTaskSettings::default())
    }
    async fn get_workspace(&self, _id: &str) -> Option<AppWorkspaceInfo> {
        None
    }
    async fn list_mcp_servers(&self) -> Vec<AppMcpServer> {
        vec![
            AppMcpServer {
                id: "ws-only-mcp".into(),
                name: "Workspace Only".into(),
                enabled: true,
                hidden: false,
                allowed_workspace_ids: vec!["ws-1".into()],
            },
            AppMcpServer {
                id: "global-mcp".into(),
                name: "Global".into(),
                enabled: true,
                hidden: false,
                allowed_workspace_ids: Vec::new(),
            },
        ]
    }
    async fn list_scripts(&self, _workspace_id: Option<&str>) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn mcp_event_trigger_refuses_workspace_only_mcp_server_and_binds_codemode_filter_on_save() {
    let svc = ScheduledTaskApplicationService::new(Arc::new(WorkspaceIsolationAppDeps));

    // Workspace-only MCP server ID on `mcp_event` trigger must be rejected.
    let err = svc
        .save(
            ScheduledTaskInput {
                name: "Bad MCP push".into(),
                mode: Some(ScheduledTaskMode::Llm),
                cron: String::new(),
                prompt: Some("Handle event.".into()),
                permission: Some(ScheduledTaskPermission::ReadOnly),
                trigger: Some(Some(ScheduledTaskTrigger::McpEvent {
                    server_id: "ws-only-mcp".into(),
                    event: RESOURCE_UPDATED_NOTIFICATION.into(),
                    resource_uri: Some("file:///a".into()),
                    args: None,
                    code: None,
                })),
                ..ScheduledTaskInput::default()
            },
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(err.contains("restricted to a specific workspace"), "{err}");

    // Global MCP server with inline codemode filter passes and pins `codemode_binding`.
    let saved = svc
        .save(
            ScheduledTaskInput {
                name: "Good MCP push".into(),
                mode: Some(ScheduledTaskMode::Llm),
                cron: String::new(),
                prompt: Some("Handle event.".into()),
                permission: Some(ScheduledTaskPermission::ReadOnly),
                trigger: Some(Some(ScheduledTaskTrigger::McpEvent {
                    server_id: "global-mcp".into(),
                    event: RESOURCE_UPDATED_NOTIFICATION.into(),
                    resource_uri: Some("file:///a".into()),
                    args: None,
                    code: Some("return { wake: { prompt: 'Updated' } };".into()),
                })),
                ..ScheduledTaskInput::default()
            },
            None,
            None,
        )
        .await
        .unwrap();
    assert!(saved.codemode_binding.is_some());
}

// ── Quiet hours, daily notification cap, deferral queue (max 50), morning digest ───────────

/// ts: quiet hours handle daytime windows, disabled state, equal bounds, and spring DST
#[test]
fn quiet_hours_supports_overnight_and_same_day_ranges_and_computes_end_timestamp() {
    let overnight = ScheduledTaskQuietHours { enabled: true, start: "22:00".into(), end: "07:00".into() };
    assert!(in_quiet_hours(DAY_START_UTC + 23 * HOUR_MS, Some(&overnight), "UTC"));
    assert!(in_quiet_hours(DAY_START_UTC + 3 * HOUR_MS, Some(&overnight), "UTC"));
    assert!(!in_quiet_hours(DAY_START_UTC + 7 * HOUR_MS, Some(&overnight), "UTC"));
    assert!(!in_quiet_hours(DAY_START_UTC + 15 * HOUR_MS, Some(&overnight), "UTC"));
    // From 23:00 -> next 07:00 is +8 hours.
    assert_eq!(quiet_hours_end_ms(DAY_START_UTC + 23 * HOUR_MS, &overnight, "UTC"), DAY_START_UTC + 31 * HOUR_MS);
    // From 03:00 -> 07:00 same day is +4 hours.
    assert_eq!(quiet_hours_end_ms(DAY_START_UTC + 3 * HOUR_MS, &overnight, "UTC"), DAY_START_UTC + 7 * HOUR_MS);

    let same_day = ScheduledTaskQuietHours { enabled: true, start: "12:00".into(), end: "14:00".into() };
    assert!(in_quiet_hours(DAY_START_UTC + 13 * HOUR_MS, Some(&same_day), "UTC"));
    assert!(!in_quiet_hours(DAY_START_UTC + 14 * HOUR_MS, Some(&same_day), "UTC"));
    assert_eq!(quiet_hours_end_ms(DAY_START_UTC + 13 * HOUR_MS, &same_day, "UTC"), DAY_START_UTC + 14 * HOUR_MS);
}

/// ts: morning digest batches overnight quiet-hours notifications via a single timer and flushIfDue
#[test]
fn notification_gate_defers_caps_at_50_newest_flushes_single_morning_digest_and_enforces_daily_cap() {
    let mut gate = ScheduledNotificationGate::new();
    let policy = NotificationGatePolicy {
        quiet_hours: Some(ScheduledTaskQuietHours { enabled: true, start: "22:00".into(), end: "07:00".into() }),
        daily_limit: DEFAULT_SCHEDULED_DAILY_NOTIFICATION_LIMIT,
        time_zone: "UTC".into(),
    };

    // Task with notify=false is always skipped.
    assert_eq!(
        decide_scheduled_notification(false, &policy, 0, DAY_START_UTC + 10 * HOUR_MS),
        ScheduledNotificationDecision::SkipDisabled
    );

    // During quiet hours (23:00), enqueue 60 notifications -> queue caps at 50 keeping newest.
    let night = DAY_START_UTC + 23 * HOUR_MS;
    for i in 0..60 {
        let act = gate.notify(&format!("t-{i}"), &format!("Task {i}"), true, "done", None, &policy, night + i as i64);
        assert!(matches!(act, NotificationGateAction::Deferred { .. }));
    }
    assert_eq!(gate.deferred_len(), MAX_DEFERRED_SCHEDULED_NOTIFICATIONS);
    // Bounded digest timer slice is <= 30s.
    assert_eq!(gate.next_digest_slice_ms(night), Some(DIGEST_TIMER_SLICE_MS as u64));

    // Flushing while still in quiet hours returns None.
    assert!(gate.flush_due(&policy, DAY_START_UTC + 26 * HOUR_MS).is_none());

    // At 07:00 next day, a single morning digest flushes (<= 120 chars) and increments sent_today to 1.
    let morning = DAY_START_UTC + 31 * HOUR_MS;
    let digest = gate.flush_due(&policy, morning).expect("morning digest fires");
    assert_eq!(digest.title, SCHEDULED_DIGEST_TITLE);
    assert_eq!(digest.item_count, MAX_DEFERRED_SCHEDULED_NOTIFICATIONS);
    assert!(digest.body.chars().count() <= 120, "digest body exceeds 120 chars: {}", digest.body);
    assert_eq!(gate.sent_today(), 1);
    assert_eq!(gate.deferred_len(), 0);
    assert_eq!(format_scheduled_digest_body(&[]), "");

    // Remaining 19 immediate notifications deliver today, then the 21st is suppressed by cap (20).
    for i in 0..19 {
        let act = gate.notify("t", "Task", true, "ok", Some("c1".into()), &policy, morning + i * 1_000);
        assert!(matches!(act, NotificationGateAction::Deliver { .. }));
    }
    assert_eq!(gate.sent_today(), DEFAULT_SCHEDULED_DAILY_NOTIFICATION_LIMIT);
    assert_eq!(
        gate.notify("t", "Task", true, "over", None, &policy, morning + 60_000),
        NotificationGateAction::SuppressedByCap
    );

    // Setting daily_limit = 0 means unlimited.
    let unlimited = NotificationGatePolicy { daily_limit: 0, ..policy.clone() };
    assert!(matches!(
        gate.notify("t", "Task", true, "ok", None, &unlimited, morning + 61_000),
        NotificationGateAction::Deliver { .. }
    ));

    // Next day resets sent_today back to 0 -> delivers again under cap.
    let next_day = morning + 24 * HOUR_MS;
    assert!(matches!(
        gate.notify("t", "Task", true, "fresh day", None, &policy, next_day),
        NotificationGateAction::Deliver { .. }
    ));
    assert_eq!(gate.sent_today(), 1);
}

/// ts: scheduledSettingsPatch validates quietHours and dailyNotificationLimit while staying sparse when unset
#[test]
fn settings_parsers_validate_quiet_hours_and_daily_notification_limit() {
    assert_eq!(
        parse_scheduled_quiet_hours(&json!({ "enabled": true, "start": "22:00", "end": "07:30" })).unwrap(),
        ScheduledTaskQuietHours { enabled: true, start: "22:00".into(), end: "07:30".into() }
    );
    assert!(parse_scheduled_quiet_hours(&Value::Null).is_err());
    assert!(parse_scheduled_quiet_hours(&json!({ "enabled": true, "start": "25:00", "end": "07:00" })).is_err());

    assert_eq!(parse_scheduled_daily_notification_limit(&json!(0)).unwrap(), 0);
    assert_eq!(parse_scheduled_daily_notification_limit(&json!(50)).unwrap(), SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX);
    assert!(parse_scheduled_daily_notification_limit(&json!(51)).is_err());
    assert!(parse_scheduled_daily_notification_limit(&json!(-1)).is_err());

    let patch = scheduled_settings_patch(
        json!({
            "quietHours": { "enabled": true, "start": "22:00", "end": "07:00" },
            "dailyNotificationLimit": 15
        })
        .as_object()
        .unwrap(),
        |z| Ok(z.to_owned()),
    )
    .unwrap();
    assert_eq!(patch.scheduled_daily_notification_limit, Some(15));
    assert_eq!(
        patch.scheduled_quiet_hours,
        Some(ScheduledTaskQuietHours { enabled: true, start: "22:00".into(), end: "07:00".into() })
    );
}

#[test]
fn notification_gate_normalizes_over_max_to_default_and_always_delivers_morning_digest() {
    // Limit above 50 falls back to default 20 (matching main's normalizeLimit).
    let over_max = NotificationGatePolicy { quiet_hours: None, daily_limit: 99, time_zone: "UTC".into() };
    assert_eq!(over_max.normalized_limit(), DEFAULT_SCHEDULED_DAILY_NOTIFICATION_LIMIT);

    // Digest text matches origin/main wording.
    let mut gate = ScheduledNotificationGate::new();
    let policy = NotificationGatePolicy {
        quiet_hours: Some(ScheduledTaskQuietHours { enabled: true, start: "22:00".into(), end: "07:00".into() }),
        daily_limit: 1,
        time_zone: "UTC".into(),
    };
    let day = DAY_START_UTC + 10 * HOUR_MS;
    assert!(matches!(
        gate.notify("t1", "Daily", true, "ok", None, &policy, day),
        NotificationGateAction::Deliver { .. }
    ));
    assert_eq!(gate.sent_today(), 1);
    // Defer 2 items during same-day quiet window? Use same-day quiet hours 12:00-14:00 so sent_today stays at cap (1).
    let same_day_policy = NotificationGatePolicy {
        quiet_hours: Some(ScheduledTaskQuietHours { enabled: true, start: "12:00".into(), end: "14:00".into() }),
        daily_limit: 1,
        time_zone: "UTC".into(),
    };
    let quiet_t = DAY_START_UTC + 12 * HOUR_MS + 60_000;
    assert!(matches!(
        gate.notify("a", "Alpha", true, "done", None, &same_day_policy, quiet_t),
        NotificationGateAction::Deferred { .. }
    ));
    assert!(matches!(
        gate.notify("b", "Beta", true, "done", None, &same_day_policy, quiet_t + 1_000),
        NotificationGateAction::Deferred { .. }
    ));
    // Even though sent_today (1) >= daily_limit (1), morning/quiet-end digest ALWAYS delivers.
    let after_quiet = DAY_START_UTC + 14 * HOUR_MS + 1_000;
    let digest = gate.flush_due(&same_day_policy, after_quiet).expect("digest must deliver even at daily cap");
    assert_eq!(digest.body, "2 task updates while you were away (Alpha, Beta)");
    assert_eq!(gate.sent_today(), 2);
}

/// port-of: main/services/bot-delivery/gate.ts:103-117 (`quietHoursEnd` re-checks the DST offset).
/// Quiet hours that end earlier than they did when an item came let go of it at the new end;
/// main's schedule-notification-gate.ts:211-214 keeps it for the old one (DECISIONS.md item 27).
#[test]
fn quiet_hours_end_on_the_wall_clock_and_a_new_end_moves_the_digest() {
    let quiet = |end: &str| Some(ScheduledTaskQuietHours { enabled: true, start: "22:00".into(), end: end.to_owned() });
    // 2026-03-08 01:00 in New York, an hour before the clocks go forward: 07:00 is 5 hours away.
    let at = 1_772_949_600_000;
    let end = quiet_hours_end_ms(at, quiet("07:00").as_ref().unwrap(), "America/New_York");
    assert_eq!(end - at, 5 * HOUR_MS);

    let policy = |end: &str| NotificationGatePolicy {
        quiet_hours: quiet(end),
        daily_limit: 20,
        time_zone: "America/New_York".into(),
    };
    let mut gate = ScheduledNotificationGate::new();
    let _deferred = gate.notify("t", "Task", true, "done", Some("chat".into()), &policy("07:00"), at);
    assert_eq!(gate.digest_due_at(), Some(end));
    // A later end holds it longer, an earlier one brings it forward: not before 01:30.
    assert!(gate.flush_due(&policy("08:00"), at).is_none());
    assert_eq!(gate.digest_due_at(), Some(end + HOUR_MS));
    let half_past = at + HOUR_MS / 2;
    assert!(gate.flush_due(&policy("01:30"), half_past - 1_000).is_none());
    assert_eq!(gate.digest_due_at(), Some(half_past));
    let digest = gate.flush_due(&policy("01:30"), half_past).unwrap();
    assert_eq!((gate.deferred_len(), gate.digest_due_at()), (0, None));
    assert_eq!((digest.title.as_str(), digest.body.as_str()), ("Task", "Task: done"));
    assert_eq!(digest.chat_id.as_deref(), Some("chat"));
}
