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
use aiden_ui::components::overlay::DialogState;
use aiden_ui::components::shell::{SidebarLimits, SplitView};
use aiden_ui::layers::LayerStack;
use aiden_updater::{
    AppUpdateCheckOutcome, AppUpdateRestartRefusal, AppUpdateRestartResult, AppUpdateSnapshot, UpdateCapabilities,
};
use rune::{TextEdit, Tx};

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

/// The bounded local diagnostics the About page reports (`DiagnosticSupportStatusView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticsStatusView {
    pub retained_bytes: u64,
    pub file_count: usize,
    pub oldest_at: Option<String>,
    pub sink_failed: bool,
    pub dropped_writes: u64,
    /// Damaged chat files set aside unchanged (`quarantinedChats`).
    pub quarantined_chats: u64,
    /// Local crash capture is on until the app restarts (`diagnosticMode.enabled`).
    pub crash_capture_active: bool,
    /// Crash dumps kept on this device (`diagnosticMode.crashDumpCount`).
    pub crash_dump_count: usize,
}

/// Which diagnostics action is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticsAction {
    Reveal,
    Export,
    Delete,
    /// Turning on crash capture.
    Mode,
}

/// A keybinding mutation started by the Keyboard shortcuts editor (`KeybindingMutation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutMutation {
    SetBinding {
        command_id: CommandId,
        binding: Option<String>,
    },
    SetDisabled {
        command_id: CommandId,
        disabled: bool,
    },
    /// `{ commandId, binding, replace: true }`: take the chord from the command that owns it.
    Replace {
        command_id: CommandId,
        binding: String,
    },
    /// `{ commandId, reset: true }`.
    Reset {
        command_id: CommandId,
    },
}

/// The Keyboard shortcuts editor's transient UI state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShortcutEditorUi {
    /// Command currently recording a new shortcut.
    pub recording: Option<CommandId>,
    /// Whether a shortcut save is currently in flight (subsequent presses are ignored).
    pub saving: bool,
    /// Last save error shown inline.
    pub error: Option<String>,
    /// The chord a refused save wanted, while its error names the command that owns it
    /// (`pendingReplacement`, offered as "Replace existing shortcut").
    pub pending_replacement: Option<(CommandId, String)>,
    /// The mutation being saved, for its toast and a refused chord's replacement offer.
    pub in_flight: Option<ShortcutMutation>,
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
    BrowserLinkOpening,
    BusySend,
    InlineVisuals,
    QuickChatDefaultPersistence,
}

/// The About page's local state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AboutUi {
    /// `showingOnboarding`.
    pub showing_onboarding: bool,
    /// `updateActionBusy`.
    pub update_busy: bool,
    /// The last diagnostics status the host read (`None` while checking or unsupported).
    pub diagnostics_status: Option<DiagnosticsStatusView>,
    /// The status read failed.
    pub diagnostics_load_failed: bool,
    /// The diagnostics action in flight.
    pub diagnostics_action: Option<DiagnosticsAction>,
    /// The delete confirmation (`AlertDialog`).
    pub diagnostics_delete: DialogState,
    /// "Enable local crash capture?" is open.
    pub diagnostics_crash: DialogState,
    /// The Crash capture InfoHint is open.
    pub crash_hint_open: bool,
    /// `confirmReset`: "Reset profile, providers and preferences?" is open.
    pub reset: DialogState,
    /// `resetting`: the data is cleared and the app is on its way to a restart.
    pub resetting: bool,
    /// `resetError`, shown in the confirmation.
    pub reset_error: Option<String>,
    /// The "What’s sent" sheet (`UsageDataSheet`).
    pub usage_sheet_open: bool,
}

/// A workspace the Memory page can list facts for (`workspaceChoices` + the No workspace home).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryWorkspaceView {
    /// Workspace id.
    pub id: String,
    /// The name shown in the page.
    pub name: String,
}

/// One row of the Memory page's Workspaces group (`workspaces:list` + `memoryEnabled`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryWorkspaceSwitchView {
    /// Workspace id.
    pub id: String,
    /// The workspace's name.
    pub name: String,
    /// `workspace.memoryEnabled !== false`.
    pub memory_enabled: bool,
}

/// One fact the Memory page lists (`WorkspaceMemoryFactView`).
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryFactView {
    /// Fact id.
    pub id: String,
    /// The fact text.
    pub text: String,
    /// `you` or `aiden`.
    pub saved_by: String,
    /// Last change (epoch ms).
    pub updated_at: i64,
    /// Always included in the workspace's chats.
    pub always_on: bool,
    /// Expiry (epoch ms).
    pub expires_at: Option<i64>,
}

