//! port-of: renderer/lib/remote-settings-polling.test.ts

use aiden_feature_settings::remote_access::{RemoteSettingsPoller, WindowActivity};

fn advance_minutes(poller: &mut RemoteSettingsPoller, now_ms: &mut u64, minutes: u64, activity: WindowActivity) {
    let steps = (minutes * 60) / 5;
    for _ in 0..steps {
        *now_ms += 5_000;
        poller.tick(*now_ms, activity);
    }
}

/// ts: the always-mounted Remote badge reads status once a minute and not at all while the window is inactive
#[test]
fn the_always_mounted_remote_badge_reads_status_once_a_minute_and_not_at_all_while_the_window_is_inactive() {
    let mut poller = RemoteSettingsPoller::new();
    let mut now = 0u64;
    let mut activity = WindowActivity::active();
    poller.mount(false, now, activity);
    assert_eq!(poller.fetches(), 1);
    advance_minutes(&mut poller, &mut now, 5, activity);
    assert_eq!(poller.fetches(), 6, "one snapshot per active minute (was six)");

    activity.focused = false;
    advance_minutes(&mut poller, &mut now, 10, activity);
    // At most the tick that was already scheduled when the window blurred.
    assert!(poller.fetches() <= 7, "inactive window kept polling: {}", poller.fetches());
}

/// ts: an open Remote popover or settings page keeps status live
#[test]
fn an_open_remote_popover_or_settings_page_keeps_status_live() {
    let mut poller = RemoteSettingsPoller::new();
    let mut now = 0u64;
    let activity = WindowActivity::active();
    poller.mount(false, now, activity);
    poller.mount(true, now, activity);
    let before = poller.fetches();
    advance_minutes(&mut poller, &mut now, 1, activity);
    assert_eq!(poller.fetches() - before, 6, "a ten-second cadence while a live surface is open");
}
