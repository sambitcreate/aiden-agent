#![forbid(unsafe_code)]
//! Rune Browser feature: `BrowserPanel`, `BrowserRecordingCard`, `BrowserSettings`, and
//! `LinksSettings`.

pub mod annotation;
pub mod fault;
pub mod floating;
pub mod host;
mod more_menu;
pub mod panel;
pub mod recording;
pub mod residency;
pub mod settings;
mod start_page;

pub use host::{
    BrowserHost, BrowserPanelCommand, BrowserPanelVariant, BrowserUiState, browser_hold_notice,
    browser_recording_duration_label, browser_recording_size_label,
};
pub use panel::{
    BROWSER_ADDRESS_KEY, BROWSER_MORE_MENU_BTN_KEY, BROWSER_MORE_MENU_KEY, BROWSER_NEW_TAB_KEY,
    BROWSER_PROFILE_BTN_KEY, BROWSER_PROFILE_MENU_KEY, BROWSER_VIEWPORT_SLOT_KEY, browser_panel,
};
pub use recording::{BrowserRecordingRecap, RecordingPlayback, browser_recording_card};
pub use settings::{
    BROWSER_SETTINGS_DIALOG_KEY, BrowserLiveGuard, LINKS_SCROLL_GLIDE_MS, LINKS_SELECT_KEY, LINKS_SELECT_MENU_KEY,
    LinksAnchorController, SettingsAnchor, browser_settings_dialog, browser_settings_overlay, link_opening_label,
    links_settings, picked_live_guard,
};
