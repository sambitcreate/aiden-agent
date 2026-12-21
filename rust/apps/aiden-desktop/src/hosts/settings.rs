//! `SettingsHost`: the settings page's data, appearance preview/save and app info.

use aiden_feature_settings::{
    AppInfo, AppInfoState, DiagnosticsStatusView, MemoryFactView, MemoryWorkspaceView, PageRegistry, SettingsHost,
    SettingsUi, SidebarView, UsageDataStatus,
};
use aiden_json::Value;
use aiden_settings_core::{AppSettings, SettingsCapabilities, SettingsPageId, section::SettingsLocation};
use aiden_theme::{AppearanceConfig, AppearanceMode};
use aiden_updater::{AppUpdateCheckOutcome, AppUpdateSnapshot, UpdateCapabilities};
use rune::Tx;

use crate::app::App;

use super::providers::providers_page;

thread_local! {
    static REGISTRY: &'static PageRegistry<App> = {
        let mut registry = PageRegistry::new();
        registry.register(SettingsPageId::Providers, providers_page);
        registry.register(SettingsPageId::AgentSlider, super::models::agent_slider_page);
        registry.register(SettingsPageId::Limits, limits_page);
        registry.register(SettingsPageId::Memory, memory_page);
        // NOTE Fix-H1-live: Voice & Speech routes the Aiden Live tab to the desktop Live settings page.
        registry.register(SettingsPageId::VoiceSpeech, crate::live::voice_speech_page_with_live);
        // NOTE R-github: G-sched's page is the real Settings → Scheduled tasks (its "While you're
        // away" switch saves `chatCheckBacks` through `github_pr::chat_check_backs_switched`).
        registry.register(SettingsPageId::ScheduledTasks, super::scheduled::scheduled_tasks_settings_page);
        // NOTE G-sched: register Storage and Connections → Apps using Aiden pages.
        registry.register(SettingsPageId::Storage, super::scheduled::storage_settings_page);
        registry.register(SettingsPageId::Connections, super::scheduled::connections_other_apps_page);
        // NOTE Fix-H1-devices: Settings -> Simulator page (devices runtime).
        registry.register(SettingsPageId::Simulator, crate::devices::simulator_settings_page);
        Box::leak(Box::new(super::providers::with_disclosures(registry)))
    };
}

impl SettingsHost for App {
    fn settings_ui(&self) -> &SettingsUi {
        &self.settings_ui
    }

