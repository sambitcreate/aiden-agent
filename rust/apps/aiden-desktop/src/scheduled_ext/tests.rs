use std::sync::Arc;

use aiden_core::{EnvSnapshot, FakeClock, Platform};
use aiden_schedule::types::ScheduledTask;

use super::next_digest_delay_ms;
use crate::app::App;
use crate::schedule_runtime::{ScheduleUiEvent, apply_ui_event, show_run_notification};

/// `HH:MM` on this computer's clock at `now_ms`.
fn local_time(now_ms: i64) -> String {
    let zone = aiden_schedule::tz::system_timezone();
    let local = aiden_schedule::tz::to_local_datetime(&zone, now_ms / 1_000).unwrap();
    format!("{:02}:{:02}", local.hour(), local.minute())
}

/// The quiet hours saved in `settings.json` hold a run's notification; when they end, the timer
/// asks for one digest of everything they held (`schedule-notification-gate.ts`).
#[test]
fn quiet_hours_hold_notifications_and_end_in_one_digest() {
    const NOW: i64 = 1_767_225_600_000;
    let profile = tempfile::tempdir().unwrap();
    let paths = crate::launch::test_profile(profile.path());
    crate::launch::bootstrap(&paths).unwrap();
    let clock = Arc::new(FakeClock::new(NOW));
    let mut env = crate::launch::launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
    env.clock = Arc::clone(&clock) as _;
    // With a redirect, a notification is recorded and never shown by the system.
    env.redirect = Some(crate::generation::OriginRedirect {
        from: "http://127.0.0.1:9".to_owned(),
        to: "http://127.0.0.1:9".to_owned(),
    });
    let mut app = App::new(paths, env);
    let quiet = aiden_json::json!({ "enabled": true, "start": local_time(NOW), "end": local_time(NOW + 3_600_000) });
    let mut patch = aiden_json::Object::new();
    patch.insert("scheduledQuietHours", quiet);
    app.services.stores.patch_settings(patch).unwrap();

    let task = |name: &str| ScheduledTask {
        id: name.to_owned(),
        name: name.to_owned(),
        notify: true,
        ..ScheduledTask::default()
    };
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
