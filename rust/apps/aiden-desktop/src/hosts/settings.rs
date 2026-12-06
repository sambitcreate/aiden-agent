//! `SettingsHost`: the settings page's data, appearance preview/save and app info.

use aiden_feature_settings::{
    AppInfo, AppInfoState, PageRegistry, SettingsHost, SettingsUi, SidebarView, UsageDataStatus,
};
use aiden_json::Value;
use aiden_settings_core::{AppSettings, SettingsCapabilities, SettingsPageId};
use aiden_theme::{AppearanceConfig, AppearanceMode};
use aiden_updater::AppUpdateCheckOutcome;
use rune::Tx;

use crate::app::App;

use super::providers::providers_page;

thread_local! {
    static REGISTRY: &'static PageRegistry<App> = {
        let mut registry = PageRegistry::new();
        registry.register(SettingsPageId::Providers, providers_page);
        Box::leak(Box::new(registry))
    };
}

impl SettingsHost for App {
    fn settings_ui(&self) -> &SettingsUi {
        &self.settings_ui
    }
    fn settings_ui_mut(&mut self) -> &mut SettingsUi {
        &mut self.settings_ui
    }
    fn settings_look(&self) -> aiden_feature_settings::Look {
        aiden_feature_settings::Look::applied(&self.applied, self.applied.reduce_motion)
    }
    fn settings_capabilities(&self) -> SettingsCapabilities {
        SettingsCapabilities::v0_1()
    }
    fn effective_binding(&self, id: aiden_keymap::CommandId) -> Option<String> {
        self.bindings().get(id).map(str::to_owned)
    }
    fn binding_overridden(&self, id: aiden_keymap::CommandId) -> bool {
        App::binding_overridden(self, id)
    }
    fn viewport_width(&self) -> f32 {
        App::viewport(self).0
    }
    fn leave_settings(&mut self, _tx: &mut Tx) {
        // Leaving Appearance with unsaved edits saves them at once (`queueSave` on unmount).
        aiden_feature_settings::appearance::flush(self);
        if self.history_index > 0 {
            self.traverse_history(-1);
        } else {
            App::navigate(self, aiden_shell_core::route::Route::Home);
        }
    }
    fn history(&self) -> (bool, bool) {
        (self.history_index > 0, self.history_index + 1 < self.history.len())
    }
    fn traverse(&mut self, direction: i32, _tx: &mut Tx) {
        self.traverse_history(direction);
    }
    fn page_registry(&self) -> Option<&PageRegistry<Self>> {
        Some(REGISTRY.with(|r| *r))
    }
    fn app_settings(&self) -> Option<&AppSettings> {
        self.settings.as_ref()
    }
    fn save_settings(&mut self, patch: &Value) -> Result<(), String> {
        self.services.settings.set(patch).map_err(|e| e.to_string())?;
        self.reload_settings();
        self.broadcast_notification(crate::shell_wiring::SETTINGS_CHANGED_CHANNEL, patch);
        self.sync();
        Ok(())
    }
    fn appearance_config(&self) -> Option<&AppearanceConfig> {
        Some(&self.appearance)
    }
    fn preview_appearance(&mut self, config: &AppearanceConfig) {
        self.appearance = config.clone();
        self.apply_appearance();
        self.broadcast_notification(crate::shell_wiring::APPEARANCE_CHANGED_CHANNEL, &config.to_value());
        self.sync();
    }
    fn save_appearance(&mut self, config: &AppearanceConfig) -> Result<(), String> {
        self.services.settings.set_appearance(config).map_err(|e| e.to_string())?;
        self.appearance = config.clone();
        self.apply_appearance();
        self.broadcast_notification(crate::shell_wiring::APPEARANCE_CHANGED_CHANNEL, &config.to_value());
        self.sync();
        Ok(())
    }
    fn system_dark(&self) -> bool {
        self.env.dark
    }
    fn request_theme_source(&mut self, mode: AppearanceMode) {
        // The Rune app draws all of its own chrome, so adopting the choice is the whole native
        // `setThemeSource` change; report it finished at once (`theme_source_finished` persists
        // the mode and settles the queue).
        let _ = mode;
        aiden_feature_settings::appearance::theme_source_finished(self, Ok(()));
    }
    /// The chat sidebar's view (`aiden-agent.sidebar.v1:view`): Appearance → Sidebar and the
    /// sidebar's Organize menu switch the same setting.
    fn sidebar_view(&self) -> SidebarView {
        use aiden_shell_core::sidebar::organize::SidebarView as ShellView;
        match self.shell.view {
            ShellView::Projects => SidebarView::Projects,
            ShellView::Recent => SidebarView::Recent,
            ShellView::Inbox => SidebarView::Inbox,
        }
    }
    fn set_sidebar_view(&mut self, view: SidebarView) {
        use aiden_shell_core::sidebar::organize::SidebarView as ShellView;
        let view = match view {
            SidebarView::Projects => ShellView::Projects,
            SidebarView::Recent => ShellView::Recent,
            SidebarView::Inbox => ShellView::Inbox,
        };
        self.shell.view = view;
        crate::ui_state::persist(self, "aiden-agent.sidebar.v1:view", view.as_str());
    }
    fn usable_model(&self) -> Option<bool> {
        Some(!self.providers.selection.model.is_empty())
    }
    fn app_info(&self) -> AppInfoState {
        AppInfoState::Ready(AppInfo {
            name: "Aiden Agent".to_owned(),
            version: self.env.version.clone(),
            environment: "production".to_owned(),
        })
    }
    fn check_for_updates(&mut self) -> Result<AppUpdateCheckOutcome, String> {
        Err("Updates aren't available in this build.".to_owned())
    }
    fn open_external(&mut self, url: &str) -> Result<(), String> {
        crate::links::open_external(self, url)
    }
    fn reopen_onboarding(&mut self) -> Result<(), String> {
        self.services.onboarding.reopen().map_err(|e| e.to_string())?;
        self.onboarding_ui = aiden_feature_onboarding::OnboardingUi::default();
        Ok(())
    }
    fn usage_data_status(&self) -> Option<UsageDataStatus> {
        let view = self.services.provider_services.consent.status();
        Some(UsageDataStatus {
            enabled: view.enabled,
            env_disabled: view.env_disabled,
            has_key: view.has_key,
            notice_pending: view.notice_pending,
        })
    }
    fn set_usage_data_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.services.provider_services.consent.set_enabled(enabled)?;
        self.sync();
        Ok(())
    }
    /// `aiden-agent.sidebar-width` / `aiden-agent.sidebar-collapsed`: the Settings sidebar shares
    /// the chat shell's storage keys, so resizing either route updates both.
    fn persist_sidebar(&mut self, key: &str, value: String) {
        crate::ui_state::persist(self, key, &value);
        sync_chat_split(self, key, &value);
    }
}