    fn image_generation_request(
        &mut self,
        id: u64,
        request: aiden_feature_settings::image_generation::ImageGenerationRequest,
    ) {
        crate::image_generation::request(self, id, request);
    }
    fn settings_ui_mut(&mut self) -> &mut SettingsUi {
        &mut self.settings_ui
    }
    fn settings_look(&self) -> aiden_feature_settings::Look {
        aiden_feature_settings::Look::applied(&self.applied, self.applied.reduce_motion)
    }
    fn app_icon(&self) -> Option<rune::Pixels> {
        crate::hosts::shell::app_icon_pixels()
    }
    fn settings_capabilities(&self) -> SettingsCapabilities {
        let mut caps = settings_capabilities_for(self.env.platform);
        caps.devices = self.devices.devices_enabled();
        caps
    }
    fn effective_binding(&self, id: aiden_keymap::CommandId) -> Option<String> {
        self.bindings().get(id).map(str::to_owned)
    }
    fn binding_overridden(&self, id: aiden_keymap::CommandId) -> bool {
        App::binding_overridden(self, id)
    }
    fn retained_binding(&self, id: aiden_keymap::CommandId) -> Option<String> {
        App::retained_binding(self, id)
    }
    fn command_capability(&self, capability: aiden_keymap::CommandCapability) -> bool {
        match capability {
            aiden_keymap::CommandCapability::DesignMode => self.design_mode_enabled(),
            aiden_keymap::CommandCapability::DesignLive => self.design_live_enabled(),
            aiden_keymap::CommandCapability::CreateImages => self.create_images_enabled(),
        }
    }
    /// `shortcut:set-recording`: release global shortcuts while the recorder captures a chord.
    fn set_shortcut_recording(&mut self, recording: bool) {
        crate::menu::set_shortcut_recording(self, recording);
    }
    /// `shortcut:set`: the serialized keybinding transaction (apply, persist, roll back).
    fn start_shortcut_mutation(
        &mut self,
        mutation: aiden_feature_settings::ShortcutMutation,
    ) -> Option<Result<(), String>> {
        use aiden_feature_settings::ShortcutMutation as M;
        use aiden_keymap::overrides::KeybindingMutation as K;
        let mutation = match mutation {
            M::SetBinding { command_id, binding: Some(binding) } => K::Bind { command_id, binding, replace: false },
            M::SetBinding { command_id, binding: None } => K::SetDisabled { command_id, disabled: true },
            M::SetDisabled { command_id, disabled } => K::SetDisabled { command_id, disabled },
            M::Replace { command_id, binding } => K::Bind { command_id, binding, replace: true },
            M::Reset { command_id } => K::Reset { command_id },
        };
        Some(crate::menu::save_keybinding_override(self, mutation).map(|_| ()))
    }
    fn viewport_width(&self) -> f32 {
        App::viewport(self).0
    }
    fn leave_settings(&mut self, _tx: &mut Tx) {
        // Leaving Appearance with unsaved edits saves them at once (`queueSave` on unmount).
        aiden_feature_settings::appearance::flush(self);
        aiden_feature_settings::remote_access::close_open_pairing(self);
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
    fn memory_workspaces(&self) -> Vec<MemoryWorkspaceView> {
        memory_workspaces(self)
    }
    fn memory_facts(&self, workspace_id: &str) -> Result<Vec<MemoryFactView>, String> {
        memory_facts(self, workspace_id)
    }
    fn memory_workspace_switches(&self) -> Vec<aiden_feature_settings::MemoryWorkspaceSwitchView> {
        memory_workspace_switches(self)
    }
    fn set_workspace_memory_enabled(&mut self, workspace_id: &str, enabled: bool) -> Result<(), String> {
        set_workspace_memory_enabled(self, workspace_id, enabled)
    }
    fn delete_memory_fact(&mut self, workspace_id: &str, fact_id: &str) -> Result<bool, String> {
        let facts = workspace_memory_facts(self);
        facts.remove(&aiden_json::Value::from(workspace_id), &aiden_json::Value::from(fact_id))
    }
    fn page_registry(&self) -> Option<&PageRegistry<Self>> {
        Some(REGISTRY.with(|r| *r))
    }
    fn app_settings(&self) -> Option<&AppSettings> {
        self.settings.as_ref()
    }
    fn save_settings(&mut self, patch: &Value) -> Result<(), String> {
        self.services.settings.set(patch).map_err(|e| e.to_string())?;
        if patch.get("skillsEnabled").is_some()
            && let Some(skills) = &self.services.skills
        {
            skills.invalidate(None);
        }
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
        // The Dock badge follows the view.
        self.sync();
    }
    fn sidebar_inbox_enabled(&self) -> bool {
        self.sidebar.caps.inbox
    }
    fn inbox_dock_badge(&self) -> bool {
        self.inbox.dock_badge
    }
    fn set_inbox_dock_badge(&mut self, enabled: bool) {
        crate::dock_badge::set_dock_badge_preference(self, enabled);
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
    fn update_snapshot(&self) -> AppUpdateSnapshot {
        self.services.updater.snapshot()
    }
    fn update_capabilities(&self) -> UpdateCapabilities {
        self.services.updater.capabilities()
    }
    /// `app-updater.ts` `checkNow(true)`: a source build answers `unavailable` (surfacing the
    /// `"Updates unavailable in this build"` notice) and never reaches a feed; an eligible
    /// packaged build runs through [`aiden_updater::AppUpdateService`] without blocking the UI.
    fn check_for_updates(&mut self) -> Result<AppUpdateCheckOutcome, String> {
        if !self.services.updater.capabilities().app_updates {
            let (outcome, effects) = self.services.updater.check_now(true);
            for effect in effects {
                let aiden_updater::UpdaterEffect::ShowUnavailable(notice) = effect;
                self.toast_now(crate::app::ToastKind::Info, notice.title, Some(notice.message));
            }
            return Ok(outcome);
        }
        let Some(pending) = self.services.updater.check_now_async(true) else {
            return Ok(AppUpdateCheckOutcome::Unavailable);
        };
        let ui = self.services.ui.clone();
        let spawned = std::thread::Builder::new().name("aiden-desktop-update-menu".to_owned()).spawn(move || {
            let result = pending.wait();
            ui.send(crate::app::UiEvent::App(crate::app::AppEvent::UpdaterCheckFinished {
                manual: true,
                outcome: result.outcome,
            }));
        });
        if spawned.is_err() {
            return Err("Aiden could not start an update check.".to_owned());
        }
        Ok(AppUpdateCheckOutcome::UpToDate)
    }
    /// Non-blocking renderer update check for Settings → About and the sidebar banner retry:
    /// unpackaged builds settle synchronously as `Unavailable` with zero threads/network;
    /// eligible packaged builds call `check_now_async(false)` (matching TS `appUpdatesApi.check()`
    /// -> `checkNow(false)`, so renderer owns its single toast without duplicate main dialogs)
    /// and settle via [`crate::app::AppEvent::UpdaterCheckFinished`].
    fn start_update_check(&mut self) -> Option<Result<AppUpdateCheckOutcome, String>> {
        if !self.services.updater.capabilities().app_updates {
            let (outcome, _effects) = self.services.updater.check_now(false);
            return Some(Ok(outcome));
        }
        let Some(pending) = self.services.updater.check_now_async(false) else {
            return Some(Ok(AppUpdateCheckOutcome::Unavailable));
        };
        let ui = self.services.ui.clone();
        let spawned = std::thread::Builder::new().name("aiden-desktop-update-wait".to_owned()).spawn(move || {
            let result = pending.wait();
            ui.send(crate::app::UiEvent::App(crate::app::AppEvent::UpdaterCheckFinished {
                manual: false,
                outcome: result.outcome,
            }));
        });
        if spawned.is_err() {
            return Some(Err("Aiden could not start an update check.".to_owned()));
        }
        None
    }
    fn restart_to_update(&mut self) -> Result<aiden_updater::AppUpdateRestartResult, String> {
        if self.environment_ui.git_busy {
            return Ok(aiden_updater::AppUpdateRestartResult::Refused(aiden_updater::AppUpdateRestartRefusal::Busy));
        }
        if !self.services.updater.capabilities().app_updates {
            return Ok(aiden_updater::AppUpdateRestartResult::Refused(
                aiden_updater::AppUpdateRestartRefusal::Unavailable,
            ));
        }
        if !self.services.updater.can_install_downloaded_update() {
            return Ok(aiden_updater::AppUpdateRestartResult::Refused(
                aiden_updater::AppUpdateRestartRefusal::NotReady,
            ));
        }
        Ok(self.services.updater.restart_to_update())
    }
    /// Non-blocking protected restart handoff:
    /// - Rejects `Busy` / `Unavailable` / `NotReady` immediately.
    /// - On macOS / Linux AppImage: arms [`desktop_updater::PostExitUpdateSlot`] so the swap and
    ///   relaunch happen ONLY after protected shutdown completes and `main.rs` drops `ProfileLease`,
    ///   then triggers `AppEvent::UpdaterQuitForUpdate` so the current instance exits first.
    /// - On Linux DEB/RPM: runs `pkexec` + `Helpers/aiden-package-install` off the UI thread with
    ///   `relaunch = false`; on cancel/failure keeps the old app running; on success arms
    ///   post-exit relaunch and requests protected quit.
    fn start_restart_to_update(&mut self) -> Option<Result<aiden_updater::AppUpdateRestartResult, String>> {
        if self.environment_ui.git_busy {
            return Some(Ok(aiden_updater::AppUpdateRestartResult::Refused(
                aiden_updater::AppUpdateRestartRefusal::Busy,
            )));
        }
        if !self.services.updater.capabilities().app_updates {
            return Some(Ok(aiden_updater::AppUpdateRestartResult::Refused(
                aiden_updater::AppUpdateRestartRefusal::Unavailable,
            )));
        }
        if !self.services.updater.can_install_downloaded_update() {
            return Some(Ok(aiden_updater::AppUpdateRestartResult::Refused(
                aiden_updater::AppUpdateRestartRefusal::NotReady,
            )));
        }
        let Some(service) = self.services.updater.app_service().cloned() else {
            return Some(self.restart_to_update());
        };
        if self.services.updater.is_linux_package_install() {
            let ui = self.services.ui.clone();
            let post_exit = self.post_exit_update.clone();
            let exe = std::env::current_exe().unwrap_or_default();
            let spawned = std::thread::Builder::new().name("aiden-desktop-pkg-install".to_owned()).spawn(move || {
                let result = service.install_update_with_relaunch(false);
                if result == aiden_updater::AppUpdateRestartResult::Accepted {
                    post_exit.arm_relaunch_executable(exe);
                    ui.send(crate::app::UiEvent::App(crate::app::AppEvent::UpdaterRestartFinished {
                        result: Ok(result),
                    }));
                    ui.send(crate::app::UiEvent::App(crate::app::AppEvent::UpdaterQuitForUpdate));
                } else {
                    ui.send(crate::app::UiEvent::App(crate::app::AppEvent::UpdaterRestartFinished {
                        result: Ok(result),
                    }));
                }
            });
            if spawned.is_err() {
                return Some(Err("Aiden could not start the package installer.".to_owned()));
            }
            return None;
        }
        self.post_exit_update.arm_install_and_relaunch(service);
        self.update_quit_requested = true;
        self.services.ui.send(crate::app::UiEvent::App(crate::app::AppEvent::UpdaterQuitForUpdate));
        Some(Ok(aiden_updater::AppUpdateRestartResult::Accepted))
    }
    fn open_external(&mut self, url: &str) -> Result<(), String> {
        crate::links::open_external(self, url)
    }
    fn reopen_onboarding(&mut self) -> Result<(), String> {
        self.services.onboarding.reopen().map_err(|e| e.to_string())?;
        self.onboarding_ui = aiden_feature_onboarding::OnboardingUi::default();
        Ok(())
    }
    fn reset_onboarding(&mut self, tx: &mut rune::Tx) -> Result<bool, String> {
        crate::onboarding_reset::request(self, tx)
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
    fn diagnostics_supported(&self) -> bool {
        true
    }
    fn diagnostics_status(&self) -> Option<DiagnosticsStatusView> {
        self.settings_ui.about.diagnostics_status.clone()
    }
    fn diagnostics_load_failed(&self) -> bool {
        self.settings_ui.about.diagnostics_load_failed
    }
    fn refresh_diagnostics(&mut self) {
        let logs = self.paths.user_data.join("logs");
        let crash_dumps = self.paths.user_data.join("Crashpad");
        let roots =
            aiden_analytics::diagnostic_support::SupportRoots { logs_path: &logs, crash_dumps_path: &crash_dumps };
        match aiden_analytics::diagnostic_support::diagnostic_support_status_with_subagents(
            &self.services.diagnostics,
            &self.services.diagnostic_health,
            Some(&self.services.subagents_core.runtime_diagnostics),
            &roots,
        ) {
            Ok(status) => {
                self.settings_ui.about.diagnostics_status = Some(DiagnosticsStatusView {
                    retained_bytes: status.retained_bytes,
                    file_count: status.file_count,
                    oldest_at: status.oldest_at,
                    sink_failed: status.sink_failed,
                    dropped_writes: status.dropped_writes,
                    // Damaged chat files are set aside, never deleted; tell the person they exist.
                    quarantined_chats: self.services.chats.quarantined_payload_count().unwrap_or(0) as u64,
                    crash_capture_active: self.ui_diagnostics.crash_capture.status().enabled,
                    crash_dump_count: status.diagnostic_mode.crash_dump_count,
                });
                self.settings_ui.about.diagnostics_load_failed = false;
            }
            Err(_) => self.settings_ui.about.diagnostics_load_failed = true,
        }
    }
    fn reveal_diagnostics(&mut self) -> Result<(), String> {
        self.env.opener.open(aiden_core::OpenRequest::Reveal(self.paths.user_data.join("logs")))
    }
    fn export_diagnostics(&mut self, destination: &std::path::Path) -> Result<(), String> {
        App::export_diagnostics_with(self, destination, false)
    }
    fn delete_diagnostics(&mut self) -> Result<(), String> {
        let logs = self.paths.user_data.join("logs");
        let crash_dumps = self.paths.user_data.join("Crashpad");
        let roots =
            aiden_analytics::diagnostic_support::SupportRoots { logs_path: &logs, crash_dumps_path: &crash_dumps };
        aiden_analytics::diagnostic_support::delete_all_diagnostic_data_with_subagents(
            &self.services.diagnostics,
            &self.services.diagnostic_health,
            Some(&self.services.subagents_core.runtime_diagnostics),
            &roots,
            &aiden_analytics::diagnostic_support::NoSupportFaults,
        )
        .map_err(|_| "Aiden could not delete all local diagnostic data.".to_owned())?;
        self.refresh_diagnostics();
        Ok(())
    }
    fn enable_crash_capture(&mut self) -> Result<(), String> {
        self.start_crash_capture().map_err(|_| "Aiden could not enable local crash capture.".to_owned())
    }
    fn settings_navigated(&mut self, location: SettingsLocation) {
        if location.section == aiden_settings_core::SettingsSection::About {
            self.refresh_diagnostics();
        }
        if location.section == aiden_settings_core::SettingsSection::Voice {
            self.voice_ui = super::voice::hydrate_voice_ui(self);
        }
        if location.section == aiden_settings_core::SettingsSection::Providers {
            crate::foundation_models::check_status(self);
            aiden_feature_providers::codex::refresh_status(self);
        }
        crate::providers::codex_sign_in::track_surface(self);
        crate::tts::track_settings(self);
    }
    fn settings_viewport_height(&self) -> f32 {
        App::viewport(self).1
    }
    /// `aiden-agent.sidebar-width` / `aiden-agent.sidebar-collapsed`: the Settings sidebar shares
    /// the chat shell's storage keys, so resizing either route updates both.
    fn persist_sidebar(&mut self, key: &str, value: String) {
        crate::ui_state::persist(self, key, &value);
        sync_chat_split(self, key, &value);
    }
    fn uses_system_title_bar_chrome(&self) -> bool {
        self.window_chrome == aiden_shared::window_chrome::WindowChrome::System
    }

    fn remote_access_snapshot(
        &self,
    ) -> Option<Result<aiden_feature_settings::remote_access::RemoteSettingsSnapshot, String>> {
        let rt = self.services.background.as_ref().map(|b| &b.runtime);
        Some(Ok(self.services.remote.snapshot(rt)))
    }
    fn remote_refresh(&mut self) {
        if let Some(rt) = self.services.background.as_ref().map(|b| &b.runtime) {
            self.services.remote.refresh(rt);
        }
    }
    fn remote_begin_pairing(
        &mut self,
        transport: aiden_feature_settings::remote_access::RemotePairingTransport,
    ) -> Result<aiden_feature_settings::remote_access::RemoteBeginPairingResult, String> {
        let rt = self
            .services
            .background
            .as_ref()
            .map(|b| &b.runtime)
            .ok_or_else(|| "Remote Access is unavailable.".to_owned())?;
        self.services.remote.begin_pairing(rt, transport)
    }
    fn remote_setup_pairing(
        &mut self,
        transport: aiden_feature_settings::remote_access::RemotePairingTransport,
        review: &aiden_feature_settings::remote_access::RemoteSetupReview,
    ) -> Result<aiden_feature_settings::remote_access::RemoteBeginPairingResult, String> {
        let rt = self
            .services
            .background
            .as_ref()
            .map(|b| &b.runtime)
            .ok_or_else(|| "Remote Access is unavailable.".to_owned())?;
        self.services.remote.setup_pairing(rt, transport, review)
    }
    fn remote_close_pairing(&mut self, session_id: &str) -> Result<bool, String> {
        let Some(rt) = self.services.background.as_ref().map(|b| &b.runtime) else {
            return Ok(false);
        };
        self.services.remote.close_pairing(rt, session_id)
    }
    fn remote_set_enabled(
        &mut self,
        enabled: bool,
    ) -> Result<aiden_feature_settings::remote_access::RemoteSettingsSnapshot, String> {
        let rt = self
            .services
            .background
            .as_ref()
            .map(|b| &b.runtime)
            .ok_or_else(|| "Remote Access is unavailable.".to_owned())?;
        self.services.remote.set_enabled(rt, enabled)
    }
    fn remote_set_display_name(
        &mut self,
        name: &str,
    ) -> Result<aiden_feature_settings::remote_access::RemoteSettingsSnapshot, String> {
        let rt = self
            .services
            .background
            .as_ref()
            .map(|b| &b.runtime)
            .ok_or_else(|| "Remote Access is unavailable.".to_owned())?;
        self.services.remote.set_display_name(rt, name)
    }
    fn remote_set_connection_mode(
        &mut self,
        mode: aiden_feature_settings::remote_access::RemoteConnectionMode,
    ) -> Result<aiden_feature_settings::remote_access::RemoteSettingsSnapshot, String> {
        let rt = self
            .services
            .background
            .as_ref()
            .map(|b| &b.runtime)
            .ok_or_else(|| "Remote Access is unavailable.".to_owned())?;
        self.services.remote.set_connection_mode(rt, mode)
    }
    fn remote_revoke_device(
        &mut self,
        device_id: &str,
    ) -> Result<aiden_feature_settings::remote_access::RemoteSettingsSnapshot, String> {
        let rt = self
            .services
            .background
            .as_ref()
            .map(|b| &b.runtime)
            .ok_or_else(|| "Remote Access is unavailable.".to_owned())?;
        self.services.remote.revoke_device(rt, device_id)
    }
    fn remote_move_to_available_port(
        &mut self,
    ) -> Result<aiden_feature_settings::remote_access::RemoteSettingsSnapshot, String> {
        let rt = self
            .services
            .background
            .as_ref()
            .map(|b| &b.runtime)
            .ok_or_else(|| "Remote Access is unavailable.".to_owned())?;
        self.services.remote.move_to_available_port(rt)
    }
    fn remote_set_accept_pairing_requests(
        &mut self,
        accept: bool,
    ) -> Result<aiden_feature_settings::remote_access::RemoteSettingsSnapshot, String> {
        self.services.remote.set_accept_pairing_requests(accept)?;
        let rt = self.services.background.as_ref().map(|b| &b.runtime);
        Ok(self.services.remote.snapshot(rt))
    }
    fn remote_connect_tailscale(
        &mut self,
    ) -> Result<aiden_feature_settings::remote_access::RemoteSettingsSnapshot, String> {
        let rt = self
            .services
            .background
            .as_ref()
            .map(|b| &b.runtime)
            .ok_or_else(|| "Remote Access is unavailable.".to_owned())?;
        self.services.remote.connect_tailscale(rt)
    }
    fn remote_disconnect_tailscale(
        &mut self,
    ) -> Result<aiden_feature_settings::remote_access::RemoteSettingsSnapshot, String> {
        let rt = self
            .services
            .background
            .as_ref()
            .map(|b| &b.runtime)
            .ok_or_else(|| "Remote Access is unavailable.".to_owned())?;
        self.services.remote.disconnect_tailscale(rt)
    }
    fn remote_review_tailscale_takeover(
        &mut self,
    ) -> Result<aiden_feature_settings::remote_access::RemoteTakeoverReview, String> {
        let rt = self
            .services
            .background
            .as_ref()
            .map(|b| &b.runtime)
            .ok_or_else(|| "Remote Access is unavailable.".to_owned())?;
        self.services.remote.review_tailscale_takeover(rt)
    }
    fn remote_take_over_tailscale(
        &mut self,
        token: &str,
    ) -> Result<aiden_feature_settings::remote_access::RemoteSettingsSnapshot, String> {
        let rt = self
            .services
            .background
            .as_ref()
            .map(|b| &b.runtime)
            .ok_or_else(|| "Remote Access is unavailable.".to_owned())?;
        self.services.remote.take_over_tailscale(rt, token)
    }
    fn remote_reconcile_tailscale(
        &mut self,
    ) -> Result<aiden_feature_settings::remote_access::RemoteSettingsSnapshot, String> {
        let rt = self
            .services
            .background
            .as_ref()
            .map(|b| &b.runtime)
            .ok_or_else(|| "Remote Access is unavailable.".to_owned())?;
        self.services.remote.reconcile_tailscale(rt)
    }
    fn remote_pairing_requests(&self) -> Vec<aiden_feature_settings::remote_access::RemotePairingRequestPrompt> {
        self.services.remote.pairing_request_prompts()
    }
    fn remote_remove_approved_root(
        &mut self,
        root_id: &str,
    ) -> Result<aiden_feature_settings::remote_access::RemoteSettingsSnapshot, String> {
        let rt = self
            .services
            .background
            .as_ref()
            .map(|b| &b.runtime)
            .ok_or_else(|| "Remote Access is unavailable.".to_owned())?;
        self.services.remote.remove_approved_root(rt, root_id)
    }
    /// `remote:addApprovedRoot`: choose the folder in the native picker, then approve it.
    fn remote_add_approved_root_dialog(&mut self, tx: &mut Tx) -> bool {
        tx.open_folder(
            rune::FileDialogOptions { title: "Approve a folder".to_owned(), ..rune::FileDialogOptions::default() },
            |s: &mut App, result, _tx: &mut Tx| {
                let Ok(Some(folder)) = result else { return };
                s.approve_remote_root(&folder);
            },
        );
        true
    }
    fn remote_respond_pairing_request(&mut self, request_id: &str, allow: bool) -> Result<(), String> {
        if let Some(rt) = self.services.background.as_ref().map(|b| &b.runtime) {
            let _ = self.services.remote.respond_pairing_request(rt, request_id, allow)?;
        }
        Ok(())
    }
    fn configured_skills(&self) -> Vec<aiden_feature_settings::ConfiguredSkillView> {
        self.services
            .config
            .list_skills()
            .unwrap_or_default()
            .iter()
            .filter_map(aiden_skills::configured_skill_from_value)
            .map(|s| aiden_feature_settings::ConfiguredSkillView {
                id: s.id,
                name: s.name,
                description: s.description,
                instructions: s.instructions,
                enabled: s.enabled,
            })
            .collect()
    }
    fn discovered_skills(&self) -> Vec<aiden_feature_settings::DiscoveredSkillView> {
        let ws_id =
            self.composer_snap.active_workspace_id.clone().or_else(|| self.workspaces.first().map(|w| w.id.clone()));
        let Some(ws_id) = ws_id else {
            return Vec::new();
        };
        crate::turns::skills::catalog_for_workspace(self, &ws_id)
            .into_iter()
            .map(|s| aiden_feature_settings::DiscoveredSkillView {
                invocation_id: s.invocation_id,
                name: s.name,
                description: s.description,
                source: s.source.to_owned(),
                available: s.available,
                unavailable_reason: s.unavailable_reason,
            })
            .collect()
    }
    fn save_skill(&mut self, skill: &aiden_feature_settings::ConfiguredSkillView) -> Result<(), String> {
        let value = aiden_json::json!({
            "id": skill.id,
            "name": skill.name,
            "description": skill.description,
            "instructions": skill.instructions,
            "enabled": skill.enabled,
        });
        crate::turns::skills::save_skill(self, &value)?;
        self.sync();
        Ok(())
    }
    fn remove_skill(&mut self, id: &str) -> Result<(), String> {
        crate::turns::skills::remove_skill(self, id)?;
        self.sync();
        Ok(())
    }
    fn mcp_servers(&self) -> Result<Vec<aiden_mcp::server::McpServer>, String> {
        Ok(self.services.mcp.configured_servers())
    }
    fn mcp_presets(&self) -> Result<Vec<aiden_mcp::handlers::McpPresetStateRecord>, String> {
        Ok(super::mcp_controls::mcp_controls(self).presets())
    }
    fn mcp_live_status(&self) -> Vec<aiden_mcp::status_events::McpLiveStatus> {
        self.services.mcp.live_statuses()
    }
    fn mcp_tool_list(&self, server_id: &str) -> Option<Vec<aiden_mcp::status_events::McpToolSummary>> {
        self.services.mcp.tool_list(server_id)
    }
    fn mcp_save(
        &mut self,
        server: &aiden_mcp::server::McpServer,
        options: aiden_feature_settings::mcp::McpSaveOptions,
    ) -> aiden_feature_settings::mcp::McpHostCall<aiden_mcp::server::McpServer> {
        let request = aiden_chat_orchestration::mcp::controls::McpSaveRequest {
            approve_launch: options.approve_launch,
            from_editor: options.from_editor,
        };
        let controls = super::mcp_controls::mcp_controls(self);
        let result = self
            .services
            .credential_snapshot
            .mutate_and_sync(|| controls.save(server, request).map_err(crate::credential_snapshot::SnapshotMutErr))
            .map_err(|err| err.0);
        if let Ok(saved) = &result {
            self.services.mcp.disconnect(&server.id);
            self.sync();
            // `prewarmMcpServers([saved])`: saving (or enabling) connects in the background so
            // the next turn is warm, and the row's live status updates when it lands.
            if saved.enabled {
                let mcp = std::sync::Arc::clone(&self.services.mcp);
                let wake = self.services.wake.clone();
                let id = saved.id.clone();
                std::thread::spawn(move || {
                    drop(mcp.status(&id));
                    wake.wake();
                });
            }
        }
        aiden_feature_settings::mcp::McpHostCall::Ready(result)
    }
    fn mcp_remove(&mut self, server_id: &str) -> Result<(), String> {
        let stores = std::sync::Arc::clone(&self.services.stores);
        let mcp = std::sync::Arc::clone(&self.services.mcp);
        let controls = super::mcp_controls::mcp_controls(self);
        let cleanup = self
            .services
            .credential_snapshot
            .mutate_and_sync(|| {
                controls
                    .remove(server_id, &|| {
                        stores
                            .portable
                            .update(
                                |doc| {
                                    if let Some(arr) = doc
                                        .as_object_mut()
                                        .and_then(|o| o.get_mut("mcpServers"))
                                        .and_then(aiden_json::Value::as_array_mut)
                                    {
                                        arr.retain(|item| {
                                            item.get("id").and_then(aiden_json::Value::as_str) != Some(server_id)
                                        });
                                    }
                                    Ok(())
                                },
                                &|| true,
                                None,
                            )
                            .map_err(|err| err.to_string())?;
                        mcp.status_registry().forget(server_id);
                        Ok(())
                    })
                    .map_err(crate::credential_snapshot::SnapshotMutErr)
            })
            .map_err(|err| err.0);
        self.sync();
        cleanup
    }
    fn mcp_reconnect(&mut self) -> Result<(), String> {
        self.services.mcp.reconnect_all();
        self.sync();
        Ok(())
    }
    fn mcp_status(&mut self, server_id: &str) -> Result<aiden_mcp::status::McpStatusView, String> {
        Ok(self.services.mcp.status(server_id))
    }
    fn mcp_test_draft(
        &mut self,
        draft: &aiden_mcp::server::McpServer,
        api_key: Option<&str>,
    ) -> Result<aiden_mcp::status::McpStatusView, String> {
        super::mcp_controls::mcp_controls(self).test_draft(draft, api_key)
    }
    fn mcp_launch_approvals(&self) -> Vec<aiden_feature_settings::mcp::McpPendingLaunchApproval> {
        super::mcp_controls::mcp_controls(self)
            .launch_approvals()
            .unwrap_or_default()
            .into_iter()
            .map(|view| aiden_feature_settings::mcp::McpPendingLaunchApproval {
                server_id: view.approval.server_id,
                fingerprint: view.approval.fingerprint,
                command: view.approval.command,
                args: view.approval.args,
                // Generic cards show names only; stored values never reach the UI.
                env: view
                    .env
                    .into_iter()
                    .map(|entry| aiden_feature_settings::mcp::McpPendingEnvEntry {
                        name: entry.name,
                        value: None,
                        unavailable: entry.unavailable,
                    })
                    .collect(),
            })
            .collect()
    }
    fn mcp_approve_launch(&mut self, server_id: &str, fingerprint: &str) -> Result<bool, String> {
        super::mcp_controls::mcp_controls(self).approve_launch(server_id, fingerprint)?;
        self.sync();
        Ok(true)
    }
    fn mcp_dependents(&self, server_id: &str) -> aiden_mcp::dependents::McpServerDependents {
        // NOTE S-final2: `mcp:dependents` — the scheduled tasks whose approved MCP scope names the
        // server (`scheduledTasksUsingMcpServer`), from the task list the scheduler keeps current;
        // Bots (v0.4) come from the controls, which have none yet.
        let scopes: Vec<aiden_mcp::dependents::ScheduledTaskScope> = self
            .scheduled
            .view_state
            .tasks
            .iter()
            .map(|task| aiden_mcp::dependents::ScheduledTaskScope {
                id: task.id.clone(),
                name: task.name.clone(),
                mcp_server_ids: task.mcp_server_ids.clone(),
                mcp_server_bindings: task
                    .mcp_server_bindings
                    .as_ref()
                    .map(|bindings| bindings.iter().map(|binding| binding.id.clone()).collect()),
            })
            .collect();
        let mut dependents = super::mcp_controls::mcp_controls(self).dependents(server_id).unwrap_or_default();
        dependents.schedules = aiden_mcp::dependents::scheduled_tasks_using_mcp_server(server_id, &scopes);
        dependents
    }
    fn mcp_mac_app_status(&self, preset_id: &str) -> aiden_feature_settings::mcp::McpMacAppStatusView {
        super::mcp_controls::mcp_controls(self).mac_app_status(preset_id).map_or_else(
            |_| aiden_feature_settings::mcp::McpMacAppStatusView::default(),
            |status| aiden_feature_settings::mcp::McpMacAppStatusView {
                supported: status.supported,
                installed: status.installed,
                open: status.open,
                command: status.command,
            },
        )
    }
    fn mcp_open_mac_app(&mut self, preset_id: &str) -> Result<bool, String> {
        super::mcp_controls::mcp_controls(self).open_mac_app(preset_id)?;
        Ok(true)
    }
    fn mcp_authorize(
        &mut self,
        server: &aiden_mcp::server::McpServer,
    ) -> aiden_feature_settings::mcp::McpHostCall<aiden_feature_settings::mcp::McpAuthorizeResult> {
        // The sign-in waits for the browser (up to five minutes), so it runs off the UI thread and
        // settles through `AppEvent::McpAuthorizeFinished`; "Cancel sign-in" stays responsive.
        super::mcp_controls::start_authorize(self, server);
        aiden_feature_settings::mcp::McpHostCall::Pending
    }
    fn mcp_cancel_authorize(&mut self, server_id: &str) -> Result<bool, String> {
        super::mcp_controls::mcp_controls(self).cancel_authorize(server_id)
    }
    fn mcp_sign_out(&mut self, server_id: &str) -> Result<(), String> {
        super::mcp_controls::mcp_controls(self).sign_out(server_id)
    }
    /// `mcp:oauthStatus`: the stored sign-in state plus whether this device approved a provider key
    /// for the exact saved connection.
    fn mcp_oauth_status(&self, server_id: &str) -> aiden_feature_settings::mcp::McpOAuthStatusView {
        let server = self.services.mcp.configured_servers().into_iter().find(|server| server.id == server_id);
        let sign_in = match (&server, self.services.mcp.oauth()) {
            (Some(server), Some(oauth)) if server.oauth => oauth.sign_in_state(server),
            _ => aiden_mcp_oauth::session::McpOAuthSignInState {
                authorized: false,
                needs_sign_in: false,
                has_session: false,
            },
        };
        let provider_authorized = match (&server, self.services.mcp.provider_auth()) {
            (Some(server), Some(auth)) => auth.has_grant(server).unwrap_or(false),
            _ => false,
        };
        aiden_feature_settings::mcp::McpOAuthStatusView {
            authorized: sign_in.authorized,
            needs_sign_in: sign_in.needs_sign_in,
            has_session: sign_in.has_session,
            provider_authorized,
        }
    }
    /// `mcp:providerAuth`: the explicit consent action. The saved record must still be the one the
    /// person saw, the live connection goes, and the grant is written inside the publication fence.
    fn mcp_provider_auth(&mut self, server: &aiden_mcp::server::McpServer, allowed: bool) -> Result<(), String> {
        let configured = self
            .services
            .mcp
            .configured_servers()
            .into_iter()
            .find(|item| item.id == server.id)
            .ok_or_else(|| "This MCP server is no longer configured.".to_owned())?;
        if !aiden_mcp::config_lease::same_mcp_runtime_connection(
            Some(&aiden_mcp::config_lease::mcp_runtime_connection_snapshot(&configured)),
            Some(&aiden_mcp::config_lease::mcp_runtime_connection_snapshot(server)),
        ) {
            return Err("This MCP server configuration changed. Try again.".to_owned());
        }
        let auth = self
            .services
            .mcp
            .provider_auth()
            .ok_or_else(|| "Provider key sharing isn’t available in this build yet.".to_owned())?;
        self.services.mcp.disconnect(&server.id);
        self.services.mcp.publish_credential_change(&server.id, || auth.set_grant(server, allowed))?;
        self.sync();
        Ok(())
    }
    /// `providers:list`'s shareable providers for the Connectors editor.
    fn mcp_shareable_providers(&self) -> Vec<aiden_feature_settings::mcp::McpShareableProviderView> {
        super::mcp_controls::shareable_providers(self)
    }
    /// `mcp:composioWatch:inspect`: explicit Settings metadata check (`calendar_read = false`) or
    /// Calendar read check (`calendar_read = true`) backed by `services.bots.runtime`.
    fn mcp_inspect_composio_watch(
        &mut self,
        calendar_read: bool,
    ) -> aiden_feature_settings::mcp::McpHostCall<aiden_feature_settings::mcp::McpWatchInspectResult> {
        let configured = self
            .services
            .mcp
            .configured_servers()
            .into_iter()
            .find(|s| s.id == "composio" || s.preset_id.as_deref() == Some("composio"));
        // An injected e2e inspector still answers first; every other call runs the real probe.
        if let Ok(answer) = self.services.bots.runtime.inspect_composio_watch(configured.clone(), calendar_read)
            && !crate::bots::routine_events::is_unwired_composio_probe_answer(&answer)
        {
            return aiden_feature_settings::mcp::McpHostCall::Ready(Ok(
                aiden_feature_settings::mcp::McpWatchInspectResult { message: answer },
            ));
        }
        let res = crate::bots::routine_events::inspect_composio_watch_message(self, configured, calendar_read);
        aiden_feature_settings::mcp::McpHostCall::Ready(res)
    }
    /// `mcp:setPresetKey`: store (or clear) a preset's API key under its bound secret id. The key
    /// never enters `config.json`; the preset state reads `ready` from the encrypted store.
    fn mcp_set_preset_key(&mut self, server_id: &str, key: &str) -> Result<bool, String> {
        let preset = aiden_mcp::presets::get_mcp_preset_for_server_id(server_id)
            .ok_or_else(|| "This MCP preset does not accept an API key.".to_owned())?;
        if !matches!(preset.auth, aiden_mcp::catalog::McpPresetAuth::ApiKey { .. }) {
            return Err("This MCP preset does not accept an API key.".to_owned());
        }
        let value = key.trim();
        let configured = self
            .services
            .mcp
            .configured_servers()
            .into_iter()
            .find(|server| server.id == server_id)
            .ok_or_else(|| "This MCP server is no longer configured.".to_owned())?;
        // `replaceMcpCredentialAfterDisconnect`: the live connection goes before its key changes.
        self.services.mcp.disconnect(server_id);
        let secret_id = aiden_mcp::presets::preset_secret_id(server_id);
        let binding = aiden_mcp::credentials::mcp_preset_key_binding(&configured);
        let store = std::sync::Arc::clone(&self.services.provider_services.key_store);
        if value.is_empty() {
            store.delete_key(&secret_id).map_err(|error| error.to_string())?;
        } else {
            store.set_provider_key(&secret_id, value, &binding).map_err(|error| error.to_string())?;
        }
        self.sync();
        Ok(!value.is_empty())
    }
    fn web_search_snapshot(&self) -> Result<aiden_feature_settings::web_search::WebSearchSnapshot, String> {
        super::web_search::web_search_snapshot(self)
    }
    fn web_search_set_enabled(
        &mut self,
        enabled: bool,
    ) -> Result<aiden_feature_settings::web_search::WebSearchSnapshot, String> {
        super::web_search::web_search_set_enabled(self, enabled)
    }
    fn web_search_set_selection(
        &mut self,
        selection: &aiden_web::search::registry::Selection,
    ) -> Result<aiden_feature_settings::web_search::WebSearchSnapshot, String> {
        super::web_search::web_search_set_selection(self, selection)
    }
    fn web_search_set_automatic_route(
        &mut self,
        route: &[aiden_web::search::registry::RouteEntry],
    ) -> Result<aiden_feature_settings::web_search::WebSearchSnapshot, String> {
        super::web_search::web_search_set_automatic_route(self, route)
    }
    fn web_search_set_provider_config(
        &mut self,
        provider_id: &str,
        config: &aiden_web::search::registry::ProviderConfig,
    ) -> Result<aiden_feature_settings::web_search::WebSearchSnapshot, String> {
        super::web_search::web_search_set_provider_config(self, provider_id, config)
    }
    fn web_search_set_credential(
        &mut self,
        provider_id: &str,
        key: &str,
    ) -> Result<aiden_feature_settings::web_search::WebSearchSnapshot, String> {
        super::web_search::web_search_set_credential(self, provider_id, key)
    }
    fn web_search_remove_credential(
        &mut self,
        provider_id: &str,
    ) -> Result<aiden_feature_settings::web_search::WebSearchSnapshot, String> {
        super::web_search::web_search_remove_credential(self, provider_id)
    }
    fn web_search_consent_existing_auth(
        &mut self,
        source_provider_id: &str,
        model_id: &str,
    ) -> Result<aiden_feature_settings::web_search::WebSearchSnapshot, String> {
        super::web_search::web_search_consent_existing_auth(self, source_provider_id, model_id)
    }
    fn web_search_revoke_existing_auth(
        &mut self,
    ) -> Result<aiden_feature_settings::web_search::WebSearchSnapshot, String> {
        super::web_search::web_search_revoke_existing_auth(self)
    }
    fn web_search_key_pool_get(&self, provider_id: &str) -> Result<aiden_web::search::key_pool::RendererState, String> {
        super::web_search::web_search_key_pool_get(self, provider_id)
    }
    fn web_search_key_pool_add(
        &mut self,
        provider_id: &str,
        key: &str,
        label: Option<&str>,
    ) -> Result<aiden_web::search::key_pool::RendererState, String> {
        super::web_search::web_search_key_pool_add(self, provider_id, key, label)
    }
    fn web_search_key_pool_remove(
        &mut self,
        provider_id: &str,
        entry_id: &str,
    ) -> Result<aiden_web::search::key_pool::RendererState, String> {
        super::web_search::web_search_key_pool_remove(self, provider_id, entry_id)
    }
    fn web_search_key_pool_reorder(
        &mut self,
        provider_id: &str,
        ordered_ids: &[String],
    ) -> Result<aiden_web::search::key_pool::RendererState, String> {
        super::web_search::web_search_key_pool_reorder(self, provider_id, ordered_ids)
    }
    fn web_search_key_pool_set_strategy(
        &mut self,
        provider_id: &str,
        strategy: aiden_web::search::key_pool::KeyPoolStrategy,
    ) -> Result<aiden_web::search::key_pool::RendererState, String> {
        super::web_search::web_search_key_pool_set_strategy(self, provider_id, strategy)
    }
    fn web_search_key_pool_reset_cooldown(
        &mut self,
        provider_id: &str,
        entry_id: &str,
    ) -> Result<aiden_web::search::key_pool::RendererState, String> {
        super::web_search::web_search_key_pool_reset_cooldown(self, provider_id, entry_id)
    }
    fn web_fetch_snapshot(&self) -> Option<aiden_feature_settings::web_search::WebFetchSnapshot> {
        super::web_search::web_fetch_snapshot(self)
    }
    fn web_fetch_set_enabled(
        &mut self,
        enabled: bool,
    ) -> Result<aiden_feature_settings::web_search::WebFetchSnapshot, String> {
        super::web_search::web_fetch_set_enabled(self, enabled)
    }
    fn web_fetch_set_extract_enabled(
        &mut self,
        enabled: bool,
    ) -> Result<aiden_feature_settings::web_search::WebFetchSnapshot, String> {
        super::web_search::web_fetch_set_extract_enabled(self, enabled)
    }
    fn web_fetch_set_extract_account_id(
        &mut self,
        account_id: Option<&str>,
    ) -> Result<aiden_feature_settings::web_search::WebFetchSnapshot, String> {
        super::web_search::web_fetch_set_extract_account_id(self, account_id)
    }
    fn web_search_open_url(&mut self, url: &str) {
        drop(self.open_external(url));
    }
    /// `useProviders()` for Context & Limits: `None` until the list is read.
    fn limits_providers(&self) -> Option<Vec<aiden_feature_settings::limits::LimitsProviderView>> {
        self.providers.loaded.then(|| {
            self.providers
                .list
                .iter()
                .map(|provider| aiden_feature_settings::limits::LimitsProviderView {
                    id: provider.id.clone(),
                    base_url: (!provider.base_url.is_empty()).then(|| provider.base_url.clone()),
                    deployment: provider.deployment.clone(),
                    has_key: provider.has_key,
                    credential_type: provider.credential_type.clone(),
                    models: provider.models.clone(),
                })
                .collect()
        })
    }
    fn limits_providers_error(&self) -> bool {
        self.providers.load_error.is_some()
    }
    /// `settings:setCompactionModelBudget(modelKey, budget)` through the real config store.
    fn set_compaction_model_budget(
        &mut self,
        model_key: &str,
        budget: Option<&aiden_json::Object>,
    ) -> Result<(), String> {
        self.services.config.set_compaction_model_budget(model_key, budget).map_err(|e| e.to_string())?;
        self.reload_settings();
        self.sync();
        Ok(())
    }
    fn approval_model_choices(&self) -> Vec<(String, String, String)> {
        self.providers
            .list
            .iter()
            .filter(|p| p.has_key && !p.models.is_empty())
            .flat_map(|p| {
                let label = if p.label.is_empty() { p.id.clone() } else { p.label.clone() };
                p.models.iter().map(move |m| (p.id.clone(), label.clone(), m.clone()))
            })
            .collect()
    }
    fn approval_rules_rows(&self) -> Option<&[aiden_approvals::rules_page::ApprovalRuleRow]> {
        Some(&self.approval_rules.rows)
    }
    fn approval_rules_error(&self) -> Option<&str> {
        self.approval_rules.error.as_deref()
    }
    fn approval_rules_unreadable(&self) -> bool {
        self.approval_rules.unreadable
    }
    fn approval_rules_picker_options(&self) -> Option<&[aiden_approvals::rules_page::ApprovalRulePickerOption]> {
        Some(&self.approval_rules.picker)
    }
    fn approval_rules_open_add(&mut self, _decision: aiden_approvals::approval_rules::ApprovalRuleDecision) {
        super::approval_rules::refresh_cache(self);
    }
    fn approval_rules_decide(
        &mut self,
        row: &aiden_approvals::rules_page::ApprovalRuleRow,
        decision: aiden_approvals::approval_rules::ApprovalRuleDecision,
    ) {
        super::approval_rules::decide(self, row, decision);
    }
    fn approval_rules_hand_off(&mut self, row: &aiden_approvals::rules_page::ApprovalRuleRow, on: bool) {
        super::approval_rules::hand_off(self, row, on);
    }
    fn approval_rules_remove(&mut self, row: &aiden_approvals::rules_page::ApprovalRuleRow) {
        super::approval_rules::remove(self, row);
    }
    fn approval_rules_add(
        &mut self,
        input: aiden_approvals::approval_rules::ApprovalRuleAddInput,
    ) -> Result<(), String> {
        super::approval_rules::add(self, input)
    }
    fn approval_rules_retry(&mut self) {
        super::approval_rules::refresh_cache(self);
    }
    fn approval_rules_refresh(&mut self) {
        super::approval_rules::refresh_file(self);
    }
    fn approval_rules_set_aside(&mut self) {
        super::approval_rules::set_aside(self);
    }

    // NOTE G-hooksgoals: Settings → Hooks backed by `aiden_hooks::HookHandlers`.
    // NOTE R-hooksgoals: read through crate::chat_hooks::cached_overview (no file scan per render).
    fn hooks_overview(&self) -> Option<aiden_hooks::HooksOverview> {
        crate::chat_hooks::cached_overview(&self.paths.user_data, || {
            let handlers = self.hook_handlers();
            let value = run_hooks_async(handlers.handle("hooks:list", &[])).ok()?;
            serde_json::from_value(value).ok()
        })
    }

    fn hooks_run_log(&self, hook_id: &str) -> Option<Vec<aiden_hooks::types::HookRunRecord>> {
        let handlers = self.hook_handlers();
        let value = run_hooks_async(handlers.handle("hooks:runLog", &[serde_json::json!(hook_id)])).ok()?;
        serde_json::from_value(value).ok()
    }

    fn hooks_set_paused(&mut self, paused: bool) -> Result<(), String> {
        crate::chat_hooks::invalidate_overview();
        let handlers = self.hook_handlers();
        run_hooks_async(handlers.handle("hooks:setPaused", &[serde_json::json!(paused)])).map(|_| ())
    }

    fn hooks_set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        crate::chat_hooks::invalidate_overview();
        let handlers = self.hook_handlers();
        run_hooks_async(handlers.handle("hooks:setEnabled", &[serde_json::json!(id), serde_json::json!(enabled)]))
            .map(|_| ())
    }

    fn hooks_approve_digest(&mut self, id: &str, digest: &str) -> Result<(), String> {
        crate::chat_hooks::invalidate_overview();
        let handlers = self.hook_handlers();
        let value = run_hooks_async(
            handlers.handle("hooks:approveDigest", &[serde_json::json!(id), serde_json::json!(digest)]),
        )?;
        hook_handler_ok(&value)
    }

    fn hooks_approve_proposal(&mut self, id: &str) -> Result<(), String> {
        crate::chat_hooks::invalidate_overview();
        let handlers = self.hook_handlers();
        let value = run_hooks_async(handlers.handle("hooks:approveProposal", &[serde_json::json!(id)]))?;
        hook_handler_ok(&value)
    }

    fn hooks_reject_proposal(&mut self, id: &str) -> Result<(), String> {
        crate::chat_hooks::invalidate_overview();
        let handlers = self.hook_handlers();
        let _ = run_hooks_async(handlers.handle("hooks:rejectProposal", &[serde_json::json!(id)]))?;
        Ok(())
    }

    fn hooks_save(&mut self, input: aiden_feature_settings::hooks::SaveHookInput) -> Result<(), String> {
        crate::chat_hooks::invalidate_overview();
        let scope = match input.scope {
            aiden_hooks::HookScope::Global => serde_json::json!({ "kind": "global" }),
            aiden_hooks::HookScope::Workspace { workspace_root } => {
                serde_json::json!({ "kind": "workspace", "workspaceRoot": workspace_root })
            }
            aiden_hooks::HookScope::Chat { chat_id } => serde_json::json!({ "kind": "chat", "chatId": chat_id }),
            aiden_hooks::HookScope::Bot { bot_id } => serde_json::json!({ "kind": "bot", "botId": bot_id }),
        };
        let mut req = serde_json::Map::new();
        req.insert("scope".to_owned(), scope);
        req.insert("event".to_owned(), serde_json::Value::String(input.event.as_str().to_owned()));
        req.insert("command".to_owned(), serde_json::Value::String(input.command));
        if let Some(id) = input.id {
            req.insert("id".to_owned(), serde_json::Value::String(id));
        }
        if let Some(matcher) = input.matcher {
            req.insert("matcher".to_owned(), serde_json::Value::String(matcher));
        }
        if let Some(name) = input.name {
            req.insert("name".to_owned(), serde_json::Value::String(name));
        }
        if let Some(t) = input.timeout {
            req.insert("timeout".to_owned(), serde_json::json!(t));
        }
        if let Some(a) = input.r#async {
            req.insert("async".to_owned(), serde_json::Value::Bool(a));
        }
        if let Some(fc) = input.fail_closed {
            req.insert("failClosed".to_owned(), serde_json::Value::Bool(fc));
        }
        if let Some(env_allow) = input.env_allow {
            req.insert("envAllow".to_owned(), serde_json::json!(env_allow));
        }
        let handlers = self.hook_handlers();
        let value = run_hooks_async(handlers.handle("hooks:save", &[serde_json::Value::Object(req)]))?;
        hook_handler_ok(&value)
    }

    fn hooks_test(&mut self, id: &str, digest: &str) -> Result<aiden_hooks::HookTestResult, String> {
        let handlers = self.hook_handlers();
        match run_hooks_async(handlers.test_saved(id, digest))? {
            Ok(res) => Ok(res),
            Err(reason) => Err(reason),
        }
    }

    fn hooks_delete(&mut self, id: &str) -> Result<(), String> {
        crate::chat_hooks::invalidate_overview();
        let handlers = self.hook_handlers();
        let value = run_hooks_async(handlers.handle("hooks:delete", &[serde_json::json!(id)]))?;
        hook_handler_ok(&value)
    }

    fn computer_use_status(&self) -> Option<Result<aiden_computer_use::platform::ComputerUseStatus, String>> {
        self.services.computer_use.status_snapshot()
    }

    fn computer_use_set_enabled(
        &mut self,
        enabled: bool,
    ) -> Result<aiden_computer_use::platform::ComputerUseStatus, String> {
        let status = self.services.computer_use.set_enabled(enabled)?;
        self.reload_settings();
        Ok(status)
    }

    fn computer_use_refresh_status(&mut self) -> Result<aiden_computer_use::platform::ComputerUseStatus, String> {
        self.services.computer_use.refresh_status()
    }

    fn computer_use_request_permissions(&mut self) -> Result<aiden_computer_use::platform::ComputerUseStatus, String> {
        self.services.computer_use.request_permissions()
    }

    fn computer_use_reset_chat_grants(&mut self) -> Result<usize, String> {
        // `configStore.setSettings({ computerUseAlwaysAllow: false })` goes through the settings
        // service (its effects revoke live grants), so the reset's own clear has nothing left to do.
        self.services
            .settings
            .set(&aiden_json::json!({ "computerUseAlwaysAllow": false }))
            .map_err(|e| e.to_string())?;
        let cleared = self.services.computer_use.reset_chat_grants(&|| Ok(()))?;
        self.reload_settings();
        self.reload_chats();
        Ok(cleared)
    }

    fn form_fill_model_state(&self) -> Option<String> {
        Some(self.services.computer_use.form_fill_model_state())
    }

    fn form_fill_remove_model(&mut self) -> Result<(), String> {
        self.services.computer_use.form_fill_remove_model()
    }

    fn bot_computers_supported(&self) -> bool {
        self.services.bot_computers.supported()
    }

    fn bot_computers_status(&self) -> Option<Result<aiden_bot_computers::shared::BotComputersStatus, String>> {
        let live = self.services.bot_computers.status_snapshot();
        if let Some(Ok(status)) = live {
            let waiting = matches!(
                status.setup,
                aiden_bot_computers::shared::BotComputerSetupState::BuildingBase { permissions: Some(_), .. }
            );
            if !waiting {
                self.services.bot_computers.forget_base_screen();
            }
            return Some(Ok(status));
        }
        if let Some(retried) = self.settings_ui.bot_computers.retried_status.clone() {
            return Some(retried);
        }
        live
    }

    fn bot_computers_set_up(&mut self) -> Result<(), String> {
        self.settings_ui.bot_computers.retried_status = None;
        self.services.bot_computers.set_up()
    }

    fn bot_computers_cancel_set_up(&mut self) -> Result<(), String> {
        self.services.bot_computers.cancel_set_up()
    }

    fn bot_computers_update_base(&mut self) -> Result<(), String> {
        self.services.bot_computers.update_base()
    }

    fn bot_computers_set_up_element_control(&mut self) -> Result<(), String> {
        self.services.bot_computers.set_up_element_control()
    }

    fn bot_computers_check_permissions(&mut self) -> Result<(), String> {
        self.services.bot_computers.check_permissions()
    }

    fn bot_computers_skip_permissions(&mut self) -> Result<(), String> {
        self.services.bot_computers.skip_permissions()
    }

    fn bot_computers_retry_base_screen(&mut self) -> Result<(), String> {
        self.services.bot_computers.forget_base_screen();
        self.sync();
        Ok(())
    }

    fn bot_computers_base_screen(
        &self,
        look: &aiden_feature_settings::Look,
    ) -> aiden_feature_settings::bot_computers::BotComputersBaseScreen {
        use aiden_feature_settings::bot_computers::BotComputersBaseScreen;

        use crate::bot_computers::BaseScreenLoan;
        match self.services.bot_computers.base_screen() {
            BaseScreenLoan::Idle | BaseScreenLoan::Asking => BotComputersBaseScreen::Connecting,
            BaseScreenLoan::Lent { host_id, device_id } => BotComputersBaseScreen::Live {
                surface: self.services.bot_computers.base_screen_surface(&host_id, &device_id, look),
                host_id,
                device_id,
            },
            BaseScreenLoan::Refused(error) => BotComputersBaseScreen::Error(error),
        }
    }

    fn bot_computers_retry_status(&mut self) {
        if !self.services.bot_computers.supported() {
            return;
        }
        if let Some(handle) = self.services.bot_computers.handle() {
            let host = self.services.bot_computers.host();
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            handle.spawn(async move {
                drop(tx.send(host.status().await.map_err(|e| e.message)));
            });
            // Try again never freezes the window: a computer that stays silent keeps the old answer.
            if let Ok(status) = rx.recv_timeout(std::time::Duration::from_secs(2)) {
                self.settings_ui.bot_computers.retried_status = Some(status);
            }
        }
        self.sync();
    }

    fn bot_computers_update_settings(
        &mut self,
        patch: aiden_bot_computers::shared::BotComputersSettingsPatch,
    ) -> Result<(), String> {
        self.services.bot_computers.update_settings(patch)
    }

    fn bot_computers_remove_everything(&mut self) -> Result<(), String> {
        self.settings_ui.bot_computers.retried_status = None;
        self.services.bot_computers.remove_everything()
    }

    fn telegram_status(&self) -> Option<aiden_feature_settings::telegram::TelegramSettingsStatus> {
        self.services.bots.telegram.cached_status()
    }

    fn telegram_refresh(&mut self) {
        self.services.bots.telegram.refresh_status();
    }

    fn telegram_run(
        &mut self,
        action: &aiden_feature_settings::telegram::TelegramAction,
    ) -> Option<Result<(), String>> {
        self.services.bots.telegram.run_action(action)
    }

    fn telegram_workspaces(&self) -> Vec<aiden_telegram::types::TelegramWorkspaceRef> {
        self.workspaces
            .iter()
            .map(|w| aiden_telegram::types::TelegramWorkspaceRef {
                id: w.id.clone(),
                name: w.name.clone(),
                folder_path: w.folder_path.clone(),
            })
            .collect()
    }

    fn telegram_providers(&self) -> Vec<aiden_feature_settings::telegram::TelegramProviderView> {
        crate::bots::telegram::providers_for_settings(&self.providers.list)
    }

    fn bot_bubbles_float_over_apps_available(&self) -> bool {
        self.env.platform == aiden_core::Platform::MacOs
    }

    fn browser_link_opening(&self) -> Option<&'static str> {
        Some(self.services.browser.defaults().link_opening.as_str())
    }

