//! `SettingsHost`: what the Settings shell and its pages need from the app, and the UI state
//! they keep in it (docs/plans/rust-rune-port/settings.md 3.4).
//!
//! Writes go through the in-process settings service and answer at once (a failure is the
//! error message to show). The one asynchronous call is the native theme source: the host
//! starts it with [`SettingsHost::request_theme_source`] and reports the outcome with
//! [`crate::appearance::theme_source_finished`], so a superseded or refused mode behaves as the
//! React page's held promise does.

use aiden_core::Platform;
use aiden_json::Value;
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_keymap::{CommandCapability, CommandId};
use aiden_settings_core::section::SettingsLocation;
use aiden_settings_core::{AppSettings, SettingsCapabilities, SettingsSection};
use aiden_theme::{AppearanceConfig, AppearanceMode};
use aiden_ui::components::shell::{SidebarLimits, SplitView};
use aiden_ui::layers::LayerStack;
use aiden_updater::{
    AppUpdateCheckOutcome, AppUpdateRestartRefusal, AppUpdateRestartResult, AppUpdateSnapshot, UpdateCapabilities,
};
use rune::TextEdit;

use crate::Look;
use crate::appearance::AppearanceUi;
use crate::registry::PageRegistry;

/// `AnalyticsStatusView`: the usage-data setting as the analytics service reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageDataStatus {
    pub enabled: bool,
    /// `DO_NOT_TRACK` or `AIDEN_ANALYTICS` turned it off.
    pub env_disabled: bool,
    /// This build carries the analytics key.
    pub has_key: bool,
    /// The one-time notice has not been answered.
    pub notice_pending: bool,
}

impl UsageDataStatus {
    /// What the switch shows: on only when enabled and not turned off by the environment.
    pub const fn shown_enabled(self) -> bool {
        self.enabled && !self.env_disabled
    }
}

/// A global shortcut's registration (`snapshot.global[].state`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum GlobalShortcutState {
    Active,
    Unavailable(Option<String>),
    #[default]
    Off,
}

/// `app:getInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    /// `"development"` or `"production"`.
    pub environment: String,
}

/// `app:getInfo` as the About page sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum AppInfoState {
    #[default]
    Loading,
    Failed,
    Ready(AppInfo),
}

/// The sidebar's stored view (`SidebarView`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SidebarView {
    #[default]
    Projects,
    Recent,
    Inbox,
}

impl SidebarView {
    /// The stored string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Projects => "projects",
            Self::Recent => "recent",
            Self::Inbox => "inbox",
        }
    }
}

/// Which Settings select menu is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenSelect {
    WorkDetails,
    CollapseTiming,
    BusySend,
}

/// The About page's local state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AboutUi {
    /// `showingOnboarding`.
    pub showing_onboarding: bool,
    /// `updateActionBusy`.
    pub update_busy: bool,
}

/// Every Settings surface's UI state, kept in the host.
#[derive(Debug, Clone)]
pub struct SettingsUi {
    /// The open section (the route's `section`).
    pub section: SettingsSection,
    /// The sidebar search.
    pub search: TextEdit,
    pub search_focused: bool,
    /// The shell's split view (272, 236–340) and its layer stack.
    pub split: SplitView,
    pub layers: LayerStack,
    /// A pending anchor scroll (`aidenSettingsAnchor`).
    pub anchor: Option<i64>,
    pub appearance: AppearanceUi,
    pub about: AboutUi,
    /// The Keyboard shortcuts search.
    pub shortcut_search: TextEdit,
    pub shortcut_search_focused: bool,
    pub open_select: Option<OpenSelect>,
    pub select_highlight: Option<usize>,
}

impl SettingsUi {
    /// Settings opened at `section` in a window `viewport_w` wide.
    pub fn new(section: SettingsSection, viewport_w: f32) -> Self {
        Self::with_sidebar(section, viewport_w, false, f32::NAN)
    }

    /// Settings opened at `section` reusing the chat sidebar's `collapsed` flag and `width`.
    pub fn with_sidebar(section: SettingsSection, viewport_w: f32, collapsed: bool, width: f32) -> Self {
        Self {
            section,
            search: TextEdit::new(""),
            search_focused: false,
            split: SplitView::with_limits(SidebarLimits::APP, collapsed, width, viewport_w),
            layers: LayerStack::default(),
            anchor: None,
            appearance: AppearanceUi::default(),
            about: AboutUi::default(),
            shortcut_search: TextEdit::new(""),
            shortcut_search_focused: false,
            open_select: None,
            select_highlight: None,
        }
    }
}

impl Default for SettingsUi {
    fn default() -> Self {
        Self::new(SettingsSection::Providers, 1280.0)
    }
}

