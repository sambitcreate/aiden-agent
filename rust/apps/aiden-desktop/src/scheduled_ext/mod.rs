//! Desktop extensions for scheduled tasks (`B-14` + `B-21`):
//! - Post-sleep online-aware wake coordinator (`ScheduleResumeWake` wired to `online_signal`)
//! - Scheduled notification gate (quiet hours + daily cap + morning digest)
//! - QuickJS zero-token codemode check bridge (`aiden-agent-runtime::scheduled_codemode`).

pub mod codemode_tools;
pub mod mcp_push_driver;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use aiden_agent_runtime::scheduled_codemode::{
    QuickJsCodemodeRequest, QuickJsCodemodeTool, QuickJsToolDispatcher, run_quickjs_codemode_script,
};
use aiden_core::Clock;
use aiden_json::Value as AidenValue;
use aiden_schedule::codemode::{
    ScheduledCodemodeSandboxOutput, ScheduledCodemodeSandboxPort, ScheduledCodemodeSandboxRequest,
    ScheduledCodemodeToolExecutor,
};
use aiden_schedule::notification_gate::{
    DEFAULT_SCHEDULED_DAILY_NOTIFICATION_LIMIT, NotificationGateAction, NotificationGatePolicy,
    ScheduledNotificationGate,
};
use aiden_schedule::resume_wake::{ResumeWakeConfig, ScheduleResumeWake};
use aiden_schedule::service::ScheduleServiceCore;
use aiden_schedule::types::{ScheduledTask, ScheduledTaskQuietHours};
use async_trait::async_trait;
use tokio::sync::Notify;

use crate::app::{App, AppEvent, UiEvent, UiSender};
use crate::schedule_runtime::ScheduleUiEvent;

/// Minimum wall-vs-monotonic clock jump indicating the OS slept across a timer wait.
pub const SLEEP_GAP_THRESHOLD_MS: i64 = 5_000;
const DEFAULT_IDLE_TIMER_TICK: Duration = Duration::from_secs(60);

static RESUME_WAKES: OnceLock<Mutex<HashMap<PathBuf, Arc<ScheduleResumeWake>>>> = OnceLock::new();
static NOTIFICATION_GATES: OnceLock<Mutex<HashMap<PathBuf, ScheduledNotificationGate>>> = OnceLock::new();

fn wake_map() -> &'static Mutex<HashMap<PathBuf, Arc<ScheduleResumeWake>>> {
    RESUME_WAKES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn gate_map() -> &'static Mutex<HashMap<PathBuf, ScheduledNotificationGate>> {
    NOTIFICATION_GATES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Suspend the active profile's scheduler and wake coordinator across OS sleep.
pub fn handle_system_suspend(app: &App) {
    if let Some(scheduler) = app.scheduled.runtime.scheduler.as_ref() {
        scheduler.core.suspend();
    }
    if let Some(wake) = wake_map().lock().unwrap_or_else(PoisonError::into_inner).get(&app.paths.user_data).cloned() {
        wake.suspend();
    }
}

fn start_resume_wake(
    user_data: &Path,
    core: &Arc<ScheduleServiceCore>,
    rearm: &Arc<Notify>,
    clock: &Arc<dyn Clock>,
    handle: &tokio::runtime::Handle,
) {
    let wake = {
        let mut map = wake_map().lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(map.entry(user_data.to_path_buf()).or_insert_with(|| {
            let core = Arc::clone(core);
            let rearm = Arc::clone(rearm);
            let handle = handle.clone();
            let clock = Arc::clone(clock);
            let on_ready: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                let core = Arc::clone(&core);
                let rearm = Arc::clone(&rearm);
                drop(handle.spawn(async move {
                    drop(core.resume_scheduler().await);
                    rearm.notify_one();
                }));
            });
            let is_online: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(crate::online_signal::is_os_online);
            let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || clock.now_ms());
            Arc::new(ScheduleResumeWake::new(ResumeWakeConfig::default(), is_online, on_ready, now))
        }))
    };
    wake.resume(handle);
}

/// Start (or restart) the online-aware post-sleep wake coordinator (`schedule-resume-wake.ts`):
/// ensures the scheduler is marked suspended so overdue runs wait for 2 consecutive OS online
/// reads (2 s poll, 120 s max) before calling `core.resume_scheduler()` and waking the timer loop.
pub fn handle_system_resume(app: &App) {
    let Some(scheduler) = app.scheduled.runtime.scheduler.clone() else {
        return;
    };
    if !scheduler.core.is_suspended() {
        scheduler.core.suspend();
    }
    start_resume_wake(&app.paths.user_data, &scheduler.core, &scheduler.rearm, &scheduler.clock, &scheduler.handle);
}

