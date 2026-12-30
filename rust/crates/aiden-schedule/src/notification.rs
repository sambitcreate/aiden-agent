//! Desktop notification delivery for finished scheduled task runs.
//!
//! Port of `main/services/schedule-notification.ts`: the text goes through the one rule for
//! private text (`aiden_shared::notification_preview`, #1197).

use aiden_shared::notification_preview::{NotificationCategory, format_notification};

use crate::types::ScheduledTask;

/// Stage where a scheduled notification failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduledNotificationErrorStage {
    Delivery,
    Navigation,
}

/// Handle returned by a platform notification implementation.
pub trait ScheduledNotificationHandle {
    fn on_click(&mut self, listener: Box<dyn Fn() + Send + Sync>) -> Result<(), String>;
    fn show(&mut self) -> Result<(), String>;
}

/// Injected platform notification dependencies.
pub trait ScheduledNotificationDependencies {
    fn is_supported(&self) -> Result<bool, String>;
    fn create(&self, title: &str, body: &str) -> Result<Box<dyn ScheduledNotificationHandle>, String>;
    fn open_chat(&self, chat_id: &str) -> Result<(), String>;
    /// Whether the banner may show the text (`previewsEnabled`); `false` when that is not known.
    fn previews_enabled(&self) -> bool;
    fn on_error(&self, _stage: ScheduledNotificationErrorStage, _error: &str) -> Result<(), String> {
        Ok(())
    }
}

/// TS `showScheduledNotification(task, body, chatId, dependencies)`: a click opens the run's chat
/// through `deps.open_chat`, and a navigation failure (an `Err` or a panic, TS's rejected or
/// thrown `openChat`) is reported as `Navigation` instead of escaping the click handler.
pub fn show_scheduled_notification_with_navigation<D>(
    task: &ScheduledTask,
    body: &str,
    chat_id: Option<&str>,
    deps: std::sync::Arc<D>,
) -> bool
where
    D: ScheduledNotificationDependencies + Send + Sync + 'static,
{
    let listener = chat_id.map(|chat_id| {
        let deps = std::sync::Arc::clone(&deps);
        let chat_id = chat_id.to_owned();
        Box::new(move || {
            let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| deps.open_chat(&chat_id)));
            let error = match opened {
                Ok(Ok(())) => return,
                Ok(Err(error)) => error,
                Err(panic) => panic
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_else(|| "navigation failed".to_owned()),
            };
            // Diagnostics are best-effort too; they must not change a saved run.
            drop(deps.on_error(ScheduledNotificationErrorStage::Navigation, &error));
        }) as Box<dyn Fn() + Send + Sync>
    });
    show_scheduled_notification(task, body, chat_id, deps.as_ref(), listener)
}

/// Show a desktop notification for a finished scheduled run. Delivery/navigation errors are
/// caught and reported via `on_error` so they can never turn a completed run into a failure.
pub fn show_scheduled_notification<D>(
    task: &ScheduledTask,
    body: &str,
    chat_id: Option<&str>,
    deps: &D,
    on_click_open: Option<Box<dyn Fn() + Send + Sync>>,
) -> bool
where
    D: ScheduledNotificationDependencies,
{
    if !task.notify {
        return false;
    }
    let report = |stage: ScheduledNotificationErrorStage, err: &str| {
        drop(deps.on_error(stage, err));
    };
    let supported = match deps.is_supported() {
        Ok(val) => val,
        Err(err) => {
            report(ScheduledNotificationErrorStage::Delivery, &err);
            return false;
        }
    };
    if !supported {
        return false;
    }
    let banner = format_notification(
        &task.name,
        "Scheduled task",
        body,
        NotificationCategory::ScheduledTask,
        deps.previews_enabled(),
    );
    let mut handle = match deps.create(&banner.title, &banner.body) {
        Ok(h) => h,
        Err(err) => {
            report(ScheduledNotificationErrorStage::Delivery, &err);
            return false;
        }
    };
    if chat_id.is_some()
        && let Some(cb) = on_click_open
        && let Err(err) = handle.on_click(cb)
    {
        report(ScheduledNotificationErrorStage::Delivery, &err);
        return false;
    }
    if let Err(err) = handle.show() {
        report(ScheduledNotificationErrorStage::Delivery, &err);
        return false;
    }
    true
}

/// Where a failed delivery or navigation is reported.
pub type ScheduledNotificationWarn = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

/// A dependency wrapper that reports a delivery/navigation failure to `warn` after the platform
/// hook, so `schedule-execution.ts`'s `logger.warn("schedule", ...)` sees exactly the failures
/// `showScheduledNotification` reports (and nothing when the person opted out or the platform is
/// unsupported).
struct WarnOnError<D> {
    deps: std::sync::Arc<D>,
    warn: ScheduledNotificationWarn,
}

impl<D: ScheduledNotificationDependencies> ScheduledNotificationDependencies for WarnOnError<D> {
    fn is_supported(&self) -> Result<bool, String> {
        self.deps.is_supported()
    }

    fn create(&self, title: &str, body: &str) -> Result<Box<dyn ScheduledNotificationHandle>, String> {
        self.deps.create(title, body)
    }

    fn open_chat(&self, chat_id: &str) -> Result<(), String> {
        self.deps.open_chat(chat_id)
    }

    fn previews_enabled(&self) -> bool {
        self.deps.previews_enabled()
    }

    fn on_error(&self, stage: ScheduledNotificationErrorStage, error: &str) -> Result<(), String> {
        (self.warn)(&format!("Scheduled notification {} failed.", stage.as_str()));
        self.deps.on_error(stage, error)
    }
}

impl ScheduledNotificationErrorStage {
    /// The stage name TS's `onError(stage)` logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Delivery => "delivery",
            Self::Navigation => "navigation",
        }
    }
}

/// TS `schedule-execution.ts` `notify(task, body, chatId)`: the notification for a finished run,
/// with a delivery failure contained and reported once instead of failing the saved run. A click
/// opens the run's chat.
pub fn notify_scheduled_run<D>(
    task: &ScheduledTask,
    body: &str,
    chat_id: Option<&str>,
    deps: std::sync::Arc<D>,
    warn: ScheduledNotificationWarn,
) -> bool
where
    D: ScheduledNotificationDependencies + Send + Sync + 'static,
{
    let deps = std::sync::Arc::new(WarnOnError { deps, warn });
    show_scheduled_notification_with_navigation(task, body, chat_id, deps)
}
