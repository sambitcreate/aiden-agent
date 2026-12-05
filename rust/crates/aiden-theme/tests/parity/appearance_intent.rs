//! port-of: renderer/lib/appearance-intent.test.ts

use aiden_theme::intent::{
    AppearanceIntents, JobState, NativeRevisionTracker, NativeSignal, reconcile_native_theme_change,
    reconcile_runtime_event,
};
use aiden_theme::{AppearanceConfig, AppearanceMode};

/// ts: a newer appearance intent invalidates in-flight work and runs after it
#[test]
fn a_newer_appearance_intent_invalidates_in_flight_work_and_runs_after_it() {
    let mut intents = AppearanceIntents::new();
    let first_revision = intents.begin();
    let first = intents.submit(first_revision);
    let started = intents.start_next().expect("first job starts");
    assert_eq!(started.id, first);

    let second_revision = intents.begin();
    let second = intents.submit(second_revision);
    assert_eq!(intents.start_next(), None, "appearance writers stay serialized");
    assert_eq!(intents.state(second), Some(JobState::Queued));

    // The first job's guard reads after the gate releases.
    let first_still_current = intents.is_current(started.revision);
    intents.finish(first);
    let next = intents.start_next().expect("second job runs after the first");
    assert_eq!(next.id, second);
    let second_ran = intents.is_current(next.revision);
    intents.finish(second);
    assert!(!first_still_current);
    assert!(second_ran);
}

/// ts: appearance hydration rereads native state changed during an IPC read
#[test]
fn appearance_hydration_rereads_native_state_changed_during_an_ipc_read() {
    let mut tracker = NativeRevisionTracker::new();
    let mut reads = 0;
    let stable = tracker.read_stable(|tracker| {
        reads += 1;
        if reads == 1 {
            // A native change lands while the first read is in flight.
            tracker.mark_changed();
            return "old";
        }
        "new"
    });
    assert_eq!(stable, "new");
    assert_eq!(reads, 2);
}

/// ts: a newer runtime event replaces stale Settings hydration and its pending save
#[test]
fn a_newer_runtime_event_replaces_stale_settings_hydration_and_its_pending_save() {
    let stale = AppearanceConfig { mode: AppearanceMode::Dark, ui_font_size: 14.0, ..AppearanceConfig::default() };
    let from_command_palette = AppearanceConfig { mode: AppearanceMode::Light, ui_font_size: 17.0, ..stale };
    let reconciled = reconcile_runtime_event(&from_command_palette, Some(4), 5);
    assert_eq!(reconciled.config.mode, AppearanceMode::Light);
    assert_eq!(reconciled.config.ui_font_size, 17.0);
    assert!(reconciled.supersedes_pending);
    assert!(!reconcile_runtime_event(&from_command_palette, Some(5), 5).supersedes_pending);
}

/// ts: a failed newer intent rebases an older pending save onto current ownership
#[test]
fn a_failed_newer_intent_rebases_an_older_pending_save_onto_current_ownership() {
    let mut intents = AppearanceIntents::new();
    let pending = intents.begin();
    let failed = intents.begin();
    let current = intents.revision();
    let rebased = intents.rebase_after_failure(Some(pending), failed, current).expect("rebased");
    assert!(rebased > failed);

    let job = intents.submit(rebased);
    let started = intents.start_next().expect("rebased save runs");
    let persisted = intents.is_current(started.revision);
    intents.finish(job);
    assert!(persisted);
    let current = intents.revision();
    assert_eq!(intents.rebase_after_failure(Some(rebased), rebased, current), None);
}

/// ts: a delayed native theme notification cannot restore an older mode
#[test]
fn a_delayed_native_theme_notification_cannot_restore_an_older_mode() {
    let newer = AppearanceConfig { mode: AppearanceMode::System, ui_font_size: 17.0, ..AppearanceConfig::default() };
    let reconciled = reconcile_native_theme_change(
        &newer,
        NativeSignal {
            should_use_dark_colors: true,
            should_use_high_contrast_colors: Some(false),
            theme_source: Some(AppearanceMode::Dark),
        },
    );
    assert_eq!(reconciled, None);

    let matching = reconcile_native_theme_change(
        &newer,
        NativeSignal {
            should_use_dark_colors: true,
            should_use_high_contrast_colors: Some(true),
            theme_source: Some(AppearanceMode::System),
        },
    )
    .expect("a matching system change applies");
    assert_eq!(matching.config.mode, AppearanceMode::System);
    assert_eq!(matching.config.ui_font_size, 17.0);
    assert!(matching.native_uses_dark_colors);
    assert!(matching.system_high_contrast);
}