/// Wire wake notifications on `core` and spawn the unified desktop wall-clock / sleep-gap /
/// morning-digest timer loop.
pub fn spawn_timer_driver(
    app: &App,
    core: &Arc<ScheduleServiceCore>,
    rearm: &Arc<Notify>,
    handle: &tokio::runtime::Handle,
) -> tokio::task::JoinHandle<()> {
    let wake_rearm = Arc::clone(rearm);
    core.set_wake_notifier(Some(Arc::new(move || wake_rearm.notify_one())));
    handle.spawn(drive_timers_with_sleep_and_digest(
        Arc::clone(core),
        app.env.clock.clone(),
        Arc::clone(rearm),
        app.paths.user_data.clone(),
        app.services.ui.clone(),
        handle.clone(),
    ))
}

/// Unified desktop wall-clock, sleep-gap guard, and quiet-hours morning-digest driver.
pub async fn drive_timers_with_sleep_and_digest(
    core: Arc<ScheduleServiceCore>,
    clock: Arc<dyn Clock>,
    rearm: Arc<Notify>,
    user_data: PathBuf,
    ui: UiSender,
    handle: tokio::runtime::Handle,
) {
    let mut last_wall = clock.now_ms();
    let mut last_mono = i64::try_from(clock.monotonic().as_millis()).unwrap_or(i64::MAX);
    loop {
        let now_wall = clock.now_ms();
        let now_mono = i64::try_from(clock.monotonic().as_millis()).unwrap_or(i64::MAX);
        let wall_delta = now_wall.saturating_sub(last_wall);
        let mono_delta = now_mono.saturating_sub(last_mono);
        last_wall = now_wall;
        last_mono = now_mono;

        if wall_delta.saturating_sub(mono_delta) >= SLEEP_GAP_THRESHOLD_MS {
            if !core.is_suspended() {
                core.suspend();
            }
            start_resume_wake(&user_data, &core, &rearm, &clock, &handle);
        } else {
            let _ = core.process_due(false).await;
            core.pump_catch_up(now_wall);
        }

        let now_after = clock.now_ms();
        let digest_delay = next_digest_delay_ms(&user_data, now_after);
        if digest_delay == Some(0) {
            let _ = ui.try_send(UiEvent::App(AppEvent::Scheduled(ScheduleUiEvent::FlushDeferredNotifications)));
        }

        let wall_delay = core
            .next_wall_clock_delay_ms(now_after)
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_IDLE_TIMER_TICK);
        let delay = match digest_delay {
            Some(0) => wall_delay.min(Duration::from_millis(250)),
            Some(ms) => wall_delay.min(Duration::from_millis(ms)),
            None => wall_delay,
        };
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            () = rearm.notified() => {}
        }
    }
}

/// Dispose the profile's resume-wake coordinator and notification gate on shutdown.
pub fn dispose_resume_wake(user_data: &PathBuf) {
    if let Some(wake) = wake_map().lock().unwrap_or_else(PoisonError::into_inner).remove(user_data) {
        wake.dispose();
    }
    if let Some(mut gate) = gate_map().lock().unwrap_or_else(PoisonError::into_inner).remove(user_data) {
        gate.dispose();
    }
}

fn current_schedule_now_ms(app: &App) -> i64 {
    app.scheduled.runtime.scheduler.as_ref().map_or_else(|| app.env.clock.now_ms(), |s| s.clock.now_ms())
}