/// What the Settings shell and its ported pages need from the app.
pub trait SettingsHost: AppEnv + AppFeedback + AppOverlays {
    fn settings_ui(&self) -> &SettingsUi;
    fn settings_ui_mut(&mut self) -> &mut SettingsUi;
    /// The palette, type scale and motion Settings renders with.
    fn settings_look(&self) -> Look;
    /// What this host offers (`ported` hides unported pages, D10).
    fn settings_capabilities(&self) -> SettingsCapabilities;
    /// The window width (the split view's compact breakpoint).
    fn viewport_width(&self) -> f32 {
        1280.0
    }
    /// Back to app: leave Settings in one step (`router.history.back()`).
    fn leave_settings(&mut self, tx: &mut rune::Tx);
    /// Whether there is history behind and ahead (`HistoryNavButtons`' disabled state).
    fn history(&self) -> (bool, bool) {
        (false, false)
    }
    /// Go back (`-1`) or forward (`1`) in the app's history.
    fn traverse(&mut self, _direction: i32, _tx: &mut rune::Tx) {}
    /// The app icon image (`resources/app-icon.png`, About's `<img className="size-16">`),
    /// decoded by the app. `None` draws the monochrome Aiden mark instead.
    fn app_icon(&self) -> Option<rune::Pixels> {
        None
    }
    /// Settings moved to a section (`navigate(settingsLocation(..))`).
    fn settings_navigated(&mut self, _location: SettingsLocation) {}
    /// Persists a sidebar split preference (`aiden-agent.sidebar-width`,
    /// `aiden-agent.sidebar-collapsed`), sharing the chat shell's storage keys so resizing
    /// either route updates both.
    fn persist_sidebar(&mut self, _key: &str, _value: String) {}
    /// Pages other features draw (Providers), mounted by the app.
    fn page_registry(&self) -> Option<&PageRegistry<Self>>
    where
        Self: Sized,
    {
        None
    }

    // `settings:get` / `settings:set`.
    /// The saved settings; `None` while they load.
    fn app_settings(&self) -> Option<&AppSettings>;
    /// `settings:set`: saves a patch (validated by the service); the error is its message.
    fn save_settings(&mut self, patch: &Value) -> Result<(), String>;

    // Appearance.
    /// The live appearance (`settings:getAppearanceState`); `None` until it loads.
    fn appearance_config(&self) -> Option<&AppearanceConfig>;
    /// Applies a config to every window at once (`settings:previewAppearance`).
    fn preview_appearance(&mut self, config: &AppearanceConfig);
    /// Persists a config (`settings:set { appearance }`).
    fn save_appearance(&mut self, config: &AppearanceConfig) -> Result<(), String>;
    /// The system's dark look (`nativeTheme.shouldUseDarkColors`).
    fn system_dark(&self) -> bool;
    /// Starts `nativeTheme.setThemeSource(mode)`; the host reports the outcome with
    /// [`crate::appearance::theme_source_finished`].
    fn request_theme_source(&mut self, mode: AppearanceMode);
    /// `showsBotToolActivity` before the person chooses: some Bot was set to Detailed.
    fn bots_detailed_activity(&self) -> bool {
        false
    }
    /// The sidebar's stored view.
    fn sidebar_view(&self) -> SidebarView;
    fn set_sidebar_view(&mut self, view: SidebarView);

    // Approvals.
    /// Some connected model can chat (`providers.filter(isUsable)`); `None` while providers load.
    fn usable_model(&self) -> Option<bool>;

    // Keyboard shortcuts.
    /// The effective chord for a command (`snapshot.effective[id]`).
    fn effective_binding(&self, id: CommandId) -> Option<String> {
        aiden_keymap::command(id).default_binding.map(str::to_owned)
    }
    /// The person changed this command's binding (`id in overrides.commands`).
    fn binding_overridden(&self, _id: CommandId) -> bool {
        false
    }
    /// A global shortcut's registration.
    fn global_shortcut_state(&self, _id: CommandId) -> GlobalShortcutState {
        GlobalShortcutState::Off
    }
    /// An app capability a command can require.
    fn command_capability(&self, _capability: CommandCapability) -> bool {
        false
    }

    // About.
    fn app_info(&self) -> AppInfoState;
    fn update_snapshot(&self) -> AppUpdateSnapshot {
        aiden_updater::IDLE_APP_UPDATE_SNAPSHOT
    }
    fn update_capabilities(&self) -> UpdateCapabilities {
        UpdateCapabilities::v0_1(self.platform())
    }
    /// `appUpdates:check` (a manual check).
    fn check_for_updates(&mut self) -> Result<AppUpdateCheckOutcome, String>;
    /// `appUpdates:restart`: v0.1 builds cannot restart into an update.
    fn restart_to_update(&mut self) -> Result<AppUpdateRestartResult, String> {
        Ok(AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable))
    }
    /// Opens an external URL through the `aiden_core::Opener` seam.
    fn open_external(&mut self, url: &str) -> Result<(), String>;
    /// `app:setOnboardingOutcome("incomplete")` and show onboarding.
    fn reopen_onboarding(&mut self) -> Result<(), String>;
    /// `analytics:status`; `None` until it loads or when it failed.
    fn usage_data_status(&self) -> Option<UsageDataStatus>;
    /// `analytics:setEnabled`.
    fn set_usage_data_enabled(&mut self, enabled: bool) -> Result<(), String>;
}

/// The local computer's noun for this host (`localComputerNoun`).
pub fn computer_noun<H: AppEnv + ?Sized>(host: &H) -> &'static str {
    aiden_settings_core::copy::local_computer_noun(host.platform())
}

/// The platform a host runs on, for copy that names it.
pub fn platform<H: AppEnv + ?Sized>(host: &H) -> Platform {
    host.platform()
}

/// Effective content width outside the Settings sidebar (0 when compact `<700` or collapsed).
pub fn content_width<H: SettingsHost + ?Sized>(host: &H) -> f32 {
    let vw = host.viewport_width();
    let ui = host.settings_ui();
    let reserved = if vw < 700.0 || ui.split.state().collapsed { 0.0 } else { ui.split.state().rendered_width() };
    (vw - reserved).max(0.0)
}

/// Whether Settings content sits at or below the `540px` responsive stack/reflow breakpoint.
pub fn is_narrow_content<H: SettingsHost + ?Sized>(host: &H) -> bool {
    content_width(host) <= 540.0
}