    fn set_browser_link_opening(&mut self, value: &str) -> Result<(), String> {
        let pref = aiden_browser::link_routing::BrowserLinkOpening::parse(value)
            .ok_or_else(|| "Couldn't save this setting.".to_owned())?;
        self.set_link_opening_preference(pref);
        Ok(())
    }

    fn settings_raw(&self) -> Option<Value> {
        self.services.stores.settings.load().ok().and_then(|doc| doc.get("settings").cloned())
    }

    fn set_subagent_models(&mut self, payload: Option<Value>) -> Result<(), String> {
        let patch = aiden_json::json!({ "subagentModels": payload.unwrap_or(Value::Null) });
        self.services.settings.set(&patch).map_err(|e| e.to_string())?;
        self.reload_settings();
        self.broadcast_notification(crate::shell_wiring::SETTINGS_CHANGED_CHANNEL, &patch);
        self.sync();
        Ok(())
    }

    fn set_subagent_watchdog(&mut self, payload: Option<Value>) -> Result<(), String> {
        let patch = aiden_json::json!({ "subagentWatchdog": payload.unwrap_or(Value::Null) });
        self.services.settings.set(&patch).map_err(|e| e.to_string())?;
        self.reload_settings();
        self.broadcast_notification(crate::shell_wiring::SETTINGS_CHANGED_CHANNEL, &patch);
        self.sync();
        Ok(())
    }

