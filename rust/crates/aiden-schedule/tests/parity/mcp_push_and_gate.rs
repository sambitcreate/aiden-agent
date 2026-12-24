//! Behavioral tests for MCP push events (`list_mcp_push_events`, `subscribe_mcp_push_event`,
//! 32 KiB bounding, B-18 M1 workspace-only MCP refusal on `mcp_event`), quiet hours, daily
//! notification cap, deferral queue (max 50), and morning digest timer (B-21, PR #1084).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_schedule::application::{
    AppMcpServer, AppWorkspaceInfo, LifecycleSaveOptions, ScheduledTaskAppDeps, ScheduledTaskApplicationService,
};
use aiden_schedule::mcp_push::{
    ListenerDispose, MCP_PUSH_EVENT_MAX_DATA_BYTES, McpLiveClientLike, McpPushEventEnvelope, McpPushEventKind,
    McpRpcFailure, RESOURCE_UPDATED_NOTIFICATION, SubscribeMcpPushEventOptions, bound_event_data, list_mcp_push_events,
    subscribe_mcp_push_event,
};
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

type NotifListener = Arc<dyn Fn(Value) + Send + Sync>;
type CloseListener = Arc<dyn Fn() + Send + Sync>;

struct FakeMcpClient {
    connected: AtomicBool,
    caps: Option<Value>,
    responses: Mutex<HashMap<String, Vec<Result<Value, McpRpcFailure>>>>,
    requests_made: Mutex<Vec<(String, Value)>>,
    next_id: AtomicU64,
    notif_listeners: Arc<Mutex<Vec<(u64, String, NotifListener)>>>,
    close_listeners: Arc<Mutex<Vec<(u64, CloseListener)>>>,
}

impl FakeMcpClient {
    fn new(caps: Option<Value>) -> Arc<Self> {
        Arc::new(Self {
            connected: AtomicBool::new(true),
            caps,
            responses: Mutex::new(HashMap::new()),
            requests_made: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
            notif_listeners: Arc::new(Mutex::new(Vec::new())),
            close_listeners: Arc::new(Mutex::new(Vec::new())),
        })
    }

    fn push_response(&self, method: &str, res: Result<Value, McpRpcFailure>) {
        self.responses.lock().unwrap().entry(method.to_owned()).or_default().push(res);
    }

    fn emit_notification(&self, method: &str, params: Value) {
        let listeners: Vec<_> = self
            .notif_listeners
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, m, _)| m == method)
            .map(|(_, _, cb)| Arc::clone(cb))
            .collect();
        for cb in listeners {
            cb(params.clone());
        }
    }

    fn emit_close(&self) {
        let listeners: Vec<_> = self.close_listeners.lock().unwrap().iter().map(|(_, cb)| Arc::clone(cb)).collect();
        for cb in listeners {
            cb();
        }
    }
}

