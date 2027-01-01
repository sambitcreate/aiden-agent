//! Settings core: the Settings map (sections, destinations, groups, pages, capability filter,
//! deep-link resolution and search), the copy tables, typed [`AppSettings`] that keeps unknown
//! keys, the `settings:set` patch parser, onboarding state, and the side-effect plan a saved
//! patch triggers. Headless: no Rune types.

#![forbid(unsafe_code)]

pub mod app_settings;
pub mod copy;
pub mod effects;
pub mod onboarding;
pub mod patch;
pub mod save_errors;
pub mod search;
pub mod search_rows;
pub mod section;
pub mod subparsers;

pub use app_settings::AppSettings;
pub use effects::{SettingsEffect, settings_application_effects};
pub use patch::{ParsedSettingsPatch, SettingsPatchError, parse_settings_patch};
pub use save_errors::{
    DEFAULT_SAVE_ERROR_TITLE, PARTIAL_APPLY_TITLE, SETTINGS_EFFECTS_FAILURE_MARKER, save_failure_message,
    settings_effects_failure_detail, settings_effects_failure_error,
};
pub use search::{
    NARROW_YOUR_SEARCH, SETTINGS_SEARCH_LIMIT, SettingsCapability, SettingsSearchEntry, SettingsSearchGroup,
    SettingsSearchIndex, SettingsSearchResults,
};
pub use section::{
    SETTINGS_DESTINATIONS, SETTINGS_GROUPS, SETTINGS_PAGES, SETTINGS_SECTIONS, SectionSet, SettingsCapabilities,
    SettingsGroup, SettingsPage, SettingsPageId, SettingsSection, V0_1_PORTED,
};