    fn subagent_watchdog_guidance_list(&self) -> aiden_feature_settings::subagents::WatchdogGuidanceListView {
        self.services.subagent_tools.watchdog_guidance_view()
    }

    fn subagent_watchdog_approve(
        &mut self,
        req: aiden_feature_settings::subagents::ApproveWatchdogRequest,
    ) -> Result<(), String> {
        self.services.subagent_tools.approve_watchdog_guidance(&req)
    }

    fn subagent_watchdog_revoke(
        &mut self,
        req: aiden_feature_settings::subagents::RevokeWatchdogRequest,
    ) -> Result<(), String> {
        self.services.subagent_tools.revoke_watchdog_guidance(&req)
    }

    // NOTE R-subui: Settings → Subagents backends (see `subagent_settings` below).
    fn subagent_undo_toast(&mut self, title: &str) {
        subagent_settings::undo_toast(self, title);
    }

    fn subagent_agents_list(&self) -> aiden_feature_settings::subagents::SubagentAgentsListView {
        subagent_settings::agents_list(self)
    }

    fn subagent_agents_approve(
        &mut self,
        req: aiden_feature_settings::subagents::ApproveCustomAgentRequest,
    ) -> Result<(), String> {
        subagent_settings::agents_approve(self, &req)
    }

    fn subagent_agents_revoke(
        &mut self,
        req: aiden_feature_settings::subagents::RevokeCustomAgentRequest,
    ) -> Result<(), String> {
        subagent_settings::agents_revoke(self, &req)
    }

    fn subagent_memory_view(
        &self,
        agent_name: &str,
        scope_key: &str,
    ) -> aiden_feature_settings::subagents::SubagentMemoryView {
        subagent_settings::memory_view(self, agent_name, scope_key)
    }

    fn subagent_memory_edit(
        &mut self,
        agent_name: &str,
        scope_key: &str,
        action: aiden_feature_settings::subagents::SubagentMemoryEditAction,
    ) -> Result<(), String> {
        subagent_settings::memory_edit(self, agent_name, scope_key, action)
    }

    fn subagent_refinement_view(
        &self,
        agent_name: &str,
        scope_key: &str,
    ) -> aiden_feature_settings::subagents::SubagentRefinementView {
        crate::subagent_refinements::view(self, agent_name, scope_key)
    }

    fn subagent_refinement_suggest(
        &mut self,
        agent_name: &str,
        scope_key: &str,
    ) -> Result<aiden_feature_settings::subagents::SubagentRefinementProposal, String> {
        crate::subagent_refinements::suggest(self, agent_name, scope_key)
    }

    fn subagent_refinement_apply(
        &mut self,
        agent_name: &str,
        scope_key: &str,
        text: &str,
        summary: &str,
    ) -> Result<(), String> {
        crate::subagent_refinements::apply(self, agent_name, scope_key, text, summary)
    }

    fn subagent_refinement_rollback(
        &mut self,
        agent_name: &str,
        scope_key: &str,
        revision_id: &str,
    ) -> Result<(), String> {
        crate::subagent_refinements::rollback(self, agent_name, scope_key, revision_id)
    }

    fn subagent_refinement_clear(&mut self, agent_name: &str, scope_key: &str) -> Result<(), String> {
        crate::subagent_refinements::clear(self, agent_name, scope_key)
    }

    fn peer_hosts_list(&self) -> Result<Vec<aiden_peer::types::PeerHostView>, String> {
        self.peers.list_result()
    }

    fn peer_hosts_statuses(&self) -> Vec<aiden_peer::types::PeerHostStatus> {
        self.peers.statuses()
    }

    fn peer_hosts_discovery(&self) -> aiden_peer::types::PeerDiscoveryState {
        self.peers.discovery_state()
    }

    fn peer_hosts_refresh(&mut self) {
        self.peers.refresh_sync();
    }