#[async_trait]
impl McpLiveClientLike for FakeMcpClient {
    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    fn server_capabilities(&self) -> Option<Value> {
        self.caps.clone()
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, McpRpcFailure> {
        self.requests_made.lock().unwrap().push((method.to_owned(), params));
        let mut map = self.responses.lock().unwrap();
        if let Some(list) = map.get_mut(method)
            && !list.is_empty()
        {
            return list.remove(0);
        }
        Err(McpRpcFailure { code: Some(-32601), message: "Method not found".into() })
    }

    fn on_notification(&self, method: &str, listener: Arc<dyn Fn(Value) + Send + Sync>) -> ListenerDispose {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.notif_listeners.lock().unwrap().push((id, method.to_owned(), listener));
        let list = Arc::clone(&self.notif_listeners);
        Box::new(move || {
            list.lock().unwrap().retain(|(entry_id, _, _)| *entry_id != id);
        })
    }

    fn on_close(&self, listener: Arc<dyn Fn() + Send + Sync>) -> ListenerDispose {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.close_listeners.lock().unwrap().push((id, listener));
        let list = Arc::clone(&self.close_listeners);
        Box::new(move || {
            list.lock().unwrap().retain(|(entry_id, _)| *entry_id != id);
        })
    }
}

#[tokio::test]
async fn list_mcp_push_events_discovers_paginated_resources_list_changed_and_custom_events() {
    let client = FakeMcpClient::new(Some(json!({
        "resources": { "subscribe": true, "listChanged": true },
        "tools": { "listChanged": true },
        "prompts": { "listChanged": false }
    })));
    client.push_response(
        "resources/list",
        Ok(json!({
            "resources": [{ "uri": "file:///a.log", "name": "A log" }],
            "nextCursor": "p2"
        })),
    );
    client.push_response(
        "resources/list",
        Ok(json!({
            "resources": [{ "uri": "file:///b.log", "name": "B log" }]
        })),
    );
    client.push_response(
        "events/list",
        Ok(json!({
            "events": [{ "event": "pr.opened", "description": "Pull request opened" }]
        })),
    );

    let events = list_mcp_push_events("github", client.as_ref()).await.unwrap();
    assert_eq!(events.len(), 5);
    assert!(
        events
            .iter()
            .any(|e| e.kind == McpPushEventKind::ResourceUpdated && e.resource_uri.as_deref() == Some("file:///a.log"))
    );
    assert!(
        events
            .iter()
            .any(|e| e.kind == McpPushEventKind::ResourceUpdated && e.resource_uri.as_deref() == Some("file:///b.log"))
    );
    assert!(events.iter().any(|e| e.event == "notifications/tools/list_changed"));
    assert!(events.iter().any(|e| e.event == "notifications/resources/list_changed"));
    assert!(events.iter().any(|e| e.kind == McpPushEventKind::Custom && e.event == "pr.opened"));

    // Disconnected client returns empty without making RPC calls.
    let offline = FakeMcpClient::new(Some(json!({ "tools": { "listChanged": true } })));
    offline.connected.store(false, Ordering::SeqCst);
    assert!(list_mcp_push_events("github", offline.as_ref()).await.unwrap().is_empty());
    assert!(offline.requests_made.lock().unwrap().is_empty());
}

#[tokio::test]
async fn subscribe_mcp_push_event_bounds_32kib_envelopes_handles_close_and_unsubscribes_idempotently() {
    let client = FakeMcpClient::new(Some(json!({ "resources": { "subscribe": true } })));
    client.push_response("resources/subscribe", Ok(json!({})));
    client.push_response("resources/unsubscribe", Ok(json!({})));

    let received: Arc<Mutex<Vec<McpPushEventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
    let closed_reasons: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));

    let sub = subscribe_mcp_push_event(SubscribeMcpPushEventOptions {
        task_id: "t1".into(),
        server_id: "srv-1".into(),
        event: RESOURCE_UPDATED_NOTIFICATION.into(),
        resource_uri: Some("file:///metrics.json".into()),
        args: None,
        client: client.clone(),
        cursor: None,
        on_event: {
            let received = Arc::clone(&received);
            Arc::new(move |env| received.lock().unwrap().push(env))
        },
        on_closed: Some({
            let closed_reasons = Arc::clone(&closed_reasons);
            Arc::new(move |reason| closed_reasons.lock().unwrap().push(reason))
        }),
        now: Arc::new(|| DAY_START_UTC),
    })
    .await
    .unwrap();
    assert!(sub.is_active());

    // Unrelated resource URI is ignored.
    client.emit_notification(RESOURCE_UPDATED_NOTIFICATION, json!({ "uri": "file:///other.json" }));
    assert!(received.lock().unwrap().is_empty());

    // Oversized payload (> 32 KiB) is bounded & marked truncated.
    let huge = "x".repeat(MCP_PUSH_EVENT_MAX_DATA_BYTES + 4_096);
    client.emit_notification(RESOURCE_UPDATED_NOTIFICATION, json!({ "uri": "file:///metrics.json", "payload": huge }));
    let envs = received.lock().unwrap().clone();
    assert_eq!(envs.len(), 1);
    assert_eq!(envs[0].truncated, Some(true));
    assert!(serde_json::to_string(&envs[0].data).unwrap().len() <= MCP_PUSH_EVENT_MAX_DATA_BYTES);

    // Check pure helper directly too.
    let (bounded, was_truncated) = bound_event_data(&json!({ "big": huge }));
    assert!(was_truncated);
    assert_eq!(bounded["truncated"], json!(true));

    // Unsubscribe is idempotent and sends `resources/unsubscribe` once.
    sub.unsubscribe().await;
    sub.unsubscribe().await;
    assert!(!sub.is_active());
    let unsub_calls = client.requests_made.lock().unwrap().iter().filter(|(m, _)| m == "resources/unsubscribe").count();
    assert_eq!(unsub_calls, 1);

    // Close notification fires `on_closed` for an active passive subscription.
    let client2 = FakeMcpClient::new(None);
    let closed2: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let sub2 = subscribe_mcp_push_event(SubscribeMcpPushEventOptions {
        task_id: "t2".into(),
        server_id: "srv-1".into(),
        event: "notifications/tools/list_changed".into(),
        resource_uri: None,
        args: None,
        client: client2.clone(),
        cursor: None,
        on_event: Arc::new(|_| {}),
        on_closed: Some({
            let closed2 = Arc::clone(&closed2);
            Arc::new(move |r| closed2.lock().unwrap().push(r))
        }),
        now: Arc::new(|| DAY_START_UTC),
    })
    .await
    .unwrap();
    client2.emit_close();
    assert!(!sub2.is_active());
    assert_eq!(closed2.lock().unwrap().len(), 1);
}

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