/// Read quiet-hours + daily-cap policy from `settings.json` for `app`.
pub fn notification_policy_for(app: &App, now_ms: i64) -> NotificationGatePolicy {
    let doc = app.services.stores.settings.load().ok();
    let settings = doc.as_ref().and_then(|d| d.get("settings"));
    let quiet_hours: Option<ScheduledTaskQuietHours> = settings
        .and_then(|s| s.get("scheduledQuietHours"))
        .and_then(|v| serde_json::from_str(&aiden_json::to_string(v)).ok());
    let daily_limit = settings
        .and_then(|s| s.get("scheduledDailyNotificationLimit"))
        .and_then(AidenValue::as_i64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(DEFAULT_SCHEDULED_DAILY_NOTIFICATION_LIMIT);
    let utc_offset_minutes = aiden_schedule::notification_gate::local_utc_offset_minutes(now_ms);
    NotificationGatePolicy { quiet_hours, daily_limit, utc_offset_minutes }
}

/// Bounded delay (`<= 30 s`) until any deferred quiet-hours digest is due for `user_data`.
pub fn next_digest_delay_ms(user_data: &Path, now_ms: i64) -> Option<u64> {
    let map = gate_map().lock().unwrap_or_else(PoisonError::into_inner);
    map.get(user_data)?.next_digest_slice_ms(now_ms)
}

/// Gate a scheduled-task notification through quiet hours and the local-day cap.
pub fn gate_notification(app: &App, task: &ScheduledTask, body: &str, chat_id: Option<&str>) -> NotificationGateAction {
    let now_ms = current_schedule_now_ms(app);
    let policy = notification_policy_for(app, now_ms);
    let action = {
        let mut map = gate_map().lock().unwrap_or_else(PoisonError::into_inner);
        let gate = map.entry(app.paths.user_data.clone()).or_default();
        gate.notify(&task.id, &task.name, task.notify, body, chat_id.map(str::to_owned), &policy, now_ms)
    };
    if matches!(action, NotificationGateAction::Deferred { .. })
        && let Some(scheduler) = app.scheduled.runtime.scheduler.as_ref()
    {
        scheduler.rearm.notify_one();
    }
    action
}

/// Flush any deferred quiet-hours notifications for `app` if quiet hours have ended.
pub fn flush_deferred_notifications(app: &App) -> Option<aiden_schedule::notification_gate::ScheduledDigestDelivery> {
    let now_ms = current_schedule_now_ms(app);
    let policy = notification_policy_for(app, now_ms);
    let mut map = gate_map().lock().unwrap_or_else(PoisonError::into_inner);
    let gate = map.get_mut(&app.paths.user_data)?;
    gate.flush_due(&policy, now_ms)
}

/// Flush and deliver any due quiet-hours morning digest notification on the UI thread.
pub fn deliver_digest_notification(app: &mut App) {
    let Some(digest) = flush_deferred_notifications(app) else {
        return;
    };
    if app.env.redirect.is_none() {
        use aiden_remote_host::pairing_requests::{
            PairingRequestNotificationContent, PairingRequestNotifierSystem,
        };
        let system = crate::notifications::SystemNotifications::new();
        if system.is_supported() {
            let content = PairingRequestNotificationContent {
                title: digest.title.clone(),
                body: digest.body.clone(),
            };
            let _shown = system.notify(&content, Arc::new(|| {}));
        }
    }
    app.scheduled.runtime.notifications.push((digest.title, digest.body));
}

/// QuickJS sandbox adapter implementing [`ScheduledCodemodeSandboxPort`] over `aiden-agent-runtime`.
#[derive(Debug, Default)]
pub struct QuickJsScheduledCodemodeSandbox;

struct ExecutorBridge(Arc<dyn ScheduledCodemodeToolExecutor>);

#[async_trait]
impl QuickJsToolDispatcher for ExecutorBridge {
    async fn call_tool(&self, name: &str, args: AidenValue) -> Result<AidenValue, String> {
        let serde_args: serde_json::Value =
            serde_json::from_str(&aiden_json::to_string(&args)).unwrap_or(serde_json::Value::Null);
        let outcome = self.0.execute(name, serde_args).await?;
        let text = serde_json::to_string(&outcome.value).map_err(|e| e.to_string())?;
        aiden_json::parse(&text).map_err(|e| e.to_string())
    }
}

#[async_trait]
impl ScheduledCodemodeSandboxPort for QuickJsScheduledCodemodeSandbox {
    async fn execute(
        &self,
        request: ScheduledCodemodeSandboxRequest,
        executor: Arc<dyn ScheduledCodemodeToolExecutor>,
    ) -> Result<ScheduledCodemodeSandboxOutput, String> {
        let qjs_req = QuickJsCodemodeRequest {
            wrapped_code: request.wrapped_code,
            tools: request
                .tools
                .into_iter()
                .map(|t| QuickJsCodemodeTool { name: t.name, description: t.description })
                .collect(),
            input_json: request.input_json,
            timeout_ms: request.timeout_ms,
            memory_limit_bytes: request.memory_limit_bytes,
            max_tool_calls: request.max_tool_calls,
        };
        let out = run_quickjs_codemode_script(qjs_req, Arc::new(ExecutorBridge(executor))).await?;
        let value = out.value.and_then(|v| serde_json::from_str::<serde_json::Value>(&aiden_json::to_string(&v)).ok());
        Ok(ScheduledCodemodeSandboxOutput {
            ok: out.ok,
            value,
            logs: out.logs,
            tool_calls: out.tool_calls,
            error: out.error,
        })
    }
}
