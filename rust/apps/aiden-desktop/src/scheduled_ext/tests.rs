use std::sync::Arc;

use aiden_core::{EnvSnapshot, FakeClock, Platform};
use aiden_feature_scheduled::ScheduledViewHost as _;
use aiden_schedule::types::{ScheduledTask, ScheduledTaskQuietHours};

use super::next_digest_delay_ms;
use crate::app::{App, AppEvent, UiEvent};
use crate::schedule_runtime::{ScheduleUiEvent, apply_ui_event, show_run_notification};

/// `HH:MM` on this computer's clock at `now_ms`.
fn local_time(now_ms: i64) -> String {
    let zone = aiden_schedule::tz::system_timezone();
    let local = aiden_schedule::tz::to_local_datetime(&zone, now_ms / 1_000).unwrap();
    format!("{:02}:{:02}", local.hour(), local.minute())
}

const NOW: i64 = 1_767_225_600_000;

fn launch(profile: &std::path::Path, clock: &Arc<FakeClock>) -> App {
    let paths = crate::launch::test_profile(profile);
    crate::launch::bootstrap(&paths).unwrap();
    let mut env = crate::launch::launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
    env.clock = Arc::clone(clock) as _;
    // With a redirect, a notification is recorded and never shown by the system.
    env.redirect = Some(crate::generation::OriginRedirect {
        from: "http://127.0.0.1:9".to_owned(),
        to: "http://127.0.0.1:9".to_owned(),
    });
    App::new(paths, env)
}

/// Quiet hours that began now and last an hour.
fn an_hour_from_now(enabled: bool) -> ScheduledTaskQuietHours {
    ScheduledTaskQuietHours { enabled, start: local_time(NOW), end: local_time(NOW + 3_600_000) }
}

fn task(name: &str) -> ScheduledTask {
    ScheduledTask { id: name.to_owned(), name: name.to_owned(), notify: true, ..ScheduledTask::default() }
}

/// Main reads the policy again on every wake, so turning quiet hours off lets go of what they held
/// before they would have ended (`schedule-notification-gate.ts:174-243`).
#[test]
fn turning_quiet_hours_off_shows_what_they_held_right_away() {
    let profile = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut app = launch(profile.path(), &Arc::new(FakeClock::new(NOW)));
    crate::schedule_runtime::start(&mut app, runtime.handle().clone());
    assert!(app.scheduled_save_notification_settings(an_hour_from_now(true), 0));
    show_run_notification(&mut app, &task("Build"), "Finished", None);
    assert!(app.scheduled.runtime.notifications.is_empty(), "held while it is quiet");

    assert!(app.scheduled_save_notification_settings(an_hour_from_now(false), 0));
    wait_for_the_digest(&mut app);
}

/// Quiet hours made shorter end at their new time, also for what they already held. Main waits for
/// the old end (`schedule-notification-gate.ts:211-214`; DECISIONS.md item 27).
#[test]
fn shorter_quiet_hours_show_what_they_held_at_the_new_end() {
    let profile = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let clock = Arc::new(FakeClock::new(NOW));
    let mut app = launch(profile.path(), &clock);
    crate::schedule_runtime::start(&mut app, runtime.handle().clone());
    assert!(app.scheduled_save_notification_settings(an_hour_from_now(true), 0));
    show_run_notification(&mut app, &task("Build"), "Finished", None);

    let shorter = ScheduledTaskQuietHours { end: local_time(NOW + 600_000), ..an_hour_from_now(true) };
    assert!(app.scheduled_save_notification_settings(shorter, 0));
    apply_ui_event(&mut app, ScheduleUiEvent::FlushDeferredNotifications);
    assert!(app.scheduled.runtime.notifications.is_empty(), "still quiet for ten minutes");
    clock.advance(600_000);
    wait_for_the_digest(&mut app);
}

fn wait_for_the_digest(app: &mut App) {
    while app.scheduled.runtime.notifications.is_empty() {
        let next = app.services.events.recv_timeout(std::time::Duration::from_secs(10));
        let event = next.expect("the timer asks for what was held");
        if let UiEvent::App(AppEvent::Scheduled(event)) = event {
            apply_ui_event(app, event);
        }
    }
    assert!(app.scheduled.runtime.notifications[0].1.contains("Finished"), "{:?}", app.scheduled.runtime.notifications);
}

/// The quiet hours saved in `settings.json` hold a run's notification; when they end, the timer
/// asks for one digest of everything they held (`schedule-notification-gate.ts`).
#[test]
fn quiet_hours_hold_notifications_and_end_in_one_digest() {
    let profile = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::new(NOW));
    let mut app = launch(profile.path(), &clock);
    let quiet = aiden_json::json!({ "enabled": true, "start": local_time(NOW), "end": local_time(NOW + 3_600_000) });
    let mut patch = aiden_json::Object::new();
    patch.insert("scheduledQuietHours", quiet);
    app.services.stores.patch_settings(patch).unwrap();

    show_run_notification(&mut app, &task("Build"), "Finished", None);
    show_run_notification(&mut app, &task("Report"), "Ready", None);
    assert!(app.scheduled.runtime.notifications.is_empty(), "held while it is quiet");
    let user_data = app.paths.user_data.clone();
    assert!(next_digest_delay_ms(&user_data, NOW).is_some_and(|wait| wait > 0));

    clock.advance(3_600_000);
    assert_eq!(next_digest_delay_ms(&user_data, NOW + 3_600_000), Some(0));
    apply_ui_event(&mut app, ScheduleUiEvent::FlushDeferredNotifications);
    let shown = app.scheduled.runtime.notifications.clone();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(shown[0].1.contains("Build") && shown[0].1.contains("Report"), "{shown:?}");
    assert_eq!(next_digest_delay_ms(&user_data, NOW + 3_600_000), None);
    show_run_notification(&mut app, &task("Later"), "Finished", None);
    assert_eq!(app.scheduled.runtime.notifications.len(), 2, "no longer quiet");
}