#[test]
fn quiet_hours_supports_overnight_and_same_day_ranges_and_computes_end_timestamp() {
    let overnight = ScheduledTaskQuietHours { enabled: true, start: "22:00".into(), end: "07:00".into() };
    assert!(in_quiet_hours(DAY_START_UTC + 23 * HOUR_MS, Some(&overnight), 0));
    assert!(in_quiet_hours(DAY_START_UTC + 3 * HOUR_MS, Some(&overnight), 0));
    assert!(!in_quiet_hours(DAY_START_UTC + 7 * HOUR_MS, Some(&overnight), 0));
    assert!(!in_quiet_hours(DAY_START_UTC + 15 * HOUR_MS, Some(&overnight), 0));
    // From 23:00 -> next 07:00 is +8 hours.
    assert_eq!(quiet_hours_end_ms(DAY_START_UTC + 23 * HOUR_MS, &overnight, 0), DAY_START_UTC + 31 * HOUR_MS);
    // From 03:00 -> 07:00 same day is +4 hours.
    assert_eq!(quiet_hours_end_ms(DAY_START_UTC + 3 * HOUR_MS, &overnight, 0), DAY_START_UTC + 7 * HOUR_MS);

    let same_day = ScheduledTaskQuietHours { enabled: true, start: "12:00".into(), end: "14:00".into() };
    assert!(in_quiet_hours(DAY_START_UTC + 13 * HOUR_MS, Some(&same_day), 0));
    assert!(!in_quiet_hours(DAY_START_UTC + 14 * HOUR_MS, Some(&same_day), 0));
    assert_eq!(quiet_hours_end_ms(DAY_START_UTC + 13 * HOUR_MS, &same_day, 0), DAY_START_UTC + 14 * HOUR_MS);
}

#[test]
fn notification_gate_defers_caps_at_50_newest_flushes_single_morning_digest_and_enforces_daily_cap() {
    let mut gate = ScheduledNotificationGate::new();
    let policy = NotificationGatePolicy {
        quiet_hours: Some(ScheduledTaskQuietHours { enabled: true, start: "22:00".into(), end: "07:00".into() }),
        daily_limit: DEFAULT_SCHEDULED_DAILY_NOTIFICATION_LIMIT,
        utc_offset_minutes: 0,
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
    let over_max = NotificationGatePolicy { quiet_hours: None, daily_limit: 99, utc_offset_minutes: 0 };
    assert_eq!(over_max.normalized_limit(), DEFAULT_SCHEDULED_DAILY_NOTIFICATION_LIMIT);

    // Digest text matches origin/main wording.
    let mut gate = ScheduledNotificationGate::new();
    let policy = NotificationGatePolicy {
        quiet_hours: Some(ScheduledTaskQuietHours { enabled: true, start: "22:00".into(), end: "07:00".into() }),
        daily_limit: 1,
        utc_offset_minutes: 0,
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
        utc_offset_minutes: 0,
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
