//! Leaving a Settings page by any route (history, New chat, the palette, another section) ends what
//! belongs to that visit: each section is its own mounted component in `settings-view.tsx`.

use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::SettingsHost as _;
use aiden_feature_settings::remote_access::view::{CONNECT_BUTTON_KEY, PAIRING_DIALOG_KEY};
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;

use super::{click_revealed, launched, reveal};
use crate::open_settings_section;

const LIVE_BANNER: &str = "settings-save-banner-aiden-live";
const SCHEDULED_BANNER: &str = "scheduled-settings-save-banner";

/// Turns a Live switch while the profile takes no writes, so the page's banner shows.
fn fail_a_live_change(app: &mut AppHarness) {
    open_settings_section(app, SettingsSection::GeminiLive);
    super::save_banners::on_a_full_disk(app, |app| click_revealed(app, "live-chat-access-switch"));
    assert!(app.h.by_key(LIVE_BANNER).is_some(), "the change did not save");
}

/// Settings again, on the Live page it was left on.
fn back_on_live(app: &mut AppHarness) {
    app.press("mod+,");
    app.wait_until("Settings", |a| a.role("navigation", "Settings").is_some());
    open_settings_section(app, SettingsSection::GeminiLive);
    assert!(app.h.by_key("live-chat-access-switch").is_some());
}

#[test]
fn a_change_that_did_not_save_is_gone_after_new_chat_and_after_going_back() {
    let mut app = launched();
    fail_a_live_change(&mut app);
    app.press("mod+n");
    app.pump();
    assert_eq!(app.state().route(), &Route::Home);
    back_on_live(&mut app);
    assert!(app.h.by_key(LIVE_BANNER).is_none(), "New chat left the page");

    fail_a_live_change(&mut app);
    app.h.update(|s, _| s.traverse_history(-1));
    app.pump();
    assert!(!matches!(app.state().route(), Route::Settings { .. }), "{:?}", app.state().route());
    app.h.update(|s, _| s.traverse_history(1));
    app.pump();
    assert!(app.h.by_key(LIVE_BANNER).is_none(), "history left the page");
}

/// The palette moves between sections without leaving Settings.
#[test]
fn a_change_that_did_not_save_is_gone_after_a_palette_jump() {
    use aiden_desktop::command_palette::{PALETTE_CONTENT_KEY, PALETTE_INPUT_KEY};
    let mut app = launched();
    fail_a_live_change(&mut app);
    app.press("mod+k");
    app.wait_until("palette open", |a| a.h.by_key(PALETTE_CONTENT_KEY).is_some());
    app.fill(PALETTE_INPUT_KEY, "Voice");
    app.press("Enter");
    app.wait_until("palette closed", |a| a.h.by_key(PALETTE_CONTENT_KEY).is_none());
    assert!(matches!(app.state().route(), Route::Settings { .. }));
    assert_ne!(app.state().settings_ui.section, SettingsSection::GeminiLive);
    open_settings_section(&mut app, SettingsSection::GeminiLive);
    assert!(app.h.by_key(LIVE_BANNER).is_none());
}

/// Every banner of the Scheduled tasks page goes with the page, and Turn on reports its own failure
/// rather than the one the page showed before.
#[test]
fn a_scheduled_tasks_failure_ends_with_the_page_and_turn_on_reports_its_own() {
    let mut app = launched();
    open_settings_section(&mut app, SettingsSection::ScheduledTasks);
    app.h.update(|s, _| {
        use aiden_feature_scheduled::host::ScheduledSettingsHost as _;
        s.scheduled_settings_set_timezone("Mars/Olympus".to_owned());
    });
    app.pump();
    assert!(app.h.by_key(SCHEDULED_BANNER).is_some());
    app.h.update(|s, _| s.navigate(Route::Home));
    app.pump();
    app.h.update(|s, _| s.navigate(Route::Settings { section: Some("scheduledTasks".to_owned()) }));
    app.pump();
    assert!(app.h.by_key(SCHEDULED_BANNER).is_none(), "leaving Settings drops it");

    // A failure of the page's own does not answer for Turn on.
    let enable_all = |app: &mut AppHarness| {
        app.h.update(|s, _| {
            use aiden_feature_scheduled::host::{ScheduledSettingsHost as _, ScheduledViewHost as _};
            s.scheduled_settings_set_timezone("Mars/Olympus".to_owned());
            s.scheduled_enable_all();
        });
    };
    enable_all(&mut app);
    assert!(app.state().live_toasts().is_empty(), "{:?}", app.state().live_toasts());
    super::save_banners::on_a_full_disk(&mut app, enable_all);
    let toasts = app.state().live_toasts();
    assert!(
        matches!(toasts.as_slice(), [only] if only.starts_with("Couldn’t change whether scheduled tasks are enabled.")),
        "{toasts:?}"
    );
}

/// Whether the host has a pairing window open.
fn pairing_window(app: &AppHarness) -> bool {
    let snapshot = app.state().remote_access_snapshot().expect("Remote Access has a state");
    snapshot.expect("a readable state").pairing.is_some()
}