    fn peer_hosts_refresh_discovery(&mut self) {
        self.peers.refresh_discovery();
    }

    fn peer_hosts_stop_discovery(&mut self) {
        self.peers.stop_discovery();
    }

    fn peer_host_set_enabled(&mut self, host_id: &str, enabled: bool) -> Result<(), String> {
        self.peers.set_enabled(host_id, enabled)
    }

    fn peer_host_reconnect(&mut self, host_id: &str) -> Result<(), String> {
        self.peers.reconnect(host_id)
    }

    fn peer_host_rename(&mut self, host_id: &str, name: &str) -> Result<(), String> {
        self.peers.rename(host_id, name)
    }

    fn peer_host_remove(&mut self, host_id: &str) -> Result<(), String> {
        self.peers.remove(host_id)
    }

    fn peer_host_remove_route(&mut self, host_id: &str, route_id: &str) -> Result<(), String> {
        self.peers.remove_route(host_id, route_id)
    }

    fn peer_host_restore_routes(&mut self, host_id: &str) -> Result<(), String> {
        self.peers.restore_routes(host_id)
    }

    fn peer_pair_setup_code(
        &mut self,
        address: Option<&str>,
        discovered_id: Option<&str>,
        code: &str,
        replace_host_id: Option<&str>,
        attempt_id: &str,
    ) -> aiden_peer::types::PeerPairingResult {
        self.peers.pair_setup_code(address, discovered_id, code, replace_host_id, attempt_id)
    }

    fn peer_pair_link(
        &mut self,
        link: &str,
        replace_host_id: Option<&str>,
        attempt_id: &str,
    ) -> aiden_peer::types::PeerPairingResult {
        self.peers.pair_link(link, replace_host_id, attempt_id)
    }

    fn peer_pair_request(
        &mut self,
        device_id: &str,
        replace_host_id: Option<&str>,
        attempt_id: &str,
    ) -> aiden_peer::types::PeerPairingResult {
        self.peers.pair_request(device_id, replace_host_id, attempt_id)
    }

    fn peer_pair_cancel(&mut self, attempt_id: &str) {
        self.peers.cancel_pairing(attempt_id);
    }

    // NOTE O-peers2: pairing runs off the UI thread through `PeerPairingHandlers`.
    fn peer_pair_begin(
        &mut self,
        begin: aiden_feature_settings::remote_access::peer_hosts::PeerPairBegin,
        attempt_id: &str,
    ) -> bool {
        self.peers.pair_begin(begin, attempt_id)
    }
}

impl App {
    fn hook_handlers(&self) -> aiden_hooks::HookHandlers {
        let service = self.hooks.clone();
        let workspaces: Vec<aiden_hooks::HooksWorkspaceLabel> = self
            .workspaces
            .iter()
            .filter_map(|w| {
                let root = w.folder_path.as_ref()?;
                if w.no_workspace || w.managed_worktree {
                    return None;
                }
                Some(aiden_hooks::HooksWorkspaceLabel { workspace_root: root.clone(), name: w.name.clone() })
            })
            .collect();
        let mut env = std::collections::BTreeMap::new();
        if let Some(v) = self.env.env_snapshot.get("AIDEN_HOOKS") {
            env.insert("AIDEN_HOOKS".to_owned(), v.to_owned());
        }
        aiden_hooks::HookHandlers::new(aiden_hooks::HookHandlerDeps {
            service: std::sync::Arc::new(move || Some(service.clone())),
            workspaces: std::sync::Arc::new(move || workspaces.clone()),
            broadcast: std::sync::Arc::new(|_| crate::chat_hooks::invalidate_overview()),
            env,
            hooks_supported: std::sync::Arc::new(hooks_supported),
            require_sender: std::sync::Arc::new(|| Ok(())),
        })
    }
}

fn hook_handler_ok(value: &serde_json::Value) -> Result<(), String> {
    if value.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(value.get("reason").and_then(serde_json::Value::as_str).unwrap_or("Invalid hooks request.").to_owned())
    }
}

fn run_hooks_async<F: std::future::Future>(fut: F) -> F::Output {
    // NOTE R-misc3: `block_in_place` panics on a current-thread runtime; only a multi-thread
    // worker may block in place, anything else runs the future on its own runtime.
    if let Ok(handle) = tokio::runtime::Handle::try_current()
        && handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
    {
        tokio::task::block_in_place(|| handle.block_on(fut))
    } else {
        #[allow(clippy::expect_used, reason = "a current-thread runtime only fails when the OS has no I/O driver left")]
        let runtime =
            tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio current_thread runtime");
        runtime.block_on(fut)
    }
}

impl App {
    /// `remote:addApprovedRoot` after the picker answered: approve the folder in the Remote
    /// inventory (canonical path, filesystem identity, overlap and home rules), then refresh the
    /// Settings page. A refusal is the message the person sees.
    pub(crate) fn approve_remote_root(&mut self, folder: &std::path::Path) -> bool {
        let Some(runtime) = self.services.background.as_ref().map(|b| &b.runtime) else {
            self.toast_error_now("Remote Access is unavailable.", None);
            return false;
        };
        match self.services.remote.add_approved_root(runtime, folder, &self.paths.home) {
            Ok(_) => true,
            Err(error) => {
                self.toast_error_now(&error, None);
                false
            }
        }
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
    /// `exportDiagnostics(includeCrashDumps)`: the privacy-safe bundle (the
    /// button never includes crash dumps; TS's "Export with dumps…" is not here yet).
    fn export_diagnostics_with(
        &mut self,
        destination: &std::path::Path,
        include_crash_dumps: bool,
    ) -> Result<(), String> {
        let logs = self.paths.user_data.join("logs");
        let crash_dumps = self.paths.user_data.join("Crashpad");
        let profile = self
            .services
            .diagnostics
            .profile()
            .unwrap_or(aiden_analytics::diagnostic_journal::JournalProfile::Production);
        aiden_analytics::diagnostic_support::create_diagnostic_export_with_subagents(
            &self.services.diagnostics,
            &self.services.diagnostic_health,
            Some(&self.services.subagents_core.runtime_diagnostics),
            &logs,
            &aiden_analytics::diagnostic_support::ExportOptions {
                destination,
                app_name: "Aiden Agent",
                app_version: &self.env.version,
                runtime_profile: profile,
                now_ms: App::now(self),
                crash_dumps_path: Some(&crash_dumps),
                include_crash_dumps,
            },
        )
        .map(|_manifest| ())
        .map_err(|_| "Aiden could not build a privacy-safe diagnostics export.".to_owned())?;
        self.refresh_diagnostics();
        Ok(())
    }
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

/// The Context & Limits page's view body.
fn limits_page(
    s: &App,
    _section: aiden_settings_core::SettingsSection,
    look: &aiden_feature_settings::Look,
) -> rune::El {
    aiden_feature_settings::limits::page(s, look)
}

/// The Memory page's view body.
fn memory_page(
    s: &App,
    _section: aiden_settings_core::SettingsSection,
    look: &aiden_feature_settings::Look,
) -> rune::El {
    aiden_feature_settings::memory::page(s, look)
}

/// Hooks run commands in their own process group, so they need macOS or Linux.
fn hooks_supported() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux"))
}

/// The v0.1..v0.4 ported Settings sections for `platform`, hiding unported pages (D10).
pub fn settings_capabilities_for(platform: aiden_core::Platform) -> SettingsCapabilities {
    SettingsCapabilities {
        ported: aiden_settings_core::SectionSet::of(&[
            aiden_settings_core::SettingsSection::Providers,
            aiden_settings_core::SettingsSection::AgentSlider,
            aiden_settings_core::SettingsSection::SubagentModels,
            aiden_settings_core::SettingsSection::Subagents,
            aiden_settings_core::SettingsSection::SubagentWatchdog,
            aiden_settings_core::SettingsSection::Limits,
            aiden_settings_core::SettingsSection::Skills,
            aiden_settings_core::SettingsSection::Mcp,
            aiden_settings_core::SettingsSection::Hooks,
            aiden_settings_core::SettingsSection::Websearch,
            aiden_settings_core::SettingsSection::RemoteAccess,
            aiden_settings_core::SettingsSection::PeerHosts,
            aiden_settings_core::SettingsSection::Approvals,
            aiden_settings_core::SettingsSection::AppControls,
            aiden_settings_core::SettingsSection::Bots,
            aiden_settings_core::SettingsSection::Telegram,
            aiden_settings_core::SettingsSection::Appearance,
            aiden_settings_core::SettingsSection::Links,
            aiden_settings_core::SettingsSection::Shortcut,
            aiden_settings_core::SettingsSection::About,
            aiden_settings_core::SettingsSection::Memory,
            aiden_settings_core::SettingsSection::Voice,
            aiden_settings_core::SettingsSection::Tts,
            // NOTE Fix-H1-live: Settings -> Voice & Speech -> Aiden Live.
            aiden_settings_core::SettingsSection::GeminiLive,
            aiden_settings_core::SettingsSection::ScheduledTasks,
            aiden_settings_core::SettingsSection::ComputerUse,
            aiden_settings_core::SettingsSection::BotComputers,
            aiden_settings_core::SettingsSection::Simulator,
            aiden_settings_core::SettingsSection::Storage,
            aiden_settings_core::SettingsSection::OtherApps,
        ]),
        // NOTE R-sched-B: `hostPlatformCapabilities().mcpServer` (macOS and Linux only).
        mcp_server: crate::hosts::apps_mcp::mcp_server_supported(),
        // NOTE R-hooksgoals: `hostPlatformCapabilities().hooks` (macOS and Linux); the page was
        // ported but its nav stayed hidden.
        hooks: hooks_supported(),
        computer_use: platform == aiden_core::Platform::MacOs,
        bot_computers: platform == aiden_core::Platform::MacOs,
        // NOTE Fix-H1-live: Aiden Live ships on macOS and Linux; the kill switch hides it in the controller.
        gemini_live: Some(true),
        ..SettingsCapabilities::v0_1()
    }
}

/// The v0.1..v0.4 ported Settings sections for the current OS.
pub fn settings_capabilities() -> SettingsCapabilities {
    settings_capabilities_for(aiden_core::Platform::current())
}

fn workspace_memory_facts(app: &App) -> aiden_memory::WorkspaceMemoryFacts {
    let records = app.workspaces.iter().map(|workspace| aiden_memory::MemoryWorkspaceRecord {
        id: workspace.id.clone(),
        folder_path: workspace.folder_path.as_ref().map(std::path::PathBuf::from),
        no_workspace: workspace.no_workspace,
    });
    let clock = app.env.clock.clone();
    aiden_memory::WorkspaceMemoryFacts::new(records, app.services.memory.clone(), move || clock.now_ms())
}

fn memory_workspaces(app: &App) -> Vec<MemoryWorkspaceView> {
    let mut workspaces: Vec<MemoryWorkspaceView> = app
        .workspaces
        .iter()
        .filter(|workspace| !workspace.managed_worktree && !workspace.no_workspace)
        .map(|workspace| MemoryWorkspaceView { id: workspace.id.clone(), name: workspace.name.clone() })
        .collect();
    // `noWorkspaceHome`: the long-lived `default` home when it is one, else the oldest.
    let home = app
        .workspaces
        .iter()
        .filter(|workspace| workspace.no_workspace)
        .min_by_key(|workspace| (workspace.id != "default", workspace.created_at));
    if let Some(home) = home {
        workspaces.insert(0, MemoryWorkspaceView { id: home.id.clone(), name: "No workspace chats".to_owned() });
    }
    workspaces
}

/// `useWorkspaces()` rows with `memoryEnabled !== false` (the registry as `workspaces:list`
/// returns it).
fn memory_workspace_switches(app: &App) -> Vec<aiden_feature_settings::MemoryWorkspaceSwitchView> {
    let local = app.services.stores.local.load().unwrap_or(aiden_json::Value::Null);
    local
        .get("workspaces")
        .and_then(aiden_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|workspace| {
            Some(aiden_feature_settings::MemoryWorkspaceSwitchView {
                id: workspace.get("id")?.as_str()?.to_owned(),
                name: workspace.get("name").and_then(aiden_json::Value::as_str).unwrap_or("Workspace").to_owned(),
                memory_enabled: workspace.get("memoryEnabled").and_then(aiden_json::Value::as_bool) != Some(false),
            })
        })
        .collect()
}

/// `workspacesApi.update(workspace.id, { memoryEnabled })`.
fn set_workspace_memory_enabled(app: &mut App, workspace_id: &str, enabled: bool) -> Result<(), String> {
    const FAILED: &str = "Couldn't update workspace memory.";
    app.update_workspace(workspace_id, &aiden_json::json!({ "memoryEnabled": enabled })).map_err(|error| {
        eprintln!("aiden: {FAILED} {error}");
        FAILED.to_owned()
    })?;
    Ok(())
}

fn memory_facts(app: &App, workspace_id: &str) -> Result<Vec<MemoryFactView>, String> {
    workspace_memory_facts(app).list(&aiden_json::Value::from(workspace_id)).map(|facts| {
        facts
            .into_iter()
            .map(|fact| MemoryFactView {
                id: fact.id,
                text: fact.text,
                saved_by: fact.saved_by,
                updated_at: fact.updated_at,
                always_on: fact.always_on,
                expires_at: fact.expires_at,
            })
            .collect()
    })
}

/// Settings → Subagents backends on the desktop (NOTE R-subui).
///
/// - Agent memory is the real profile-side bounded `MEMORY.md` store
///   (`aiden_subagents::custom_agents::SubagentMemoryStore` under `<userData>/subagent-memory`),
///   scoped `"user"` or by the workspace's canonical main-repo SHA-256 (`resolveScopeKey`).
/// - Custom agents (`subagent-agents-service.ts`) are real: discovery of `~/.aiden/agents` and
///   each configured workspace's agents folder, the profile's digest trust store
///   (`<userData>/subagent-agents-trust.json`), and approve/revoke with the on-disk digest checks.
/// - Refinement overlay storage (`agent-refinement-store.ts`, `agent-refinement-service.ts`) has
///   no Rust port yet, so refinement writes fail with an explicit error instead of reporting
///   success.
pub(crate) mod subagent_settings {
    use std::collections::HashMap;

    use std::path::PathBuf;

    use aiden_feature_settings::subagents::{
        AgentApprovalStatus, AgentSource, ApproveCustomAgentRequest, RevokeCustomAgentRequest,
        SUBAGENT_UNDO_TOAST_ACTION, SubagentAgentItem, SubagentAgentsListView, SubagentMemoryEditAction,
        SubagentMemoryEntry, SubagentMemoryView, default_builtin_agents,
    };
    use aiden_subagents::agent_discovery::{
        CustomSubagentEntry, DiscoverWorkspace, DiscoveredSubagentStatus, SubagentAgentsService,
        approve_custom_subagent_on_disk, discover_subagent_agents, normalize_relative_agent_path,
    };
    use aiden_subagents::agent_trust_store::CustomAgentSource;
    use aiden_subagents::custom_agents::{
        SUBAGENT_MEMORY_MAX_BYTES, SUBAGENT_MEMORY_MAX_ENTRIES, SUBAGENT_MEMORY_MAX_LINES, SubagentMemoryStore,
        subagent_scope_key_for_workspace,
    };
    use aiden_subagents::feature_flag::{subagent_agent_memory_enabled, subagent_custom_agents_enabled};

    use crate::app::App;

    pub fn env_map(app: &App) -> HashMap<String, String> {
        app.env.env_snapshot.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
    }

    /// `toast.success(title, { action: { label: "Undo", ... } })`.
    pub fn undo_toast(app: &mut App, title: &str) {
        let now = app.now() as f64;
        let spec = aiden_ui::toast::ToastSpec {
            kind: aiden_ui::toast::ToastKind::Success,
            title: title.to_owned(),
            action: Some(aiden_ui::toast::ToastAction {
                label: "Undo".to_owned(),
                id: SUBAGENT_UNDO_TOAST_ACTION.to_owned(),
            }),
            ..aiden_ui::toast::ToastSpec::default()
        };
        app.toasts.push(spec, crate::app::toast_height(false), now);
    }

    /// `createSubagentAgentsService` over this profile and home folder. The trust store is read
    /// from disk on every call (`ensureLoaded`), so a change made elsewhere is never missed.
    fn agents_service(app: &App) -> SubagentAgentsService {
        let profile = app.paths.user_data.clone();
        let home = app.paths.home.clone();
        let service = SubagentAgentsService::new(move || profile.clone(), move || home.clone());
        service.load();
        service
    }

