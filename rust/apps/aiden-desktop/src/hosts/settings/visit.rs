//! One visit to Settings as the window sees it: arriving at a section, leaving, and whether a dialog
//! of the page is open.

use aiden_feature_scheduled::storage_page::StoragePageHost as _;
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;

use crate::app::App;

/// Settings shows `section`. The history entry follows the section on screen
/// (`navigate({ ...settingsLocation(next), replace: true })`), so a later jump back to the section
/// the entry was made for is still a move.
pub(crate) fn entered(app: &mut App, section: SettingsSection) {
    if section != SettingsSection::ScheduledTasks {
        app.scheduled.settings_state.leave();
    }
    if section != SettingsSection::AgentSlider {
        app.slider_settings_ui.replace_confirming = false;
    }
    if section != SettingsSection::OtherApps {
        app.scheduled.mcp.page.switch_failed = None;
    }
    if matches!(app.route(), Route::Settings { section: Some(shown) } if shown != section.id()) {
        app.replace_route_in_history(Route::Settings { section: Some(section.id().to_owned()) });
    }
}

/// The window shows something other than Settings.
pub(crate) fn left(app: &mut App) {
    aiden_feature_settings::leave_section(app);
    app.scheduled.settings_state.leave();
    app.slider_settings_ui.replace_confirming = false;
    app.scheduled.mcp.page.switch_failed = None;
}

/// Whether a dialog that Settings draws is open. A connection request shows over any page, and the
/// Bot pages open the connection setup too; the others only over their own.
pub(crate) fn modal_open(app: &App) -> bool {
    if app.settings_ui.remote.pairing_request_dialog.open || app.settings_ui.mcp.setup.is_some() {
        return true;
    }
    if app.environment_ui.workspace_settings_open {
        return true;
    }
    if !matches!(app.route(), Route::Settings { .. }) {
        return false;
    }
    let voice = &app.voice_ui;
    let on_page = match app.settings_ui.section {
        SettingsSection::Voice => {
            voice.voice_input.gemini_disclosure_open || voice.history.history_open || voice.history.confirm_off
        }
        SettingsSection::ScheduledTasks => {
            aiden_feature_scheduled::settings_page::removing_task(&app.scheduled.settings_state).is_some()
        }
        SettingsSection::Storage => app.storage_settings().preview.is_some(),
        SettingsSection::AgentSlider => app.slider_settings_ui.replace_confirming,
        _ => false,
    };
    on_page || app.settings_ui.modal_open()
}
