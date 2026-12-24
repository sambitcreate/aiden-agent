//! One visit to Settings as the window sees it: arriving at a section, leaving, and whether a dialog
//! of the page is open.

use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;

use crate::app::App;

/// Settings shows `section`. The history entry follows the section on screen
/// (`navigate({ ...settingsLocation(next), replace: true })`), so a later jump back to the section
/// the entry was made for is still a move.
pub(crate) fn entered(app: &mut App, section: SettingsSection) {
    if section != SettingsSection::ScheduledTasks {
        forget_scheduled_failure(app);
    }
    if matches!(app.route(), Route::Settings { section: Some(shown) } if shown != section.id()) {
        app.replace_route_in_history(Route::Settings { section: Some(section.id().to_owned()) });
    }
}

/// The window shows something other than Settings.
pub(crate) fn left(app: &mut App) {
    aiden_feature_settings::leave_section(app);
    forget_scheduled_failure(app);
}

/// The Scheduled tasks page's banner and its empty-timezone line end with the page.
fn forget_scheduled_failure(app: &mut App) {
    app.scheduled.settings_state.save_error = None;
    app.scheduled.settings_state.timezone_empty = false;
}

/// Whether a dialog that Settings draws is open. A connection request shows over any page; the
/// others only over their own.
pub(crate) fn modal_open(app: &App) -> bool {
    if app.settings_ui.remote.pairing_request_dialog.open {
        return true;
    }
    if app.environment_ui.workspace_settings_open {
        return true;
    }
    if !matches!(app.route(), Route::Settings { .. }) {
        return false;
    }
    let voice = &app.voice_ui;
    app.settings_ui.modal_open()
        || app.settings_ui.section == SettingsSection::Voice
            && (voice.voice_input.gemini_disclosure_open
                || voice.local_voice.manager_open
                || voice.history.history_open
                || voice.history.confirm_off)
}