    fn workspace_root_of(app: &App, workspace_id: Option<&str>) -> Option<PathBuf> {
        let id = workspace_id?;
        app.workspaces
            .iter()
            .find(|w| w.id == id)
            .and_then(|w| w.folder_path.clone())
            .filter(|f| !f.is_empty())
            .map(PathBuf::from)
    }

    fn settings_source(source: CustomAgentSource) -> AgentSource {
        match source {
            CustomAgentSource::Builtin => AgentSource::Builtin,
            CustomAgentSource::User => AgentSource::User,
            CustomAgentSource::Project => AgentSource::Project,
        }
    }

    fn discovery_source(source: AgentSource) -> Result<CustomAgentSource, String> {
        match source {
            AgentSource::User => Ok(CustomAgentSource::User),
            AgentSource::Project => Ok(CustomAgentSource::Project),
            AgentSource::Builtin => Err("Built-in agents are always approved.".to_owned()),
        }
    }

    /// `projectCustomEntry`.
    fn custom_item(entry: CustomSubagentEntry) -> SubagentAgentItem {
        let def = entry.definition;
        let scope_tag = match entry.source {
            CustomAgentSource::Project => entry.workspace_id.clone().unwrap_or_else(|| entry.canonical_root.clone()),
            CustomAgentSource::User | CustomAgentSource::Builtin => "user".to_owned(),
        };
        let stem = std::path::Path::new(&entry.relative_path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| entry.relative_path.clone());
        SubagentAgentItem {
            id: format!("{}:{scope_tag}:{}", entry.source.as_str(), entry.relative_path),
            source: settings_source(entry.source),
            name: def.as_ref().map_or(stem, |d| d.name.clone()),
            base_role: def.as_ref().map_or_else(|| "scout".to_owned(), |d| d.base_role.as_str().to_owned()),
            description: def.as_ref().map(|d| d.description.clone()).unwrap_or_default(),
            status: match entry.status {
                DiscoveredSubagentStatus::Approved => AgentApprovalStatus::Approved,
                DiscoveredSubagentStatus::WaitingForApproval => AgentApprovalStatus::WaitingForApproval,
                DiscoveredSubagentStatus::Changed => AgentApprovalStatus::Changed,
                DiscoveredSubagentStatus::Invalid => AgentApprovalStatus::Invalid,
            },
            shadows_builtin: entry.shadows_builtin,
            relative_path: Some(entry.relative_path.clone()),
            workspace_id: entry.workspace_id.clone(),
            workspace_name: entry.workspace_name.clone(),
            workspace_root: (entry.source == CustomAgentSource::Project).then(|| entry.canonical_root.clone()),
            digest: def.as_ref().map(|d| d.digest.clone()),
            max_turns: def.as_ref().and_then(|d| d.max_turns),
            default_context: def.as_ref().and_then(|d| d.default_context).map(|c| {
                match c {
                    aiden_subagents::wire::SubagentContextModeV2::Fresh => "fresh",
                    aiden_subagents::wire::SubagentContextModeV2::Fork => "fork",
                }
                .to_owned()
            }),
            model: def.as_ref().and_then(|d| d.model.clone()),
            effort: def.as_ref().and_then(|d| d.effort.clone()),
            tools: def.as_ref().and_then(|d| d.tools.clone()).unwrap_or_default(),
            memory_enabled: def.as_ref().and_then(|d| d.memory_enabled).unwrap_or(false),
            prompt_body: def.as_ref().map(|d| d.prompt_body.clone()),
            error: entry.error,
        }
    }

    /// `main/handlers/subagent-agents.ts` `invalidRequest`.
    const INVALID_REQUEST: &str = "Invalid custom subagent settings request.";

    fn has_control_char(value: &str) -> bool {
        value.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}')
    }

    /// `parseRelativePath`: 1..=512 chars, no control characters, ends in `.md`.
    fn valid_relative_path(value: &str) -> bool {
        !value.is_empty()
            && value.encode_utf16().count() <= 512
            && !has_control_char(value)
            && value.to_lowercase().ends_with(".md")
    }

    /// `parseDigest`: 64 lowercase hex characters.
    fn valid_digest(value: &str) -> bool {
        value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    /// `parseSource` + `parseOptionalWorkspaceId` + the source/workspace pairing rule.
    fn validate_scope(source: AgentSource, workspace_id: Option<&str>) -> Result<(), String> {
        if source == AgentSource::Builtin {
            return Err(INVALID_REQUEST.to_owned());
        }
        if let Some(id) = workspace_id
            && (id.is_empty() || id.encode_utf16().count() > 128 || has_control_char(id))
        {
            return Err(INVALID_REQUEST.to_owned());
        }
        match (source, workspace_id) {
            (AgentSource::Project, None) | (AgentSource::User, Some(_)) => Err(INVALID_REQUEST.to_owned()),
            _ => Ok(()),
        }
    }

    /// `subagents:agents:list`: built-in roles, then user and project custom agents with their
    /// trust verdicts.
    pub fn agents_list(app: &App) -> SubagentAgentsListView {
        let service = agents_service(app);
        let workspaces: Vec<DiscoverWorkspace> = app
            .workspaces
            .iter()
            .filter_map(|w| {
                let root = w.folder_path.as_deref().filter(|f| !f.is_empty())?;
                Some(DiscoverWorkspace {
                    workspace_id: Some(w.id.clone()),
                    workspace_name: Some(w.name.clone()),
                    workspace_root: PathBuf::from(root),
                })
            })
            .collect();
        let inventory = discover_subagent_agents(&app.paths.home, &workspaces, &service.trust_store);
        let mut agents = default_builtin_agents();
        agents.extend(inventory.user.into_iter().map(custom_item));
        agents.extend(inventory.project.into_iter().map(custom_item));
        SubagentAgentsListView {
            enabled: subagent_custom_agents_enabled(&env_map(app)),
            trust_store_error: service.last_load_error(),
            agents,
        }
    }

    /// `approve`: re-reads the definition, checks it still has `expected_digest`, and records it.
    pub fn agents_approve(app: &App, req: &ApproveCustomAgentRequest) -> Result<(), String> {
        validate_scope(req.source, req.workspace_id.as_deref())?;
        if !valid_relative_path(&req.relative_path) || !valid_digest(&req.expected_digest) {
            return Err(INVALID_REQUEST.to_owned());
        }
        let service = agents_service(app);
        if service.trust_store.has_read_error() {
            return Err(service.last_load_error().unwrap_or_else(|| {
                "Custom agent trust store could not be loaded; repair it before approving.".to_owned()
            }));
        }
        let source = discovery_source(req.source)?;
        let workspace_root = if source == CustomAgentSource::Project {
            Some(
                workspace_root_of(app, req.workspace_id.as_deref())
                    .ok_or_else(|| "Project custom agent approval requires a valid configured workspace.".to_owned())?,
            )
        } else {
            None
        };
        approve_custom_subagent_on_disk(
            source,
            &app.paths.home,
            workspace_root.as_deref(),
            &req.relative_path,
            &req.expected_digest,
            &service.trust_store,
        )
        .map(|_| ())
    }

    /// `revoke`: forgets the approval of one definition (one digest, or every digest).
    pub fn agents_revoke(app: &App, req: &RevokeCustomAgentRequest) -> Result<(), String> {
        validate_scope(req.source, req.workspace_id.as_deref())?;
        if !valid_relative_path(&req.relative_path) || req.digest.as_deref().is_some_and(|d| !valid_digest(d)) {
            return Err(INVALID_REQUEST.to_owned());
        }
        let service = agents_service(app);
        if service.trust_store.has_read_error() {
            return Err(service.last_load_error().unwrap_or_else(|| {
                "Custom agent trust store could not be loaded; repair it before revoking.".to_owned()
            }));
        }
        let source = discovery_source(req.source)?;
        let canonical_root = if source == CustomAgentSource::Project {
            let root = workspace_root_of(app, req.workspace_id.as_deref())
                .ok_or_else(|| "Project custom agent revocation requires a valid configured workspace.".to_owned())?;
            std::fs::canonicalize(&root).map_err(|e| e.to_string())?
        } else {
            let user_dir = app.paths.home.join(".aiden").join("agents");
            std::fs::canonicalize(&user_dir).unwrap_or(user_dir)
        };
        let normalized = normalize_relative_agent_path(&req.relative_path)
            .ok_or_else(|| "Invalid custom agent relative path.".to_owned())?;
        service.trust_store.revoke(source, &canonical_root.to_string_lossy(), &normalized, req.digest.as_deref())
    }

    /// `resolveScopeKey(scope)`: `"user"`, or `workspace:<id>` resolved to the canonical repo hash.
    fn resolve_scope_key(app: &App, scope: &str) -> Result<String, String> {
        let Some(workspace_id) = scope.strip_prefix("workspace:") else {
            return Ok("user".to_owned());
        };
        let folder = app
            .workspaces
            .iter()
            .find(|w| w.id == workspace_id)
            .and_then(|w| w.folder_path.clone())
            .ok_or_else(|| "Workspace could not be resolved for subagent profile storage.".to_owned())?;
        subagent_scope_key_for_workspace(Some(std::path::Path::new(&folder)))
    }

    /// A content-addressed entry id (stable for one text within one file).
    fn entry_id(index: usize, text: &str) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in format!("memory\0{index}\0{text}").bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        format!("{hash:016x}")
    }

    fn store(app: &App) -> SubagentMemoryStore {
        SubagentMemoryStore::new(app.paths.user_data.clone())
    }

    /// `subagents:memory:get`.
    pub fn memory_view(app: &App, agent_name: &str, scope: &str) -> SubagentMemoryView {
        let enabled = subagent_agent_memory_enabled(&env_map(app));
        let mut view = SubagentMemoryView {
            enabled,
            agent_name: agent_name.to_owned(),
            scope_key: scope.to_owned(),
            max_bytes: SUBAGENT_MEMORY_MAX_BYTES,
            max_lines: SUBAGENT_MEMORY_MAX_LINES,
            max_entries: SUBAGENT_MEMORY_MAX_ENTRIES,
            ..SubagentMemoryView::default()
        };
        let loaded = resolve_scope_key(app, scope).and_then(|key| {
            view.scope_key.clone_from(&key);
            store(app).load(&key, agent_name)
        });
        match loaded {
            Ok(texts) => {
                let serialized = texts.join("\n§\n");
                view.used_bytes = serialized.len();
                view.used_lines = if serialized.is_empty() { 0 } else { serialized.split('\n').count() };
                view.entries = texts
                    .into_iter()
                    .enumerate()
                    .map(|(i, text)| SubagentMemoryEntry { id: entry_id(i, &text), text })
                    .collect();
            }
            Err(err) => {
                view.readable = false;
                view.unreadable_reason = Some(err);
            }
        }
        view
    }

    /// `subagents:memory:edit`.
    pub fn memory_edit(
        app: &mut App,
        agent_name: &str,
        scope: &str,
        action: SubagentMemoryEditAction,
    ) -> Result<(), String> {
        if !subagent_agent_memory_enabled(&env_map(app)) {
            return Err("Per-agent memory is disabled.".to_owned());
        }
        let key = resolve_scope_key(app, scope)?;
        let store = store(app);
        let loaded = store.load(&key, agent_name);
        let readable = loaded.is_ok();
        if !readable && !matches!(action, SubagentMemoryEditAction::Clear | SubagentMemoryEditAction::Restore { .. }) {
            return Err("MEMORY.md is unreadable. Clear memory first before saving new entries.".to_owned());
        }
        let mut texts = loaded.unwrap_or_default();
        let index_of = |texts: &[String], id: &str| {
            texts.iter().enumerate().position(|(i, t)| entry_id(i, t) == id).ok_or("Memory entry was not found.")
        };
        match action {
            SubagentMemoryEditAction::Add { content } => {
                store.add(&key, agent_name, &content)?;
                return Ok(());
            }
            SubagentMemoryEditAction::Update { id, content } => {
                let i = index_of(&texts, &id)?;
                texts[i] = content.replace("\r\n", "\n").trim().to_owned();
            }
            SubagentMemoryEditAction::Delete { id } => {
                let i = index_of(&texts, &id)?;
                texts.remove(i);
            }
            SubagentMemoryEditAction::Clear => texts.clear(),
            SubagentMemoryEditAction::Restore { texts: restored } => texts = restored,
        }
        store.save(&key, agent_name, &texts)
    }
}