/// Mirrors a Settings sidebar preference into the chat split so both routes agree without a
/// relaunch (the shell also persists through its own `ShellHost::persist`).
fn sync_chat_split(s: &mut App, key: &str, value: &str) {
    use aiden_shell_core::split::{SIDEBAR_COLLAPSED_KEY, SIDEBAR_WIDTH_KEY, SplitEvent};
    match key {
        SIDEBAR_COLLAPSED_KEY => {
            let collapsed = value == "1";
            if s.shell.split.state().collapsed != collapsed {
                let _ = s.shell.split.step(&mut s.shell.layers, SplitEvent::SetCollapsed(collapsed));
            }
        }
        SIDEBAR_WIDTH_KEY => {
            if let Ok(width) = value.parse::<f32>()
                && (s.shell.split.width() - width).abs() > 0.5
            {
                let _ = s.shell.split.step(&mut s.shell.layers, SplitEvent::Commit(width));
            }
        }
        _ => {}
    }
}

impl App {
    /// Entering Settings reads the chat sidebar's width and collapsed flag, as TS's Settings
    /// `SplitView` mounts from the shared `aiden-agent.sidebar-*` storage keys: a sidebar resized
    /// or hidden in the chat shell is the same size in Settings without a relaunch.
    pub(crate) fn adopt_chat_sidebar(&mut self) {
        use aiden_ui::components::shell::{SidebarLimits, SplitView};
        let chat = self.shell.split.state();
        let (collapsed, width) = (chat.collapsed, self.shell.split.width());
        let settings = self.settings_ui.split.state();
        // An open compact sheet holds a layer in the Settings stack; leave it to its own close.
        if settings.compact_open() || (settings.collapsed == collapsed && (settings.width - width).abs() <= 0.5) {
            return;
        }
        let viewport = App::viewport(self).0;
        self.settings_ui.split = SplitView::with_limits(SidebarLimits::APP, collapsed, width, viewport);
    }
}