/// `useRemotePairing` closes the pairing when the page unmounts: the code dies with the page, by
/// whatever route the window leaves it.
#[test]
fn a_pairing_code_ends_when_the_window_moves_to_a_chat() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut app = AppHarness::launch(
        Options::default().with_workspace("Aiden E2E workspace").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        state.services.remote.set_enabled(runtime, true).expect("Remote Access enables");
        state.sync();
    });
    open_settings_section(&mut app, SettingsSection::RemoteAccess);
    app.wait_until("Connect a device", |a| a.h.by_key(CONNECT_BUTTON_KEY).is_some());
    click_revealed(&mut app, CONNECT_BUTTON_KEY);
    app.wait_until("the pairing code", |a| a.h.by_key(PAIRING_DIALOG_KEY).is_some());
    assert!(app.state().modal_open(), "the code is a dialog like any other");
    assert!(pairing_window(&app), "the host takes the code");

    app.h.update(|s, _| s.navigate(Route::Home));
    app.pump();
    assert!(app.h.by_key(PAIRING_DIALOG_KEY).is_none());
    assert!(!pairing_window(&app), "the host no longer takes it");
}

/// The Live page's Scheduled tasks badge follows a change made on the Scheduled tasks page.
#[test]
fn the_live_page_shows_scheduled_tasks_as_they_were_just_set() {
    let mut app = launched();
    let badge = |app: &AppHarness| {
        let row = app.h.by_key("aiden-live-scheduled-row").expect("the row");
        let shows = |text: &str| {
            app.h.elements().iter().any(|e| e.text.as_deref() == Some(text) && e.path.starts_with(&row.info.path))
        };
        (shows("On"), shows("Off"))
    };
    open_settings_section(&mut app, SettingsSection::GeminiLive);
    reveal(&mut app, "aiden-live-scheduled-row");
    let before = badge(&app);
    open_settings_section(&mut app, SettingsSection::ScheduledTasks);
    click_revealed(&mut app, "sched-enable");
    app.pump();
    open_settings_section(&mut app, SettingsSection::GeminiLive);
    reveal(&mut app, "aiden-live-scheduled-row");
    assert_eq!(badge(&app), (before.1, before.0));
}

/// `hasOpenLayer(isModalLayer)`: commands wait while a dialog of the page is open, and the dialog
/// ends with the page.
#[test]
fn a_question_on_a_settings_page_is_modal_and_ends_with_the_page() {
    use aiden_feature_models::slider_settings::SliderSettingsHost as _;
    use aiden_feature_scheduled::host::ScheduledSettingsHost as _;
    use aiden_feature_scheduled::storage_page::{OpenPreview, StoragePageHost as _};
    use aiden_storage_usage::shared::{
        StorageCleanupAction, StorageCleanupPreview, StorageCleanupRequest, StorageInactiveDays,
    };
    let mut app = launched();
    let leaves = |app: &mut AppHarness, what: &str| {
        app.pump();
        assert!(app.state().modal_open(), "{what} is modal");
        app.h.update(|s, _| s.navigate(Route::Home));
        app.pump();
        assert!(!app.state().modal_open(), "{what} ended with the page");
    };

    open_settings_section(&mut app, SettingsSection::ScheduledTasks);
    app.h.update(|s, _| {
        let task = aiden_json::json!({
            "id": "t1", "name": "Weekly notes", "enabled": true, "mode": "llm", "cron": "0 9 * * *",
            "timezone": "UTC", "permission": "read-only", "prompt": "hello", "notify": false,
            "createdAt": 1, "updatedAt": 1,
        });
        let state = s.scheduled_settings_state_mut();
        state.tasks = vec![aiden_json::from_value(task).expect("a task")];
        state.removing_task_id = Some("t1".to_owned());
    });
    leaves(&mut app, "Remove task");
    open_settings_section(&mut app, SettingsSection::ScheduledTasks);
    assert!(app.state().scheduled_settings_state().removing_task_id.is_none(), "the question does not come back");

    open_settings_section(&mut app, SettingsSection::Storage);
    app.h.update(|s, _| {
        let (action, inactive_days) = (StorageCleanupAction::ClearLogs, StorageInactiveDays::default());
        s.storage_settings_mut().preview = Some(OpenPreview {
            request: StorageCleanupRequest { action, inactive_days, target_ids: None },
            single: false,
            data: StorageCleanupPreview {
                action,
                inactive_days,
                items: Vec::new(),
                skipped: Vec::new(),
                total_bytes: 0,
                total_complete: true,
            },
        });
    });
    leaves(&mut app, "the cleanup review");

    open_settings_section(&mut app, SettingsSection::AgentSlider);
    app.h.update(|s, _| s.slider_settings_ui_mut().replace_confirming = true);
    leaves(&mut app, "Replace slider");
    open_settings_section(&mut app, SettingsSection::AgentSlider);
    assert!(!app.state().slider_settings_ui().replace_confirming);
}