/// A fact awaiting the permanent-delete confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryDeleteTarget {
    /// The workspace whose scope holds the fact.
    pub workspace_id: String,
    /// The fact id.
    pub fact_id: String,
    /// The fact text shown in the confirmation.
    pub text: String,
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
    /// The row a search jumped to, lit for a moment.
    pub reveal: crate::reveal::Reveal,
    pub appearance: AppearanceUi,
    pub about: AboutUi,
    /// The Keyboard shortcuts search.
    pub shortcut_search: TextEdit,
    pub shortcut_search_focused: bool,
    /// The Keyboard shortcuts keybinding editor state.
    pub shortcut_editor: ShortcutEditorUi,
    pub open_select: Option<OpenSelect>,
    pub select_highlight: Option<usize>,
    /// The Memory page's selected workspace.
    pub memory_workspace: Option<String>,
    /// The Memory page's pending permanent delete.
    pub memory_pending_delete: Option<MemoryDeleteTarget>,
    /// The Memory page's workspace `Select` is open.
    pub memory_workspace_menu_open: bool,
    /// The Memory page's "About turning memory off" hint is open.
    pub memory_global_hint_open: bool,
    /// The Memory page's "About workspace memory" hint is open.
    pub memory_workspaces_hint_open: bool,
    /// The Approvals page's Approval model `Select` is open.
    pub approval_model_menu_open: bool,
    /// Highlighted item in the Approval model `Select` menu.
    pub approval_model_menu_highlight: Option<usize>,
    /// Settings → Approvals rules page UI state.
    pub approval_rules: crate::approval_rules::ApprovalRulesUi,
    /// Settings → Approvals → Controls in chat UI state.
    pub app_controls: crate::app_controls::AppControlSettingsUi,
    /// Settings → Context & Limits UI state.
    pub limits: crate::limits::LimitsUi,
    /// Settings → Connections → Remote Access UI state.
    pub remote: crate::remote_access::RemoteAccessUi,
    /// Settings → Skills UI state.
    pub skills: crate::skills::SkillsUi,
    /// Settings → Connectors (MCP) UI state.
    pub mcp: crate::mcp::McpSettingsUi,
    /// Settings → Web Search UI state.
    pub web_search: crate::web_search::WebSearchUi,
    /// Settings → Hooks UI state.
    pub hooks: crate::hooks::HooksSettingsUi,
    /// Settings → Computers & VMs → Computer Use UI state.
    pub computer_use: crate::computer_use::ComputerUseSettingsUi,
    /// Settings → Computers & VMs → Bot computers UI state.
    pub bot_computers: crate::bot_computers::BotComputersSettingsUi,
    /// Settings → Subagents (Models & Scope, Agents, Watchdog & Verification) UI state.
    pub subagents: crate::subagents::SubagentsSettingsUi,
    /// Settings → Connections → Telegram UI state.
    pub telegram: crate::telegram::TelegramSettingsUi,
    /// Settings → Image Generation UI state.
    pub image_generation: crate::image_generation::ImageGenerationSettingsUi,
    /// NOTE(S-final3): the sidebar update banner's local state (`UpdateReadyBanner`).
    pub update_banner: crate::update_banner::UpdateBannerUi,
    /// NOTE(W3-3): persistent manual update progress toast / titlebar pill state machine.
    pub update_watch: aiden_updater::UpdateWatch,
    /// NOTE(W3-3): post-upgrade *What's New* modal state.
    pub whats_new: crate::whats_new_dialog::WhatsNewUi,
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
            reveal: crate::reveal::Reveal::default(),
            appearance: AppearanceUi::default(),
            about: AboutUi::default(),
            shortcut_search: TextEdit::new(""),
            shortcut_search_focused: false,
            shortcut_editor: ShortcutEditorUi::default(),
            open_select: None,
            select_highlight: None,
            memory_workspace: None,
            memory_pending_delete: None,
            memory_workspace_menu_open: false,
            memory_global_hint_open: false,
            memory_workspaces_hint_open: false,
            approval_model_menu_open: false,
            approval_model_menu_highlight: None,
            approval_rules: crate::approval_rules::ApprovalRulesUi::default(),
            app_controls: crate::app_controls::AppControlSettingsUi::default(),
            limits: crate::limits::LimitsUi::default(),
            remote: crate::remote_access::RemoteAccessUi::default(),
            skills: crate::skills::SkillsUi::default(),
            mcp: crate::mcp::McpSettingsUi::default(),
            web_search: crate::web_search::WebSearchUi::default(),
            hooks: crate::hooks::HooksSettingsUi::default(),
            computer_use: crate::computer_use::ComputerUseSettingsUi::default(),
            bot_computers: crate::bot_computers::BotComputersSettingsUi::default(),
            subagents: crate::subagents::SubagentsSettingsUi::default(),
            telegram: crate::telegram::TelegramSettingsUi::default(),
            image_generation: crate::image_generation::ImageGenerationSettingsUi::default(),
            update_banner: crate::update_banner::UpdateBannerUi::default(),
            update_watch: aiden_updater::UpdateWatch::default(),
            whats_new: crate::whats_new_dialog::WhatsNewUi::default(),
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
    /// Look adapted directly for the active frame's `Cx::system_contrast()` and `Cx::render_tier()`,
    /// so forced-colors `Some(sc) -> None` transitions update on the same frame without waiting for `poll`.
    fn settings_look_for_cx(
        &self,
        system_contrast: Option<rune::SystemContrast>,
        render_tier: Option<rune::RenderTier>,
    ) -> Look {
        self.settings_look().with_system_and_tier(system_contrast, render_tier)
    }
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
    /// The workspaces the Memory page can show facts for.
    fn memory_workspaces(&self) -> Vec<MemoryWorkspaceView> {
        Vec::new()
    }
    /// The active, unexpired facts a chat in `workspace_id` can recall (`workspaces:memoryFacts`).
    fn memory_facts(&self, _workspace_id: &str) -> Result<Vec<MemoryFactView>, String> {
        Ok(Vec::new())
    }
    /// Every workspace with its memory switch (`MemorySettings`' Workspaces group).
    fn memory_workspace_switches(&self) -> Vec<MemoryWorkspaceSwitchView> {
        Vec::new()
    }
    /// Saves one workspace's `memoryEnabled` (`workspacesApi.update(id, { memoryEnabled })`).
    fn set_workspace_memory_enabled(&mut self, _workspace_id: &str, _enabled: bool) -> Result<(), String> {
        Err("Couldn't update workspace memory.".to_owned())
    }
    /// Deletes one fact for good (`workspaces:deleteMemoryFact`).
    fn delete_memory_fact(&mut self, _workspace_id: &str, _fact_id: &str) -> Result<bool, String> {
        Ok(false)
    }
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
    /// Whether the Inbox (Beta) sidebar view radio is offered in Appearance -> Sidebar (v0.2).
    fn sidebar_inbox_enabled(&self) -> bool {
        false
    }
    /// Whether the app icon shows the Inbox's Needs you count (`useInboxDockBadge().enabled`,
    /// stored `dockBadge`, on by default).
    fn inbox_dock_badge(&self) -> bool {
        true
    }
    /// `useInboxDockBadge().setEnabled`.
    fn set_inbox_dock_badge(&mut self, _enabled: bool) {}

    // Approvals.
    /// Some connected model can chat (`providers.filter(isUsable)`); `None` while providers load.
    fn usable_model(&self) -> Option<bool>;
    /// Usable `(provider_id, provider_label, model_id)` choices for Settings → Approvals → Approval model.
    fn approval_model_choices(&self) -> Vec<(String, String, String)> {
        Vec::new()
    }

    // Keyboard shortcuts.
    /// The effective chord for a command (`snapshot.effective[id]`).
    fn effective_binding(&self, id: CommandId) -> Option<String> {
        aiden_keymap::command(id).default_binding.map(str::to_owned)
    }
    /// The person changed this command's binding (`id in overrides.commands`).
    fn binding_overridden(&self, _id: CommandId) -> bool {
        false
    }
    /// The chord an override keeps while the command is disabled
    /// (`snapshot.overrides.commands[id].binding`).
    fn retained_binding(&self, _id: CommandId) -> Option<String> {
        None
    }
    /// A global shortcut's registration.
    fn global_shortcut_state(&self, _id: CommandId) -> GlobalShortcutState {
        GlobalShortcutState::Off
    }
    /// An app capability a command can require.
    fn command_capability(&self, _capability: CommandCapability) -> bool {
        false
    }
    /// Starts a keybinding mutation (`shortcut:set`). Return `None` when the save is in flight
    /// (finish later with `shortcuts::finish_mutation`), or `Some(result)` when synchronous.
    fn start_shortcut_mutation(&mut self, _mutation: ShortcutMutation) -> Option<Result<(), String>> {
        Some(Ok(()))
    }
    /// Tells the host whether the shortcut recorder is actively capturing keys (`shortcut:setRecording`).
    /// While `true`, global shortcuts are suspended so the user can record them.
    fn set_shortcut_recording(&mut self, _recording: bool) {}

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
    /// Non-blocking `appUpdates:check`: returns `None` when a background check is in flight
    /// (the host settles via [`crate::about::finish_update_check`]), or `Some(result)` when
    /// synchronous. Defaults to [`Self::check_for_updates`].
    fn start_update_check(&mut self) -> Option<Result<AppUpdateCheckOutcome, String>> {
        Some(self.check_for_updates())
    }
    /// `appUpdates:restart`: v0.1 builds cannot restart into an update.
    fn restart_to_update(&mut self) -> Result<AppUpdateRestartResult, String> {
        Ok(AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable))
    }
    /// Non-blocking `appUpdates:restart`: returns `None` when a privileged install (e.g. Linux
    /// DEB/RPM `pkexec`) is running off the UI thread (settling later via
    /// [`crate::about::finish_restart_to_update`] / [`crate::update_banner::finish_restart`]), or
    /// `Some(result)` when immediate. Defaults to [`Self::restart_to_update`].
    fn start_restart_to_update(&mut self) -> Option<Result<AppUpdateRestartResult, String>> {
        Some(self.restart_to_update())
    }
    /// Opens an external URL through the `aiden_core::Opener` seam.
    fn open_external(&mut self, url: &str) -> Result<(), String>;
    /// `app:setOnboardingOutcome("incomplete")` and show onboarding.
    fn reopen_onboarding(&mut self) -> Result<(), String>;

    /// `app:resetOnboarding`: clears the setup and restarts into onboarding. `Ok(true)` once the
    /// host has taken it on; a host that first asks about unsaved work reports a refusal later
    /// through [`crate::about::reset_failed`]. `Ok(false)` when the app will not restart.
    ///
    /// # Errors
    /// What to tell the person.
    fn reset_onboarding(&mut self, _tx: &mut Tx) -> Result<bool, String> {
        Err(crate::about::copy::RESET_FAILED.to_owned())
    }
    /// `analytics:status`; `None` until it loads or when it failed.
    fn usage_data_status(&self) -> Option<UsageDataStatus>;
    /// `analytics:setEnabled`.
    fn set_usage_data_enabled(&mut self, enabled: bool) -> Result<(), String>;

    /// Whether this host has a bounded local diagnostics journal (Settings → About Diagnostics).
    fn diagnostics_supported(&self) -> bool {
        false
    }

    /// The last diagnostics status the host read.
    fn diagnostics_status(&self) -> Option<DiagnosticsStatusView> {
        None
    }

    /// The status read failed.
    fn diagnostics_load_failed(&self) -> bool {
        false
    }

    /// Re-read the diagnostics status after loading or an action.
    fn refresh_diagnostics(&mut self) {}

    /// Reveal the diagnostics folder.
    fn reveal_diagnostics(&mut self) -> Result<(), String> {
        Err("Diagnostics are unavailable.".to_owned())
    }

    /// Build the privacy-safe export at `destination`.
    fn export_diagnostics(&mut self, _destination: &std::path::Path) -> Result<(), String> {
        Err("Diagnostics are unavailable.".to_owned())
    }

    /// Delete local diagnostic data only.
    fn delete_diagnostics(&mut self) -> Result<(), String> {
        Err("Diagnostics are unavailable.".to_owned())
    }

    /// `diagnostics:mode-enable`: record crashes on this device until the app restarts.
    fn enable_crash_capture(&mut self) -> Result<(), String> {
        Err("Diagnostics are unavailable.".to_owned())
    }

    /// The window height for the About page's dialogs.
    fn settings_viewport_height(&self) -> f32 {
        800.0
    }

    /// Whether this window launched with the desktop's own system title bar (`windowChrome === "system"`).
    /// Used by Appearance → Window on Linux to decide the initial switch state and restart hint.
    fn uses_system_title_bar_chrome(&self) -> bool {
        self.platform() != Platform::MacOs
    }

    /// Optional dev/experimental Windfoil text renderer selector (`W5B-4`).
    ///
    /// Returns `None` by default so production and parity Appearance pages stay unchanged; hosts
    /// that opt in (via `AIDEN_DEV_TEXT_RENDERER=1` / `AIDEN_EXPERIMENTAL_TEXT_RENDERER`) return
    /// `Some(current_pref)`.
    fn experimental_text_renderer(&self) -> Option<aiden_ui::platform::TextRendererPref> {
        None
    }

    /// Updates the optional dev/experimental Windfoil text renderer selection (`W5B-4`).
    fn set_experimental_text_renderer(&mut self, _pref: aiden_ui::platform::TextRendererPref) {}

    // ---- Remote Access (Settings → Connections) ----

    /// Latest `remote:get` snapshot, or an error if the load failed.
    fn remote_access_snapshot(&self) -> Option<Result<crate::remote_access::RemoteSettingsSnapshot, String>> {
        None
    }
    /// Re-reads `remote:get` so the next [`Self::remote_access_snapshot`] is current (the live
    /// poll calls it). Hosts without Remote Access keep the default no-op.
    fn remote_refresh(&mut self) {}
    /// Whether the initial `remote:get` snapshot is still loading.
    fn remote_access_loading(&self) -> bool {
        false
    }
    /// Whether the host supports Bots (`capabilities.bots`, affects Phone setup copy).
    fn remote_access_bots_enabled(&self) -> bool {
        false
    }
    /// Current wall clock in epoch milliseconds for pairing countdowns & device active window.
    fn remote_now_ms(&self) -> i64 {
        self.now_ms()
    }
    /// `remote:beginPairing`.
    fn remote_begin_pairing(
        &mut self,
        _transport: crate::remote_access::RemotePairingTransport,
    ) -> Result<crate::remote_access::RemoteBeginPairingResult, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:setupPairing`.
    fn remote_setup_pairing(
        &mut self,
        _transport: crate::remote_access::RemotePairingTransport,
        _review: &crate::remote_access::RemoteSetupReview,
    ) -> Result<crate::remote_access::RemoteBeginPairingResult, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:closePairing`.
    fn remote_close_pairing(&mut self, _session_id: &str) -> Result<bool, String> {
        Ok(true)
    }
    /// `remote:setEnabled`.
    fn remote_set_enabled(&mut self, _enabled: bool) -> Result<crate::remote_access::RemoteSettingsSnapshot, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:setDisplayName`.
    fn remote_set_display_name(&mut self, _name: &str) -> Result<crate::remote_access::RemoteSettingsSnapshot, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:setConnectionMode`.
    fn remote_set_connection_mode(
        &mut self,
        _mode: crate::remote_access::RemoteConnectionMode,
    ) -> Result<crate::remote_access::RemoteSettingsSnapshot, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:setAcceptPairingRequests`.
    fn remote_set_accept_pairing_requests(
        &mut self,
        _accept: bool,
    ) -> Result<crate::remote_access::RemoteSettingsSnapshot, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:revokeDevice`.
    fn remote_revoke_device(
        &mut self,
        _device_id: &str,
    ) -> Result<crate::remote_access::RemoteSettingsSnapshot, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:addApprovedRoot`.
    fn remote_add_approved_root(&mut self) -> Result<crate::remote_access::RemoteSettingsSnapshot, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:addApprovedRoot`'s native folder picker: the desktop opens the dialog and answers
    /// through the callback. `false` means this host has no picker.
    fn remote_add_approved_root_dialog(&mut self, _tx: &mut rune::Tx) -> bool {
        false
    }
    /// `remote:removeApprovedRoot`.
    fn remote_remove_approved_root(
        &mut self,
        _root_id: &str,
    ) -> Result<crate::remote_access::RemoteSettingsSnapshot, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:moveToAvailablePort`.
    fn remote_move_to_available_port(&mut self) -> Result<crate::remote_access::RemoteSettingsSnapshot, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:tailscaleConnect`.
    fn remote_connect_tailscale(&mut self) -> Result<crate::remote_access::RemoteSettingsSnapshot, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:tailscaleDisconnect`.
    fn remote_disconnect_tailscale(&mut self) -> Result<crate::remote_access::RemoteSettingsSnapshot, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:tailscaleReviewTakeover`.
    fn remote_review_tailscale_takeover(&mut self) -> Result<crate::remote_access::RemoteTakeoverReview, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:tailscaleTakeOver`.
    fn remote_take_over_tailscale(
        &mut self,
        _token: &str,
    ) -> Result<crate::remote_access::RemoteSettingsSnapshot, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// `remote:tailscaleReconcile`.
    fn remote_reconcile_tailscale(&mut self) -> Result<crate::remote_access::RemoteSettingsSnapshot, String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// Pending connection requests for the app-wide approval sheet
    /// (`remote:listPairingRequests`).
    fn remote_pairing_requests(&self) -> Vec<crate::remote_access::RemotePairingRequestPrompt> {
        Vec::new()
    }
    /// `remote:respondPairingRequest`.
    fn remote_respond_pairing_request(&mut self, _request_id: &str, _allow: bool) -> Result<(), String> {
        Err("Remote Access is unavailable.".to_owned())
    }
    /// Copies text to the clipboard (setup code / computer address).
    fn remote_copy_to_clipboard(&mut self, text: &str, tx: &mut rune::Tx) -> Result<(), String> {
        let _ = (text, tx);
        Ok(())
    }

    // ---- Paired computers (Settings → Connections → Control other devices) ----

    /// `remote:peersList`.
    fn peer_hosts_list(&self) -> Result<Vec<aiden_peer::types::PeerHostView>, String> {
        Ok(Vec::new())
    }
    /// Whether the paired-computers list is currently loading.
    fn peer_hosts_loading(&self) -> bool {
        false
    }
    /// `remote:peersStatuses`.
    fn peer_hosts_statuses(&self) -> Vec<aiden_peer::types::PeerHostStatus> {
        Vec::new()
    }
    /// Latest LAN/Tailscale discovery snapshot.
    fn peer_hosts_discovery(&self) -> aiden_peer::types::PeerDiscoveryState {
        aiden_peer::types::PeerDiscoveryState { scanning: false, devices: Vec::new(), tailscale: None }
    }
    /// Re-reads the paired-computers list (e.g. "Try again" after a load error).
    fn peer_hosts_refresh(&mut self) {}
    /// Refreshes LAN/Tailscale discovery inside the Add device sheet.
    fn peer_hosts_refresh_discovery(&mut self) {}
    /// Stops the scan when the Add device sheet closes (`remote:peerDiscoveryStop`).
    fn peer_hosts_stop_discovery(&mut self) {}
    /// `remote:peersSetEnabled`.
    fn peer_host_set_enabled(&mut self, _host_id: &str, _enabled: bool) -> Result<(), String> {
        Err("Paired computers are unavailable.".to_owned())
    }
    /// `remote:peersReconnect`.
    fn peer_host_reconnect(&mut self, _host_id: &str) -> Result<(), String> {
        Err("Paired computers are unavailable.".to_owned())
    }
    /// `remote:peersRename`.
    fn peer_host_rename(&mut self, _host_id: &str, _name: &str) -> Result<(), String> {
        Err("Paired computers are unavailable.".to_owned())
    }
    /// `remote:peersRemove`.
    fn peer_host_remove(&mut self, _host_id: &str) -> Result<(), String> {
        Err("Paired computers are unavailable.".to_owned())
    }
    /// `remote:peersRemoveRoute`.
    fn peer_host_remove_route(&mut self, _host_id: &str, _route_id: &str) -> Result<(), String> {
        Err("Paired computers are unavailable.".to_owned())
    }
    /// `remote:peersRestoreRoutes`.
    fn peer_host_restore_routes(&mut self, _host_id: &str) -> Result<(), String> {
        Err("Paired computers are unavailable.".to_owned())
    }
    /// `remote:peersPairSetupCode`.
    fn peer_pair_setup_code(
        &mut self,
        _address: Option<&str>,
        _device_id: Option<&str>,
        _code: &str,
        _replace_host_id: Option<&str>,
        _attempt_id: &str,
    ) -> aiden_peer::types::PeerPairingResult {
        aiden_peer::types::PeerPairingResult::err(aiden_peer::types::PeerPairingFailure::Failed {
            message: "Paired computers are unavailable.".to_owned(),
        })
    }
    /// `remote:peersPairLink`.
    fn peer_pair_link(
        &mut self,
        _link: &str,
        _replace_host_id: Option<&str>,
        _attempt_id: &str,
    ) -> aiden_peer::types::PeerPairingResult {
        aiden_peer::types::PeerPairingResult::err(aiden_peer::types::PeerPairingFailure::Failed {
            message: "Paired computers are unavailable.".to_owned(),
        })
    }
    /// `remote:peersPairRequest`.
    fn peer_pair_request(
        &mut self,
        _device_id: &str,
        _replace_host_id: Option<&str>,
        _attempt_id: &str,
    ) -> aiden_peer::types::PeerPairingResult {
        aiden_peer::types::PeerPairingResult::err(aiden_peer::types::PeerPairingFailure::Failed {
            message: "Paired computers are unavailable.".to_owned(),
        })
    }
    /// `remote:peersCancelPairing`.
    fn peer_pair_cancel(&mut self, _attempt_id: &str) {}
    /// Starts a pairing in the background and returns `true`; its progress and result come back
    /// through [`crate::remote_access::peer_hosts::apply_peer_pairing_event`]. The default
    /// returns `false`, so the sheet settles the attempt synchronously through `peer_pair_*`.
    fn peer_pair_begin(&mut self, _begin: crate::remote_access::peer_hosts::PeerPairBegin, _attempt_id: &str) -> bool {
        false
    }
    /// Configured skills (`skills:list`).
    fn configured_skills(&self) -> Vec<crate::skills::ConfiguredSkillView> {
        Vec::new()
    }
    /// Discovered/built-in skills (`skills:catalog`).
    fn discovered_skills(&self) -> Vec<crate::skills::DiscoveredSkillView> {
        Vec::new()
    }
    /// Saves a configured skill (`skills:save`).
    fn save_skill(&mut self, _skill: &crate::skills::ConfiguredSkillView) -> Result<(), String> {
        Err("Skills are unavailable.".to_owned())
    }
    /// Removes a configured skill (`skills:remove`).
    fn remove_skill(&mut self, _id: &str) -> Result<(), String> {
        Err("Skills are unavailable.".to_owned())
    }
    /// Configured MCP servers (`mcp:list`).
    fn mcp_servers(&self) -> Result<Vec<aiden_mcp::server::McpServer>, String> {
        Ok(Vec::new())
    }
    /// Catalog preset states (`mcp:presets`).
    fn mcp_presets(&self) -> Result<Vec<aiden_mcp::handlers::McpPresetStateRecord>, String> {
        Ok(Vec::new())
    }
    /// Live MCP connection statuses (`mcp:liveStatus`).
    fn mcp_live_status(&self) -> Vec<aiden_mcp::status_events::McpLiveStatus> {
        Vec::new()
    }
    /// Pending stdio launch approvals (`mcp:launchApprovals`).
    fn mcp_launch_approvals(&self) -> Vec<crate::mcp::McpPendingLaunchApproval> {
        Vec::new()
    }
    /// Schedules and Bots depending on `server_id` (`mcp:dependents`).
    fn mcp_dependents(&self, _server_id: &str) -> aiden_mcp::dependents::McpServerDependents {
        aiden_mcp::dependents::McpServerDependents::default()
    }
    /// Cached tool list for `server_id` (`mcp:toolList`).
    fn mcp_tool_list(&self, _server_id: &str) -> Option<Vec<aiden_mcp::status_events::McpToolSummary>> {
        None
    }
    /// Stored OAuth / provider-auth status for `server_id` (`mcp:oauthStatus`).
    fn mcp_oauth_status(&self, _server_id: &str) -> crate::mcp::McpOAuthStatusView {
        crate::mcp::McpOAuthStatusView::default()
    }
    /// Mac app connector status (`mcp:macAppStatus`).
    fn mcp_mac_app_status(&self, _preset_id: &str) -> crate::mcp::McpMacAppStatusView {
        crate::mcp::McpMacAppStatusView::default()
    }
    /// Launches a Mac app connector's app (`mcp:openMacApp`).
    fn mcp_open_mac_app(&mut self, _preset_id: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// Providers available for custom-connector API key sharing (`providers:list`).
    fn mcp_shareable_providers(&self) -> Vec<crate::mcp::McpShareableProviderView> {
        Vec::new()
    }
    /// Saves a configured MCP server (`mcp:save`).
    fn mcp_save(
        &mut self,
        _server: &aiden_mcp::server::McpServer,
        _options: crate::mcp::McpSaveOptions,
    ) -> crate::mcp::McpHostCall<aiden_mcp::server::McpServer> {
        crate::mcp::McpHostCall::Ready(Err("Connectors are unavailable.".to_owned()))
    }
    /// Removes a configured MCP server (`mcp:remove`).
    fn mcp_remove(&mut self, _server_id: &str) -> Result<(), String> {
        Err("Connectors are unavailable.".to_owned())
    }
    /// Resets all live MCP connections (`mcp:reconnect`).
    fn mcp_reconnect(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// Inspects one configured MCP server's live status (`mcp:status`).
    fn mcp_status(&mut self, _server_id: &str) -> Result<aiden_mcp::status::McpStatusView, String> {
        Err("Connectors are unavailable.".to_owned())
    }
    /// Tests a draft MCP server without saving it (`mcp:testDraft`).
    fn mcp_test_draft(
        &mut self,
        _draft: &aiden_mcp::server::McpServer,
        _api_key: Option<&str>,
    ) -> Result<aiden_mcp::status::McpStatusView, String> {
        Err("Connectors are unavailable.".to_owned())
    }
    /// Approves a pending stdio launch (`mcp:approveLaunch`).
    fn mcp_approve_launch(&mut self, _server_id: &str, _fingerprint: &str) -> Result<bool, String> {
        Err("Connectors are unavailable.".to_owned())
    }
    /// Starts OAuth sign-in for a saved server (`mcp:authorize`).
    fn mcp_authorize(
        &mut self,
        _server: &aiden_mcp::server::McpServer,
    ) -> crate::mcp::McpHostCall<crate::mcp::McpAuthorizeResult> {
        crate::mcp::McpHostCall::Ready(Err("OAuth sign-in is unavailable.".to_owned()))
    }
    /// Cancels an in-flight OAuth sign-in (`mcp:cancelAuthorize`).
    fn mcp_cancel_authorize(&mut self, _server_id: &str) -> Result<bool, String> {
        Ok(true)
    }
    /// Signs out of an OAuth MCP server (`mcp:signOut`).
    fn mcp_sign_out(&mut self, _server_id: &str) -> Result<(), String> {
        Ok(())
    }
    /// Stores or clears a preset API key (`mcp:setPresetKey`).
    fn mcp_set_preset_key(&mut self, _server_id: &str, _key: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// Grants or revokes provider API key sharing for a custom server (`mcp:providerAuth`).
    fn mcp_provider_auth(&mut self, _server: &aiden_mcp::server::McpServer, _allowed: bool) -> Result<(), String> {
        Ok(())
    }
    /// Inspects Composio watch support (`mcp:composioWatch:inspect`).
    fn mcp_inspect_composio_watch(
        &mut self,
        _calendar_read: bool,
    ) -> crate::mcp::McpHostCall<crate::mcp::McpWatchInspectResult> {
        crate::mcp::McpHostCall::Ready(Err("Composio watch inspection is unavailable.".to_owned()))
    }
    /// Retries a failed initial load (`"servers"` or `"presets"`).
    fn mcp_retry_load(&mut self, _kind: &str) {}
    /// Whether this host offers Mac app connectors (iMCP).
    fn mcp_mac_app_connectors_supported(&self) -> bool {
        self.platform() == Platform::MacOs
    }
    /// Redacted Web Search settings snapshot (`webSearch:get`).
    fn web_search_snapshot(&self) -> Result<crate::web_search::WebSearchSnapshot, String> {
        Err("Web Search settings are unavailable.".to_owned())
    }
    /// `webSearch:setEnabled`.
    fn web_search_set_enabled(&mut self, _enabled: bool) -> Result<crate::web_search::WebSearchSnapshot, String> {
        Err("Web Search settings are unavailable.".to_owned())
    }
    /// `webSearch:setSelection`.
    fn web_search_set_selection(
        &mut self,
        _selection: &aiden_web::search::registry::Selection,
    ) -> Result<crate::web_search::WebSearchSnapshot, String> {
        Err("Web Search settings are unavailable.".to_owned())
    }
    /// `webSearch:setAutomaticRoute`.
    fn web_search_set_automatic_route(
        &mut self,
        _route: &[aiden_web::search::registry::RouteEntry],
    ) -> Result<crate::web_search::WebSearchSnapshot, String> {
        Err("Web Search settings are unavailable.".to_owned())
    }
    /// `webSearch:setProviderConfig`.
    fn web_search_set_provider_config(
        &mut self,
        _provider_id: &str,
        _config: &aiden_web::search::registry::ProviderConfig,
    ) -> Result<crate::web_search::WebSearchSnapshot, String> {
        Err("Web Search settings are unavailable.".to_owned())
    }
    /// `webSearch:setCredential` (write-only; never echoed).
    fn web_search_set_credential(
        &mut self,
        _provider_id: &str,
        _key: &str,
    ) -> Result<crate::web_search::WebSearchSnapshot, String> {
        Err("Web Search settings are unavailable.".to_owned())
    }
    /// `webSearch:removeCredential`.
    fn web_search_remove_credential(
        &mut self,
        _provider_id: &str,
    ) -> Result<crate::web_search::WebSearchSnapshot, String> {
        Err("Web Search settings are unavailable.".to_owned())
    }
    /// `webSearch:existingAuth:consent`.
    fn web_search_consent_existing_auth(
        &mut self,
        _source_provider_id: &str,
        _model_id: &str,
    ) -> Result<crate::web_search::WebSearchSnapshot, String> {
        Err("Web Search settings are unavailable.".to_owned())
    }
    /// `webSearch:existingAuth:revoke`.
    fn web_search_revoke_existing_auth(&mut self) -> Result<crate::web_search::WebSearchSnapshot, String> {
        Err("Web Search settings are unavailable.".to_owned())
    }
    /// `webSearch:keyPool:get`.
    fn web_search_key_pool_get(
        &self,
        _provider_id: &str,
    ) -> Result<aiden_web::search::key_pool::RendererState, String> {
        Err("Key pool is unavailable.".to_owned())
    }
    /// `webSearch:keyPool:add`.
    fn web_search_key_pool_add(
        &mut self,
        _provider_id: &str,
        _key: &str,
        _label: Option<&str>,
    ) -> Result<aiden_web::search::key_pool::RendererState, String> {
        Err("Key pool is unavailable.".to_owned())
    }
    /// `webSearch:keyPool:remove`.
    fn web_search_key_pool_remove(
        &mut self,
        _provider_id: &str,
        _entry_id: &str,
    ) -> Result<aiden_web::search::key_pool::RendererState, String> {
        Err("Key pool is unavailable.".to_owned())
    }
    /// `webSearch:keyPool:reorder`.
    fn web_search_key_pool_reorder(
        &mut self,
        _provider_id: &str,
        _ordered_ids: &[String],
    ) -> Result<aiden_web::search::key_pool::RendererState, String> {
        Err("Key pool is unavailable.".to_owned())
    }
    /// `webSearch:keyPool:setStrategy`.
    fn web_search_key_pool_set_strategy(
        &mut self,
        _provider_id: &str,
        _strategy: aiden_web::search::key_pool::KeyPoolStrategy,
    ) -> Result<aiden_web::search::key_pool::RendererState, String> {
        Err("Key pool is unavailable.".to_owned())
    }
    /// `webSearch:keyPool:resetCooldown`.
    fn web_search_key_pool_reset_cooldown(
        &mut self,
        _provider_id: &str,
        _entry_id: &str,
    ) -> Result<aiden_web::search::key_pool::RendererState, String> {
        Err("Key pool is unavailable.".to_owned())
    }
    /// `webSearch:pages:get`.
    fn web_fetch_snapshot(&self) -> Option<crate::web_search::WebFetchSnapshot> {
        None
    }
    /// `webSearch:pages:setEnabled`.
    fn web_fetch_set_enabled(&mut self, _enabled: bool) -> Result<crate::web_search::WebFetchSnapshot, String> {
        Err("Web pages settings are unavailable.".to_owned())
    }
    /// `webSearch:pages:setExtractEnabled`.
    fn web_fetch_set_extract_enabled(&mut self, _enabled: bool) -> Result<crate::web_search::WebFetchSnapshot, String> {
        Err("Web pages settings are unavailable.".to_owned())
    }
    /// `webSearch:pages:setExtractAccountId`.
    fn web_fetch_set_extract_account_id(
        &mut self,
        _account_id: Option<&str>,
    ) -> Result<crate::web_search::WebFetchSnapshot, String> {
        Err("Web pages settings are unavailable.".to_owned())
    }
    /// Whether this host exposes Bots (`capabilities.bots`, affects Privacy & access copy).
    fn web_search_bots_enabled(&self) -> bool {
        false
    }
    /// Navigates to `/bots` or `/scheduled` from the Privacy & access card.
    fn web_search_navigate_grants(&mut self, _target: &str, _tx: &mut rune::Tx) {}
    /// Opens an external policy or documentation URL.
    fn web_search_open_url(&mut self, _url: &str) {}

    // -------------------------------------------------------------------------
    // Approval rules page (`approval-rules-settings.tsx`)

    /// Rows currently loaded (`None` while loading).
    fn approval_rules_rows(&self) -> Option<&[aiden_approvals::rules_page::ApprovalRuleRow]> {
        Some(&[])
    }
    /// Read or write error banner text.
    fn approval_rules_error(&self) -> Option<&str> {
        None
    }
    /// Whether `approval-rules.json` couldn't be read back exactly.
    fn approval_rules_unreadable(&self) -> bool {
        false
    }
    /// Row key currently saving (`approval_rule_row_key(&row.row_ref)`).
    fn approval_rules_pending(&self) -> Option<&str> {
        None
    }
    /// Picker options for the Add rule dialog (`None` while loading).
    fn approval_rules_picker_options(&self) -> Option<&[aiden_approvals::rules_page::ApprovalRulePickerOption]> {
        Some(&[])
    }
    /// Whether this host exposes Computer Use (`capabilities.computerUse`).
    fn approval_rules_computer_use(&self) -> bool {
        self.platform() == Platform::MacOs
    }
    /// Called when the user clicks "Add rule" in a group (the dialog opens automatically).
    fn approval_rules_open_add(&mut self, _decision: aiden_approvals::approval_rules::ApprovalRuleDecision) {}
    /// `chat:approvalRules:change` (decision).
    fn approval_rules_decide(
        &mut self,
        _row: &aiden_approvals::rules_page::ApprovalRuleRow,
        _decision: aiden_approvals::approval_rules::ApprovalRuleDecision,
    ) {
    }
    /// `chat:approvalRules:change` (handOff).
    fn approval_rules_hand_off(&mut self, _row: &aiden_approvals::rules_page::ApprovalRuleRow, _on: bool) {}
    /// `chat:approvalRules:remove`.
    fn approval_rules_remove(&mut self, _row: &aiden_approvals::rules_page::ApprovalRuleRow) {}
    /// `chat:approvalRules:add`.
    fn approval_rules_add(
        &mut self,
        _input: aiden_approvals::approval_rules::ApprovalRuleAddInput,
    ) -> Result<(), String> {
        Ok(())
    }
    /// Retry after a failed initial list read.
    fn approval_rules_retry(&mut self) {}
    /// `chat:approvalRules:refresh` (re-read an unreadable file).
    fn approval_rules_refresh(&mut self) {}
    /// `chat:approvalRules:setAside` (keep unreadable file beside it and start over).
    fn approval_rules_set_aside(&mut self) {}
    /// Open a trust-link destination (`Hooks`, `Approved folders`, `Paired devices`).
    fn approval_rules_open_section(&mut self, section: SettingsSection, tx: &mut rune::Tx)
    where
        Self: Sized,
    {
        crate::shell::open_section(self, section, tx);
    }

    // -------------------------------------------------------------------------
    // Context & Limits (`limits-settings.tsx`, `compaction-budget-settings.tsx`)

    /// Providers for spending/hour-cache checks (`None` while loading).
    fn limits_providers(&self) -> Option<Vec<crate::limits::LimitsProviderView>> {
        Some(Vec::new())
    }
    /// Whether the settings read failed (keeps limits visible & locked with an alert).
    fn limits_settings_error(&self) -> bool {
        false
    }
    /// Whether the providers read failed (keeps spending limits visible rather than hiding them).
    fn limits_providers_error(&self) -> bool {
        false
    }
    /// Starts a Context & Limits settings save on `lane`. Returns `Some(result)` when the host
    /// answers synchronously, or `None` when the save is held open (settle with `limits::finish_save`).
    fn start_limits_save(&mut self, patch: &Value, _lane: crate::limits::LimitsSaveLane) -> Option<Result<(), String>> {
        Some(self.save_settings(patch))
    }
    /// `settings:setCompactionModelBudget(modelKey, budget)`.
    fn set_compaction_model_budget(
        &mut self,
        _model_key: &str,
        _budget: Option<&aiden_json::Object>,
    ) -> Result<(), String> {
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Hooks (`hooks-settings.tsx`)

    /// Current Hooks overview (`None` while loading).
    fn hooks_overview(&self) -> Option<aiden_hooks::HooksOverview> {
        None
    }
    /// Recent run log entries for one hook (`None` while loading).
    fn hooks_run_log(&self, _hook_id: &str) -> Option<Vec<aiden_hooks::HookRunRecord>> {
        Some(Vec::new())
    }
    /// `hooks:setPaused(paused)`.
    fn hooks_set_paused(&mut self, _paused: bool) -> Result<(), String> {
        Ok(())
    }
    /// `hooks:setEnabled(id, enabled)`.
    fn hooks_set_enabled(&mut self, _id: &str, _enabled: bool) -> Result<(), String> {
        Ok(())
    }
    /// `hooks:approveDigest(id, digest)`.
    fn hooks_approve_digest(&mut self, _id: &str, _digest: &str) -> Result<(), String> {
        Ok(())
    }
    /// `hooks:approveProposal(id)`.
    fn hooks_approve_proposal(&mut self, _id: &str) -> Result<(), String> {
        Ok(())
    }
    /// `hooks:rejectProposal(id)`.
    fn hooks_reject_proposal(&mut self, _id: &str) -> Result<(), String> {
        Ok(())
    }
    /// `hooks:save(input)`.
    fn hooks_save(&mut self, _input: crate::hooks::SaveHookInput) -> Result<(), String> {
        Ok(())
    }
    /// `hooks:test(id, digest)`.
    fn hooks_test(&mut self, _id: &str, _digest: &str) -> Result<aiden_hooks::HookTestResult, String> {
        Err("Hook testing is not available on this host.".to_owned())
    }
    /// `hooks:delete(id)`.
    fn hooks_delete(&mut self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Computer Use (`computer-use-settings.tsx`)

    /// Latest `computerUse:status` snapshot (`None` while loading).
    fn computer_use_status(&self) -> Option<Result<aiden_computer_use::platform::ComputerUseStatus, String>> {
        None
    }
    /// `computerUse:setEnabled(enabled)`.
    fn computer_use_set_enabled(
        &mut self,
        _enabled: bool,
    ) -> Result<aiden_computer_use::platform::ComputerUseStatus, String> {
        Err("Computer Use is unavailable.".to_owned())
    }
    /// `computerUse:status(true)` (manual forced refresh).
    fn computer_use_refresh_status(&mut self) -> Result<aiden_computer_use::platform::ComputerUseStatus, String> {
        Err("Computer Use is unavailable.".to_owned())
    }
    /// `computerUse:requestPermissions()`.
    fn computer_use_request_permissions(&mut self) -> Result<aiden_computer_use::platform::ComputerUseStatus, String> {
        Err("Computer Use is unavailable.".to_owned())
    }
    /// `computerUse:resetChatGrants()` -> number of cleared chats.
    fn computer_use_reset_chat_grants(&mut self) -> Result<usize, String> {
        Err("Computer Use is unavailable.".to_owned())
    }
    /// Latest `formFill:status` state string (`"not-downloaded"`, `"ready"`, `"corrupt"`, etc.).
    fn form_fill_model_state(&self) -> Option<String> {
        None
    }
    /// `formFill:remove()`.
    fn form_fill_remove_model(&mut self) -> Result<(), String> {
        Err("Form fill is unavailable.".to_owned())
    }

    // -------------------------------------------------------------------------
    // Subagents (`subagent-models-settings.tsx`, `subagent-agents-settings.tsx`,
    // `subagent-agent-detail-sheet.tsx`, `subagent-watchdog-settings.tsx`)

    /// Raw settings JSON object for reading `subagentModels` and `subagentWatchdog`.
    fn settings_raw(&self) -> Option<Value> {
        None
    }
    /// Dedicated `settings:setSubagentModels(payload)` channel.
    fn set_subagent_models(&mut self, _payload: Option<Value>) -> Result<(), String> {
        Ok(())
    }
    /// Dedicated `settings:setSubagentWatchdog(payload)` channel.
    fn set_subagent_watchdog(&mut self, _payload: Option<Value>) -> Result<(), String> {
        Ok(())
    }
    /// `toast.success(title, { action: { label: "Undo", onClick } })` on the Subagents pages: a
    /// host that can draw toast actions gives the button
    /// [`crate::subagents::SUBAGENT_UNDO_TOAST_ACTION`] and routes it to
    /// [`crate::subagents::toast_action`]. The default draws the success toast alone.
    fn subagent_undo_toast(&mut self, title: &str) {
        self.toast_success(title, None);
    }
    /// `subagents:agents:list`.
    fn subagent_agents_list(&self) -> crate::subagents::SubagentAgentsListView {
        crate::subagents::SubagentAgentsListView::default()
    }
    /// `subagents:agents:approve`.
    fn subagent_agents_approve(&mut self, _req: crate::subagents::ApproveCustomAgentRequest) -> Result<(), String> {
        Ok(())
    }
    /// `subagents:agents:revoke`.
    fn subagent_agents_revoke(&mut self, _req: crate::subagents::RevokeCustomAgentRequest) -> Result<(), String> {
        Ok(())
    }
    /// `subagents:memory:get`.
    fn subagent_memory_view(&self, agent_name: &str, scope_key: &str) -> crate::subagents::SubagentMemoryView {
        crate::subagents::SubagentMemoryView {
            agent_name: agent_name.to_owned(),
            scope_key: scope_key.to_owned(),
            ..Default::default()
        }
    }
    /// `subagents:memory:edit`.
    fn subagent_memory_edit(
        &mut self,
        _agent_name: &str,
        _scope_key: &str,
        _action: crate::subagents::SubagentMemoryEditAction,
    ) -> Result<(), String> {
        Ok(())
    }
    /// `subagents:refinements:get`.
    fn subagent_refinement_view(&self, agent_name: &str, scope_key: &str) -> crate::subagents::SubagentRefinementView {
        crate::subagents::SubagentRefinementView {
            agent_name: agent_name.to_owned(),
            scope_key: scope_key.to_owned(),
            ..Default::default()
        }
    }
    /// `subagents:refinements:suggest`.
    fn subagent_refinement_suggest(
        &mut self,
        _agent_name: &str,
        _scope_key: &str,
    ) -> Result<crate::subagents::SubagentRefinementProposal, String> {
        Err("Refinement suggestions are unavailable.".to_owned())
    }
    /// `subagents:refinements:apply`.
    fn subagent_refinement_apply(
        &mut self,
        _agent_name: &str,
        _scope_key: &str,
        _text: &str,
        _summary: &str,
    ) -> Result<(), String> {
        Ok(())
    }
    /// `subagents:refinements:rollback`.
    fn subagent_refinement_rollback(
        &mut self,
        _agent_name: &str,
        _scope_key: &str,
        _revision_id: &str,
    ) -> Result<(), String> {
        Ok(())
    }
    /// `subagents:refinements:clear`.
    fn subagent_refinement_clear(&mut self, _agent_name: &str, _scope_key: &str) -> Result<(), String> {
        Ok(())
    }
    /// `subagents:watchdog:list`.
    fn subagent_watchdog_guidance_list(&self) -> crate::subagents::WatchdogGuidanceListView {
        crate::subagents::WatchdogGuidanceListView::default()
    }
    /// `subagents:watchdog:approve`.
    fn subagent_watchdog_approve(&mut self, _req: crate::subagents::ApproveWatchdogRequest) -> Result<(), String> {
        Ok(())
    }
    /// `subagents:watchdog:revoke`.
    fn subagent_watchdog_revoke(&mut self, _req: crate::subagents::RevokeWatchdogRequest) -> Result<(), String> {
        Ok(())
    }
    /// `browser:link-preference` (`"ask"` | `"browser"` | `"external"`). Returns `None` when the
    /// embedded Links row is hidden (e.g. v0.1-v0.3 appearance golden fixtures).
    fn browser_link_opening(&self) -> Option<&'static str> {
        None
    }
    /// `browser:set-link-preference`.
    fn set_browser_link_opening(&mut self, _value: &str) -> Result<(), String> {
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Bot computers (`bot-computers-settings.tsx`, v0.5)

    /// Whether the host offers the Bot computers capability.
    fn bot_computers_supported(&self) -> bool {
        false
    }
    /// Latest `botComputers:status` snapshot (`None` while loading). Never called when unsupported.
    fn bot_computers_status(&self) -> Option<Result<aiden_bot_computers::shared::BotComputersStatus, String>> {
        None
    }
    /// `botComputers:setUp`.
    fn bot_computers_set_up(&mut self) -> Result<(), String> {
        Err("Bot computers are unavailable.".to_owned())
    }
    /// `botComputers:cancelSetUp`.
    fn bot_computers_cancel_set_up(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// `botComputers:updateBase`.
    fn bot_computers_update_base(&mut self) -> Result<(), String> {
        Err("Bot computers are unavailable.".to_owned())
    }
    /// `botComputers:setUpElementControl`.
    fn bot_computers_set_up_element_control(&mut self) -> Result<(), String> {
        Err("Bot computers are unavailable.".to_owned())
    }
    /// `botComputers:checkPermissions`.
    fn bot_computers_check_permissions(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// `botComputers:skipPermissions`.
    fn bot_computers_skip_permissions(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// Retry connecting to the base computer's lent screen during permissions setup.
    fn bot_computers_retry_base_screen(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// Current state of the base computer's lent live screen during the permissions step
    /// (`botComputers:baseViewerGrant`).
    fn bot_computers_base_screen(&self, _look: &Look) -> crate::bot_computers::BotComputersBaseScreen {
        crate::bot_computers::BotComputersBaseScreen::Unavailable
    }
    /// Retry reading `botComputers:status` after a failed status check.
    fn bot_computers_retry_status(&mut self) {}
    /// `botComputers:updateSettings`.
    fn bot_computers_update_settings(
        &mut self,
        _patch: aiden_bot_computers::shared::BotComputersSettingsPatch,
    ) -> Result<(), String> {
        Err("Bot computers are unavailable.".to_owned())
    }
    /// `botComputers:removeEverything`.
    fn bot_computers_remove_everything(&mut self) -> Result<(), String> {
        Err("Bot computers are unavailable.".to_owned())
    }

    // ---- Telegram (Settings → Connections → Telegram) ----

    /// Latest `telegram:get` snapshot; `None` until one has loaded. While the page shows, the host
    /// re-reads it every [`crate::telegram::telegram_status_poll_interval`].
    fn telegram_status(&self) -> Option<crate::telegram::TelegramSettingsStatus> {
        None
    }
    /// Re-reads `telegram:get`.
    fn telegram_refresh(&mut self) {}
    /// Starts one Telegram change. Returns its result when the host finishes it at once, else
    /// `None`; the host then calls [`crate::telegram::settle`] when it finishes. Errors must
    /// already be safe to show: they never carry the bot token.
    fn telegram_run(&mut self, _action: &crate::telegram::TelegramAction) -> Option<Result<(), String>> {
        Some(Err("Telegram is unavailable.".to_owned()))
    }
    /// `workspaces:list`, for the workspace Telegram turns run in.
    fn telegram_workspaces(&self) -> Vec<aiden_telegram::types::TelegramWorkspaceRef> {
        Vec::new()
    }
    /// `providers:list`, for the model Telegram turns use.
    fn telegram_providers(&self) -> Vec<crate::telegram::TelegramProviderView> {
        Vec::new()
    }

    // ---- Bot Bubbles (Settings → Bots → Bubbles) ----

    /// Whether bot bubble heads can float over other apps on this desktop (`floatOverAppsAvailable`).
    fn bot_bubbles_float_over_apps_available(&self) -> bool {
        false
    }

    /// Runs one Image Generation settings call off the UI thread (`imageGeneration:*`) and
    /// answers it through [`crate::image_generation::deliver`] with the same `id`.
    fn image_generation_request(&mut self, _id: u64, _request: crate::image_generation::ImageGenerationRequest) {}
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
pub fn content_width(host: &dyn SettingsHost) -> f32 {
    let vw = host.viewport_width();
    let ui = host.settings_ui();
    let reserved = if vw < 700.0 || ui.split.state().collapsed { 0.0 } else { ui.split.state().rendered_width() };
    (vw - reserved).max(0.0)
}

/// Whether Settings content sits at or below the `540px` responsive stack/reflow breakpoint.
pub fn is_narrow_content(host: &dyn SettingsHost) -> bool {
    content_width(host) <= 540.0
}