/// Desktop updater transport, post-exit handoff slot, and runtime wiring (`aiden-updater` + `UreqFetch`).
pub mod desktop_updater {
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, mpsc};

    use aiden_providers::http::{FetchError, FetchRequest, FetchResponse, HttpFetch, UreqFetch};
    use aiden_updater::{
        AppUpdateService, AppUpdateServiceDeps, CancellationToken, DesktopRuntimeProbe, ReleaseUpdaterBackend,
        ReleaseUpdaterBackendOptions, TransportDownloadOptions, UpdateTransport, UpdateTransportError, UpdaterBackend,
        UpdaterService, detect_desktop_environment, register_feed_proxy_port, should_enable_app_updates,
    };
    use url::Url;

    use crate::app::{AppEvent, AppPaths, LaunchEnv, UiEvent, UiSender};

    const MAX_REDIRECTS: usize = 10;
    const DOWNLOAD_CHUNK_BYTES: u64 = 512 * 1024;
    const MAX_PER_CHUNK_TIMEOUT_MS: u64 = 15_000;
    const MAX_SINGLE_RESPONSE_BYTES: usize = 512 * 1024 * 1024;

    /// Action executed in `main.rs` ONLY AFTER `rune_app(...).run()` completes protected shutdown
    /// and `ProfileLease` (`<userData>/aiden-rust.lock`) has been released.
    enum PostExitUpdateAction {
        InstallAndRelaunch(AppUpdateService),
        InstallOnly(AppUpdateService),
        RelaunchExecutable(PathBuf),
        Custom(Box<dyn FnOnce() + Send>),
    }

    /// Shared slot bridging [`crate::app::App`] and `main.rs` so update installation and relaunch
    /// never race against the live process's `ProfileLease`.
    #[derive(Clone, Default)]
    pub struct PostExitUpdateSlot {
        inner: Arc<Mutex<Option<PostExitUpdateAction>>>,
    }

    impl PostExitUpdateSlot {
        /// Empty slot.
        pub fn new() -> Self {
            Self::default()
        }

        /// Whether a post-exit install/relaunch action is already armed.
        pub fn is_armed(&self) -> bool {
            self.inner.lock().unwrap_or_else(|e| e.into_inner()).is_some()
        }

        /// Arm macOS/AppImage install + relaunch after lease release ("Update and restart").
        pub fn arm_install_and_relaunch(&self, service: AppUpdateService) {
            *self.inner.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(PostExitUpdateAction::InstallAndRelaunch(service));
        }

        /// Arm quiet macOS/AppImage install without relaunch after lease release (ordinary quit).
        pub fn arm_install_only(&self, service: AppUpdateService) {
            *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = Some(PostExitUpdateAction::InstallOnly(service));
        }

        /// Arm relaunch of an already-upgraded executable (Linux DEB/RPM after `pkexec` succeeded).
        pub fn arm_relaunch_executable(&self, executable: PathBuf) {
            *self.inner.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(PostExitUpdateAction::RelaunchExecutable(executable));
        }

        /// Arm a custom post-exit callback (used by tests verifying lease-release ordering).
        pub fn arm_custom(&self, action: Box<dyn FnOnce() + Send>) {
            *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = Some(PostExitUpdateAction::Custom(action));
        }

        /// Execute the armed post-exit action once `ProfileLease` has been dropped.
        pub fn run_after_lease_release(&self) -> bool {
            let action = self.inner.lock().unwrap_or_else(|e| e.into_inner()).take();
            match action {
                Some(PostExitUpdateAction::InstallAndRelaunch(service)) => {
                    let _ = service.install_update_with_relaunch(true);
                    true
                }
                Some(PostExitUpdateAction::InstallOnly(service)) => {
                    let _ = service.install_downloaded_update_without_relaunch();
                    true
                }
                Some(PostExitUpdateAction::RelaunchExecutable(executable)) => {
                    if !executable.as_os_str().is_empty() {
                        drop(std::process::Command::new(executable).spawn());
                    }
                    true
                }
                Some(PostExitUpdateAction::Custom(action)) => {
                    action();
                    true
                }
                None => false,
            }
        }
    }

    /// Production HTTPS update transport backed by `UreqFetch` (`aiden-net-trust` ring TLS +
    /// OS/WebPKI roots, no proxy leaks) with manual redirect validation, prompt `CancellationToken`
    /// wakeup for in-flight requests, bounded CDN re-resolution, and chunked `Range` streaming.
    pub(crate) struct DesktopUpdateTransport {
        allow_loopback: bool,
    }

    impl DesktopUpdateTransport {
        pub(crate) fn new(allow_loopback: bool) -> Self {
            Self { allow_loopback }
        }

        fn validate_url(&self, raw: &str) -> Result<Url, UpdateTransportError> {
            let parsed = Url::parse(raw).map_err(|_| UpdateTransportError::redacted("invalid update URL"))?;
            if !parsed.username().is_empty() || parsed.password().is_some() {
                return Err(UpdateTransportError::redacted("update URL must not contain credentials"));
            }
            match parsed.scheme() {
                "https" => Ok(parsed),
                "http" if self.allow_loopback && is_loopback_host(parsed.host_str()) => Ok(parsed),
                _ => Err(UpdateTransportError::redacted("update URL must use https")),
            }
        }

        fn fetch_cancellable(
            req: FetchRequest,
            cancel: Option<&CancellationToken>,
        ) -> Result<FetchResponse, UpdateTransportError> {
            let Some(token) = cancel else {
                return UreqFetch.fetch(&req).map_err(map_fetch_error);
            };
            if token.is_cancelled() {
                return Err(UpdateTransportError::Cancelled);
            }
            let (tx, rx) = mpsc::channel::<Result<FetchResponse, UpdateTransportError>>();
            let tx_cancel = tx.clone();
            token.on_cancel(move || {
                let _sent = tx_cancel.send(Err(UpdateTransportError::Cancelled));
            });
            let spawned = std::thread::Builder::new().name("aiden-update-http".to_owned()).spawn(move || {
                let res = UreqFetch.fetch(&req).map_err(map_fetch_error);
                let _sent = tx.send(res);
            });
            if spawned.is_err() {
                return Err(UpdateTransportError::redacted("could not spawn HTTP worker"));
            }
            match rx.recv() {
                Ok(res) => res,
                Err(_) => Err(UpdateTransportError::Cancelled),
            }
        }

        fn fetch_following_redirects(
            &self,
            url: &str,
            extra_headers: &[(String, String)],
            timeout_ms: u64,
            max_bytes: usize,
            cancel: Option<&CancellationToken>,
        ) -> Result<(Url, FetchResponse), UpdateTransportError> {
            let mut current = self.validate_url(url)?;
            for _ in 0..=MAX_REDIRECTS {
                if cancel.is_some_and(CancellationToken::is_cancelled) {
                    return Err(UpdateTransportError::Cancelled);
                }
                let mut headers = Vec::with_capacity(extra_headers.len() + 1);
                headers.push(("User-Agent".to_owned(), "AidenAgentUpdater/1.0".to_owned()));
                headers.extend(extra_headers.iter().cloned());
                let req = FetchRequest::get(current.as_str(), headers, timeout_ms, max_bytes);
                let resp = Self::fetch_cancellable(req, cancel)?;
                if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
                    let Some(loc) = resp.header("location") else {
                        return Err(UpdateTransportError::HttpStatus(resp.status));
                    };
                    let joined =
                        current.join(loc).map_err(|_| UpdateTransportError::redacted("invalid redirect location"))?;
                    current = self.validate_url(joined.as_str())?;
                    continue;
                }
                return Ok((current, resp));
            }
            Err(UpdateTransportError::redacted("too many redirects while fetching update"))
        }
    }

    fn is_loopback_host(host: Option<&str>) -> bool {
        matches!(host, Some("127.0.0.1" | "::1" | "[::1]" | "localhost"))
    }

    fn map_fetch_error(err: FetchError) -> UpdateTransportError {
        match err {
            FetchError::TooLarge => UpdateTransportError::TooLarge,
            FetchError::Timeout => UpdateTransportError::Timeout,
            FetchError::Cancelled => UpdateTransportError::Cancelled,
            FetchError::Transport(detail) => UpdateTransportError::redacted(detail),
        }
    }

    fn parse_content_range(header: &str) -> Option<(u64, u64, Option<u64>)> {
        let rest = header.trim().strip_prefix("bytes ")?;
        let (range_part, total_part) = rest.split_once('/')?;
        let (start_s, end_s) = range_part.trim().split_once('-')?;
        let start = start_s.trim().parse::<u64>().ok()?;
        let end = end_s.trim().parse::<u64>().ok()?;
        if end < start {
            return None;
        }
        let total = if total_part.trim() == "*" { None } else { Some(total_part.trim().parse::<u64>().ok()?) };
        Some((start, end, total))
    }

    impl UpdateTransport for DesktopUpdateTransport {
        fn fetch_text(&self, url: &str, timeout_ms: u64, max_bytes: usize) -> Result<String, UpdateTransportError> {
            let (_final_url, resp) = self.fetch_following_redirects(url, &[], timeout_ms, max_bytes, None)?;
            if resp.status != 200 {
                return Err(UpdateTransportError::HttpStatus(resp.status));
            }
            String::from_utf8(resp.body).map_err(|_| UpdateTransportError::redacted("update feed is not valid UTF-8"))
        }

        fn download_to_file(&self, options: TransportDownloadOptions<'_>) -> Result<u64, UpdateTransportError> {
            if options.cancel.is_cancelled() {
                return Err(UpdateTransportError::Cancelled);
            }
            let max_total = options
                .expected_size
                .unwrap_or(aiden_updater::feed::MAX_UPDATE_ASSET_BYTES)
                .min(aiden_updater::feed::MAX_UPDATE_ASSET_BYTES);
            let mut dest = std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(options.destination)
                .map_err(|e| UpdateTransportError::redacted(format!("open update temp file failed: {e}")))?;

            let mut offset: u64 = 0;
            let mut resolved_url = options.url.to_owned();
            let mut total_bytes = options.expected_size;
            let mut re_resolved_for_chunk = false;
            let per_chunk_timeout = options.stall_timeout_ms.clamp(1, MAX_PER_CHUNK_TIMEOUT_MS);

            loop {
                if options.cancel.is_cancelled() {
                    return Err(UpdateTransportError::Cancelled);
                }
                let chunk_end = offset
                    .saturating_add(DOWNLOAD_CHUNK_BYTES.saturating_sub(1))
                    .min(total_bytes.map_or(u64::MAX, |t| t.saturating_sub(1)));
                let range_header = vec![("Range".to_owned(), format!("bytes={offset}-{chunk_end}"))];
                let limit =
                    usize::try_from(max_total).unwrap_or(MAX_SINGLE_RESPONSE_BYTES).min(MAX_SINGLE_RESPONSE_BYTES);
                let (next_url, resp) = self.fetch_following_redirects(
                    &resolved_url,
                    &range_header,
                    per_chunk_timeout,
                    limit,
                    Some(options.cancel),
                )?;
                if options.cancel.is_cancelled() {
                    return Err(UpdateTransportError::Cancelled);
                }

                // A pre-signed GitHub CDN redirect URL may expire mid-download: re-resolve AT MOST
                // ONCE per chunk from the origin URL (reset after any successful 206 chunk).
                if matches!(resp.status, 401 | 403 | 410) && next_url.as_str() != options.url && !re_resolved_for_chunk
                {
                    re_resolved_for_chunk = true;
                    resolved_url = options.url.to_owned();
                    continue;
                }

                match resp.status {
                    200 => {
                        if offset > 0 {
                            return Err(UpdateTransportError::HttpStatus(200));
                        }
                        let len = resp.body.len() as u64;
                        if len > max_total {
                            return Err(UpdateTransportError::TooLarge);
                        }
                        dest.write_all(&resp.body)
                            .map_err(|e| UpdateTransportError::redacted(format!("write update failed: {e}")))?;
                        offset = len;
                        (options.on_progress)(offset, total_bytes.or(Some(len)));
                        break;
                    }
                    206 => {
                        re_resolved_for_chunk = false;
                        resolved_url = next_url.to_string();
                        if let Some(cr) = resp.header("content-range") {
                            let Some((start, _end, parsed_total)) = parse_content_range(cr) else {
                                return Err(UpdateTransportError::redacted("malformed Content-Range header"));
                            };
                            if start != offset {
                                return Err(UpdateTransportError::redacted("unexpected Content-Range start offset"));
                            }
                            if let Some(t) = parsed_total {
                                total_bytes = Some(t);
                            }
                        }
                        if resp.body.is_empty() {
                            break;
                        }
                        let next_offset = offset.saturating_add(resp.body.len() as u64);
                        if next_offset > max_total {
                            return Err(UpdateTransportError::TooLarge);
                        }
                        dest.write_all(&resp.body)
                            .map_err(|e| UpdateTransportError::redacted(format!("write update failed: {e}")))?;
                        offset = next_offset;
                        (options.on_progress)(offset, total_bytes);
                        if total_bytes.is_some_and(|t| offset >= t) {
                            break;
                        }
                    }
                    416 if offset > 0 && total_bytes.is_some_and(|t| offset >= t) => break,
                    status => return Err(UpdateTransportError::HttpStatus(status)),
                }
            }

            dest.sync_all()
                .map_err(|e| UpdateTransportError::redacted(format!("sync update temp file failed: {e}")))?;
            Ok(offset)
        }
    }

    fn current_uid() -> Option<u32> {
        #[cfg(unix)]
        {
            Some(rustix::process::geteuid().as_raw())
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    /// Detect packaged runtime facts and construct the desktop's [`UpdaterService`].
    /// Source/dev builds return an idle, zero-network service with no backend or timers.
    pub(crate) fn build_desktop_updater(paths: &AppPaths, env: &LaunchEnv, ui: UiSender) -> UpdaterService {
        let probe = DesktopRuntimeProbe {
            platform: env.platform,
            arch: DesktopRuntimeProbe::host_arch(),
            executable_path: std::env::current_exe().unwrap_or_default(),
            debug_assertions: cfg!(debug_assertions),
            runtime_profile_env: env.env_snapshot.get("AIDEN_RUNTIME_PROFILE").map(str::to_owned),
            app_image: env.env_snapshot.get("APPIMAGE").map(PathBuf::from),
            app_dir: env.env_snapshot.get("APPDIR").map(PathBuf::from),
            mount_info: None,
            uid: current_uid(),
            #[cfg(unix)]
            linux_tools: None,
            #[cfg(unix)]
            dpkg_info_dir: None,
            #[cfg(unix)]
            system_uid: None,
        };
        build_desktop_updater_from_probe(paths, env, ui, &probe, false)
    }

    /// Testable entry point driving [`detect_desktop_environment`] with an injected probe.
    pub fn build_desktop_updater_from_probe(
        paths: &AppPaths,
        env: &LaunchEnv,
        ui: UiSender,
        probe: &DesktopRuntimeProbe,
        allow_loopback_feed: bool,
    ) -> UpdaterService {
        let detected = detect_desktop_environment(probe);
        if !should_enable_app_updates(&detected.environment) {
            #[cfg(unix)]
            {
                return UpdaterService::for_desktop(detected.environment, detected.linux_package);
            }
            #[cfg(not(unix))]
            {
                return UpdaterService::new(detected.environment.platform);
            }
        }

        let staging_dir = paths.user_data.join("updates");
        let version = env.version.clone();
        let is_root = detected.is_root();
        let environment = detected.environment.clone();
        let runtime_for_backend = detected;
        let ui_for_dialog = ui.clone();

        let service = AppUpdateService::new(AppUpdateServiceDeps {
            environment: environment.clone(),
            load_backend: Arc::new(move || {
                let transport = Arc::new(DesktopUpdateTransport::new(allow_loopback_feed));
                let mut opts = ReleaseUpdaterBackendOptions::production(
                    version.clone(),
                    runtime_for_backend.clone(),
                    staging_dir.clone(),
                    transport,
                );
                opts.allow_loopback_feed = allow_loopback_feed;
                Arc::new(ReleaseUpdaterBackend::new(opts)) as Arc<dyn UpdaterBackend>
            }),
            show_dialog: Arc::new(move |dialog| {
                ui_for_dialog.send(UiEvent::App(AppEvent::UpdaterDialog(dialog)));
            }),
            register_loopback_port: Arc::new(register_feed_proxy_port),
        })
        .with_running_as_root(is_root)
        .with_app_version(env.version.clone());

        let ui_for_snap = ui;
        let _sub = service.subscribe(Arc::new(move |_snapshot| {
            ui_for_snap.send(UiEvent::App(AppEvent::UpdaterChanged));
        }));

        UpdaterService::with_app_service(environment, service, is_root)
    }
}

#[cfg(test)]
mod custom_agent_tests {
    //! port-of: main/services/subagents/subagent-custom-agents.test.ts
    use super::subagent_settings::{agents_approve, agents_list, agents_revoke};
    use crate::app::App;
    use crate::launch::{bootstrap, launch_env, test_profile};
    use aiden_core::{EnvSnapshot, Platform};
    use aiden_feature_settings::subagents::{
        AgentApprovalStatus, AgentSource, ApproveCustomAgentRequest, RevokeCustomAgentRequest,
    };

    const AGENT_MD: &str = "---\nname: security-reviewer\ndescription: Audits authentication and trust boundaries.\nbaseRole: reviewer\n---\n\nFocus strictly on authorization checks, input validation, and TOCTOU races.\n";

    fn test_app(root: &std::path::Path) -> App {
        let paths = test_profile(root);
        bootstrap(&paths).expect("bootstrap profile");
        App::new(paths, launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0)))
    }

    /// ts: validates IPC arguments strictly and enforces requireSender on subagents:agents:* channels
    ///
    /// The Rune settings host calls `agents_list` / `agents_approve` / `agents_revoke` in-process
    /// with typed requests: there is no IPC sender to authorize and no JSON object that could
    /// carry an unknown key, so those two TS rejections have no Rust input to exercise.
    #[test]
    fn validates_ipc_arguments_strictly_and_enforces_require_sender_on_subagents_agents_channels() {
        let dir = tempfile::tempdir().expect("tempdir");
        let app = test_app(dir.path());

        let listed = agents_list(&app);
        assert_eq!(listed.agents.len(), 4);

        // Reject invalid digest, user+workspaceId mismatch, and project missing workspaceId.
        let approve = |source, workspace_id: Option<&str>, expected_digest: &str| ApproveCustomAgentRequest {
            source,
            relative_path: "a.md".to_owned(),
            expected_digest: expected_digest.to_owned(),
            workspace_id: workspace_id.map(str::to_owned),
        };
        assert!(agents_approve(&app, &approve(AgentSource::Project, None, &"a".repeat(64))).is_err());
        assert!(agents_approve(&app, &approve(AgentSource::User, Some("ws-1"), &"a".repeat(64))).is_err());
        assert!(agents_approve(&app, &approve(AgentSource::User, None, "not-a-sha256")).is_err());
    }

    #[test]
    fn a_project_custom_agent_waits_for_digest_approval_reads_changed_after_an_edit_and_can_be_revoked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let app = test_app(dir.path());
        let workspace = app.workspaces.iter().find(|w| w.folder_path.is_some()).expect("a workspace with a folder");
        let workspace_id = workspace.id.clone();
        let agents_dir =
            std::path::PathBuf::from(workspace.folder_path.clone().expect("folder")).join(".aiden").join("agents");
        std::fs::create_dir_all(&agents_dir).expect("agents dir");
        let agent_file = agents_dir.join("security-reviewer.md");
        std::fs::write(&agent_file, AGENT_MD).expect("agent file");

        let custom = |app: &App| {
            let view = agents_list(app);
            assert_eq!(view.agents.iter().filter(|a| a.source == AgentSource::Builtin).count(), 4);
            view.agents.into_iter().find(|a| a.source == AgentSource::Project).expect("project agent listed")
        };
        let listed = custom(&app);
        assert_eq!(listed.name, "security-reviewer");
        assert_eq!(listed.base_role, "reviewer");
        assert_eq!(listed.id, format!("project:{workspace_id}:security-reviewer.md"));
        assert_eq!(listed.workspace_id.as_deref(), Some(workspace_id.as_str()));
        assert_eq!(listed.status, AgentApprovalStatus::WaitingForApproval);
        let digest = listed.digest.clone().expect("digest");

        let approve = |source, workspace_id: Option<&str>, expected_digest: &str| ApproveCustomAgentRequest {
            source,
            relative_path: "security-reviewer.md".to_owned(),
            expected_digest: expected_digest.to_owned(),
            workspace_id: workspace_id.map(str::to_owned),
        };
        // The handler's strict argument checks reject before any disk work.
        for req in [
            approve(AgentSource::Project, None, &digest),
            approve(AgentSource::User, Some(&workspace_id), &digest),
            approve(AgentSource::Project, Some(&workspace_id), "not-a-sha256"),
        ] {
            assert_eq!(agents_approve(&app, &req), Err("Invalid custom subagent settings request.".to_owned()));
        }
        assert_eq!(
            agents_approve(&app, &approve(AgentSource::Project, Some("no-such-workspace"), &digest)),
            Err("Project custom agent approval requires a valid configured workspace.".to_owned())
        );
        // A stale digest is refused and leaves the agent waiting.
        assert!(agents_approve(&app, &approve(AgentSource::Project, Some(&workspace_id), &"a".repeat(64))).is_err());
        assert_eq!(custom(&app).status, AgentApprovalStatus::WaitingForApproval);

        agents_approve(&app, &approve(AgentSource::Project, Some(&workspace_id), &digest)).expect("approve");
        assert_eq!(custom(&app).status, AgentApprovalStatus::Approved);

        // Editing the file after approval reads as changed, not approved.
        std::fs::write(&agent_file, AGENT_MD.replace("TOCTOU races", "races")).expect("edit agent");
        assert_eq!(custom(&app).status, AgentApprovalStatus::Changed);
        std::fs::write(&agent_file, AGENT_MD).expect("restore agent");
        assert_eq!(custom(&app).status, AgentApprovalStatus::Approved);

        agents_revoke(
            &app,
            &RevokeCustomAgentRequest {
                source: AgentSource::Project,
                relative_path: "security-reviewer.md".to_owned(),
                digest: Some(digest),
                workspace_id: Some(workspace_id.clone()),
            },
        )
        .expect("revoke");
        assert_eq!(custom(&app).status, AgentApprovalStatus::WaitingForApproval);
    }
}

#[cfg(test)]
mod desktop_updater_tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    use aiden_core::{EnvSnapshot, Platform};
    use aiden_feature_settings::SettingsHost;
    use aiden_shell::host::SidebarHost;
    use aiden_updater::{
        AppUpdateCheckOutcome, AppUpdateRestartRefusal, AppUpdateRestartResult, AppUpdateSnapshot, DesktopRuntimeProbe,
    };

    use super::desktop_updater::build_desktop_updater_from_probe;
    use crate::app::{App, UiSender, WakeSlot};
    use crate::launch::{bootstrap, launch_env, test_profile};

    #[test]
    fn source_build_desktop_keeps_zero_update_traffic_and_unavailable_contract() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = test_profile(dir.path());
        bootstrap(&paths).expect("bootstrap");
        let mut app = App::new(paths, launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0)));

        assert!(!app.update_capabilities().app_updates);
        assert_eq!(app.update_snapshot(), aiden_updater::IDLE_APP_UPDATE_SNAPSHOT);
        assert_eq!(app.start_update_check(), Some(Ok(AppUpdateCheckOutcome::Unavailable)));
        assert_eq!(app.restart_to_update(), Ok(AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Unavailable)));
        assert!(app.update_banner().is_none(), "source build never shows the sidebar update banner");
    }

    #[test]
    fn packaged_desktop_updater_fetches_via_ureq_transport_streams_range_and_guards_git_busy() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = test_profile(dir.path());
        bootstrap(&paths).expect("bootstrap");

        let zip_bytes = b"PK\x05\x06desktop-range-payload-bytes-for-sha512-verification".to_vec();
        let feed_dir = dir.path().join("feed-assets");
        std::fs::create_dir_all(&feed_dir).expect("mkdir feed");
        std::fs::write(feed_dir.join("Aiden-Agent-9.9.9-arm64-mac.zip"), &zip_bytes).expect("write zip");
        let feed_path = aiden_updater::feed::prepare_mac_update_feed(&feed_dir, "arm64", "9.9.9", false)
            .expect("prepare latest-mac.yml");
        let feed_yaml = std::fs::read_to_string(&feed_path).expect("read latest-mac.yml");

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let base = format!("http://127.0.0.1:{port}");
        let body_for_server = zip_bytes.clone();
        let server = std::thread::spawn(move || {
            // Serve 3 requests: latest-mac.yml (200), asset redirect (302), redirected asset with 206 Partial Content.
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut req_line = String::new();
                let _read = reader.read_line(&mut req_line);
                loop {
                    let mut hdr = String::new();
                    if reader.read_line(&mut hdr).unwrap_or(0) == 0 || hdr == "\r\n" || hdr == "\n" {
                        break;
                    }
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("/");
                if path == "/latest-mac.yml" {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        feed_yaml.len(),
                        feed_yaml
                    );
                    let _w = stream.write_all(resp.as_bytes());
                } else if path == "/Aiden-Agent-9.9.9-arm64-mac.zip" {
                    let resp = "HTTP/1.1 302 Found\r\nLocation: /cdn/asset.zip?token=hidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _w = stream.write_all(resp.as_bytes());
                } else if path == "/cdn/asset.zip?token=hidden" {
                    let total = body_for_server.len();
                    let resp = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-{}/{total}\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n",
                        total - 1
                    );
                    let _w1 = stream.write_all(resp.as_bytes());
                    let _w2 = stream.write_all(&body_for_server);
                }
            }
        });

        let app_dir = dir.path().join("Aiden Agent.app");
        let exe = app_dir.join("Contents/MacOS/aiden-desktop");
        let resources = app_dir.join("Contents/Resources");
        std::fs::create_dir_all(exe.parent().expect("parent")).expect("mkdir macos");
        std::fs::create_dir_all(&resources).expect("mkdir resources");
        std::fs::write(&exe, b"bin").expect("write exe");
        std::fs::write(resources.join("app-update.yml"), format!("provider: generic\nurl: {base}\n"))
            .expect("write app-update.yml");

        let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
        let (ui, _rx) = UiSender::channel(WakeSlot::default());
        let probe = DesktopRuntimeProbe {
            platform: Platform::MacOs,
            arch: "arm64".into(),
            executable_path: exe,
            debug_assertions: false,
            runtime_profile_env: None,
            app_image: None,
            app_dir: None,
            mount_info: None,
            uid: Some(501),
            #[cfg(unix)]
            linux_tools: None,
            #[cfg(unix)]
            dpkg_info_dir: None,
            #[cfg(unix)]
            system_uid: None,
        };
        let updater = build_desktop_updater_from_probe(&paths, &env, ui, &probe, true);
        let mut app = App::new(paths, env);
        app.services.updater = updater;

        assert!(app.update_capabilities().app_updates);
        let outcome = app.services.updater.check_now_async(false).expect("async").wait().outcome;
        assert_eq!(outcome, AppUpdateCheckOutcome::Ready);
        assert_eq!(app.update_snapshot(), AppUpdateSnapshot::Ready { version: "9.9.9".into() });
        assert!(app.update_banner().is_some(), "ready snapshot mounts the sidebar update banner");

        // Busy Git operation blocks restart cleanly with Busy refusal.
        app.environment_ui.git_busy = true;
        assert_eq!(
            app.start_restart_to_update(),
            Some(Ok(AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::Busy)))
        );

        // Protected "Update and restart" arms post-exit handoff and requests quit WITHOUT
        // running the installer while the current process still holds ProfileLease!
        app.environment_ui.git_busy = false;
        let lease = crate::launch::take_lease(&app.paths).expect("acquire profile lease");
        let slot = super::desktop_updater::PostExitUpdateSlot::new();
        app.attach_post_exit_update(slot.clone());
        assert_eq!(app.start_restart_to_update(), Some(Ok(AppUpdateRestartResult::Accepted)));
        assert!(app.update_quit_requested, "restart must request current app to quit first");
        assert!(slot.is_armed(), "install + relaunch must be deferred to post-exit slot");
        // Verify ProfileLease is still held until drop(lease), then post-exit relaunch acquires it!
        assert!(crate::launch::take_lease(&app.paths).is_err(), "old process still holds ProfileLease before quit");
        let relaunch_acquired_lease = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&relaunch_acquired_lease);
        let paths_for_relaunch = app.paths.clone();
        slot.arm_custom(Box::new(move || {
            let new_lease = crate::launch::take_lease(&paths_for_relaunch);
            flag.store(new_lease.is_ok(), std::sync::atomic::Ordering::SeqCst);
        }));
        drop(app);
        drop(lease);
        assert!(slot.run_after_lease_release());
        assert!(
            relaunch_acquired_lease.load(std::sync::atomic::Ordering::SeqCst),
            "post-exit relaunch must acquire ProfileLease cleanly after old instance drops it"
        );
        server.join().expect("server join");
    }

    #[test]
    fn desktop_transport_bounds_cdn_403_reresolution_and_cancels_inflight_promptly() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        use aiden_updater::{CancellationToken, TransportDownloadOptions, UpdateTransport, UpdateTransportError};

        // 1. Persistent CDN 403 must re-resolve AT MOST ONCE per chunk (no tight loop!).
        let req_count = Arc::new(AtomicUsize::new(0));
        let req_count_srv = Arc::clone(&req_count);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let base = format!("http://127.0.0.1:{port}");
        let srv = std::thread::spawn(move || {
            // Serve up to 6 requests so any unbounded loop would exceed 4.
            for _ in 0..6 {
                let _nb = listener.set_nonblocking(false);
                let Ok((mut stream, _)) = listener.accept() else { break };
                let _rt = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut req_line = String::new();
                let _read = reader.read_line(&mut req_line);
                loop {
                    let mut hdr = String::new();
                    if reader.read_line(&mut hdr).unwrap_or(0) == 0 || hdr == "\r\n" || hdr == "\n" {
                        break;
                    }
                }
                req_count_srv.fetch_add(1, Ordering::SeqCst);
                let path = req_line.split_whitespace().nth(1).unwrap_or("/");
                if path == "/asset.zip" {
                    let _w = stream.write_all(
                        b"HTTP/1.1 302 Found\r\nLocation: /cdn/expired.zip\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                } else {
                    let _w =
                        stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            }
        });

        let tmp = tempfile::tempdir().expect("tempdir");
        let part = tmp.path().join("asset.part");
        std::fs::write(&part, b"").expect("create part");
        let transport = super::desktop_updater::DesktopUpdateTransport::new(true);
        let cancel = CancellationToken::new();
        let err = transport
            .download_to_file(TransportDownloadOptions {
                url: &format!("{base}/asset.zip"),
                destination: &part,
                expected_size: Some(1024),
                stall_timeout_ms: 5_000,
                cancel: &cancel,
                on_progress: &|_, _| {},
            })
            .unwrap_err();
        assert_eq!(err, UpdateTransportError::HttpStatus(403));
        assert_eq!(
            req_count.load(Ordering::SeqCst),
            4,
            "must execute initial origin->CDN 403 plus at most one re-resolve origin->CDN 403"
        );
        // Unblock remaining accept iterations cleanly.
        for _ in 0..2 {
            let _conn = std::net::TcpStream::connect(("127.0.0.1", port));
        }
        let _joined = srv.join();

        // 2. In-flight stalled HTTP request must cancel promptly when CancellationToken fires.
        let stall_listener = TcpListener::bind("127.0.0.1:0").expect("bind stall");
        let stall_port = stall_listener.local_addr().expect("addr").port();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let stall_srv = std::thread::spawn(move || {
            if let Ok((_stream, _)) = stall_listener.accept() {
                let _done = done_rx.recv_timeout(Duration::from_secs(5));
            }
        });
        let cancel_stall = CancellationToken::new();
        let cancel_trigger = cancel_stall.clone();
        let (res_tx, res_rx) = std::sync::mpsc::channel();
        let part_stall = tmp.path().join("stall.part");
        std::fs::write(&part_stall, b"").expect("create stall part");
        let url_stall = format!("http://127.0.0.1:{stall_port}/stalled.zip");
        std::thread::spawn(move || {
            let t = super::desktop_updater::DesktopUpdateTransport::new(true);
            let res = t.download_to_file(TransportDownloadOptions {
                url: &url_stall,
                destination: &part_stall,
                expected_size: Some(1024),
                stall_timeout_ms: 120_000,
                cancel: &cancel_stall,
                on_progress: &|_, _| {},
            });
            let _sent = res_tx.send(res);
        });
        let (_wait_tx, wait_rx) = std::sync::mpsc::channel::<()>();
        let _timeout = wait_rx.recv_timeout(Duration::from_millis(50));
        cancel_trigger.cancel();
        let outcome = res_rx.recv_timeout(Duration::from_secs(1)).expect("in-flight HTTP must cancel promptly");
        assert_eq!(outcome, Err(UpdateTransportError::Cancelled));
        let _sent = done_tx.send(());
        let _joined = stall_srv.join();
    }

    #[test]
    fn packaged_renderer_check_produces_single_feedback_without_duplicate_main_dialog() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = test_profile(dir.path());
        bootstrap(&paths).expect("bootstrap");

        // Feed announcing an older/equal version -> UpToDate.
        let feed_dir = dir.path().join("feed-uptodate");
        std::fs::create_dir_all(&feed_dir).expect("mkdir feed");
        std::fs::write(feed_dir.join("Aiden-Agent-0.1.0-arm64-mac.zip"), b"zip").expect("write zip");
        let feed_path = aiden_updater::feed::prepare_mac_update_feed(&feed_dir, "arm64", "0.1.0", false)
            .expect("prepare latest-mac.yml");
        let feed_yaml = std::fs::read_to_string(&feed_path).expect("read latest-mac.yml");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let base = format!("http://127.0.0.1:{port}");
        let srv = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                let _r = reader.read_line(&mut line);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    feed_yaml.len(),
                    feed_yaml
                );
                let _w = stream.write_all(resp.as_bytes());
            }
        });

        let app_dir = dir.path().join("Aiden Agent.app");
        let exe = app_dir.join("Contents/MacOS/aiden-desktop");
        let resources = app_dir.join("Contents/Resources");
        std::fs::create_dir_all(exe.parent().expect("parent")).expect("mkdir");
        std::fs::create_dir_all(&resources).expect("mkdir");
        std::fs::write(&exe, b"bin").expect("write");
        std::fs::write(resources.join("app-update.yml"), format!("provider: generic\nurl: {base}\n")).expect("write");

        let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
        let (ui, rx) = UiSender::channel(WakeSlot::default());
        let probe = DesktopRuntimeProbe {
            platform: Platform::MacOs,
            arch: "arm64".into(),
            executable_path: exe,
            debug_assertions: false,
            runtime_profile_env: None,
            app_image: None,
            app_dir: None,
            mount_info: None,
            uid: Some(501),
            #[cfg(unix)]
            linux_tools: None,
            #[cfg(unix)]
            dpkg_info_dir: None,
            #[cfg(unix)]
            system_uid: None,
        };
        let updater = build_desktop_updater_from_probe(&paths, &env, ui.clone(), &probe, true);
        let mut app = App::new(paths, env);
        app.services.updater = updater;
        app.services.ui = ui;

        // Renderer Settings -> About check calls start_update_check() -> check_now_async(false).
        assert!(app.start_update_check().is_none());
        let mut dialog_events = 0usize;
        let mut finished_events = 0usize;
        let deadline = std::time::Duration::from_secs(3);
        while let Ok(ev) = rx.recv_timeout(deadline) {
            match ev {
                crate::app::UiEvent::App(crate::app::AppEvent::UpdaterDialog(_)) => dialog_events += 1,
                crate::app::UiEvent::App(crate::app::AppEvent::UpdaterCheckFinished { manual, outcome }) => {
                    assert!(!manual);
                    assert_eq!(outcome, AppUpdateCheckOutcome::UpToDate);
                    finished_events += 1;
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(finished_events, 1, "renderer check must settle once via UpdaterCheckFinished");
        assert_eq!(dialog_events, 0, "renderer check must NOT emit a duplicate main UpdaterDialog");
        app.services.updater.dispose();
        let _joined = srv.join();
    }
}
