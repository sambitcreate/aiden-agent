//! Every feature's host trait, implemented once over [`App`] and the headless services.

use std::path::PathBuf;

use aiden_composer_core::ask_user_question::AskUserQuestionResponse;
use aiden_composer_core::keys::ShortcutTarget;
use aiden_core::Platform;
use aiden_feature_approvals::{ApprovalReply, ApprovalsHost, ApprovalsState};
use aiden_feature_composer::{
    ComposerHost, ComposerSlot, ComposerSnapshot, ComposerState, SendMode, SubmittedDraft, WorkspaceEntry,
};
use aiden_feature_models::{ModelSelection, ModelsHost, ModelsUi};
use aiden_feature_onboarding::{ChooserView, OnboardingHost, OnboardingUi, ProvidersState, UsageDataView};
use aiden_feature_providers::{CatalogStatus, ProvidersHost, ProvidersLoad, ProvidersRequest, ProvidersUi, RequestId};
use aiden_feature_settings::{
    AppInfo, AppInfoState, PageRegistry, SettingsHost, SettingsUi, SidebarView, UsageDataStatus,
};
use aiden_feature_transcript::{
    TranscriptActions, TranscriptClock, TranscriptHost, TranscriptSnapshot, TranscriptSource, TranscriptUi,
};
use aiden_json::Value;
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_markdown::MarkdownTheme;
use aiden_provider_prefs::agent_slider_view::AgentSliderSettings;
use aiden_provider_prefs::model_picker_data::InfoByProvider;
use aiden_provider_prefs::model_preferences::{ModelPreferences, model_preferences_from};
use aiden_provider_prefs::types::Provider;
use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingReadiness, OnboardingSnapshot, SatisfiedStep};
use aiden_settings_core::{AppSettings, SettingsCapabilities, SettingsPageId};
use aiden_shared::provider_failure::ProviderFailureAction;
use aiden_shell::focus_regions::RegionSpec;
use aiden_shell::host::{ChatTopBarHost, ShellUi, ShellUiAccess, SidebarData, SidebarHost, TopBarData};
use aiden_shell_core::focus::FocusRegion;
use aiden_shell_core::route::Route;
use aiden_shell_core::sidebar::GroupMenuItem;
use aiden_theme::{AppearanceConfig, AppearanceMode};
use aiden_transcript_core::effects::TranscriptEffect;
use aiden_ui::{Motion, Pal, Type};
use aiden_updater::AppUpdateCheckOutcome;
use rune::{El, KeyEvent, Tx};

use crate::app::{App, ToastKind};

/// The palette, type and motion of the applied appearance.
pub fn kit(s: &App) -> (Pal, Type, Motion) {
    (Pal::new(&s.applied), Type::of(&s.applied), Motion::new(AppEnv::reduced_motion(s)))
}

impl AppEnv for App {
    fn now_ms(&self) -> i64 {
        self.now()
    }
    fn platform(&self) -> Platform {
        self.env.platform
    }
    fn reduced_motion(&self) -> bool {
        self.applied.reduce_motion
    }
}

impl AppFeedback for App {
    fn toast(&mut self, title: &str, description: Option<&str>) {
        self.toast_now(ToastKind::Normal, title, description);
    }
    fn toast_success(&mut self, title: &str, description: Option<&str>) {
        self.toast_now(ToastKind::Success, title, description);
    }
    fn toast_error(&mut self, title: &str, description: Option<&str>) {
        self.toast_now(ToastKind::Error, title, description);
    }
}

impl AppOverlays for App {}

// -------------------------------------------------------------------------------------------
// Shell.

impl ShellUiAccess for App {
    fn ui(&self) -> &ShellUi {
        &self.shell
    }
    fn ui_mut(&mut self) -> &mut ShellUi {
        &mut self.shell
    }
}

impl SidebarHost for App {
    fn sidebar(&self) -> &SidebarData {
        &self.sidebar
    }
    fn open_chat(&mut self, id: &str, _tx: &mut Tx) {
        if self.is_draft(id) && self.sidebar.chats.iter().any(|c| c.id == id && c.draft) {
            self.open_draft(id);
        } else {
            self.navigate(Route::Chat { chat_id: id.to_owned() });
        }
    }
    fn new_chat(&mut self, workspace_id: Option<&str>, tx: &mut Tx) {
        App::new_chat(self, workspace_id);
        tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
    }
    fn new_chat_in(&mut self, tx: &mut Tx) {
        App::new_chat(self, None);
        aiden_feature_composer::open_picker::<App>(self, tx);
    }
    fn navigate(&mut self, path: &str, _tx: &mut Tx) {
        App::navigate(self, Route::parse(path));
    }
    fn rename_chat(&mut self, id: &str, title: &str) -> Result<(), String> {
        self.services.chats.rename(id, title, None).map_err(|e| e.to_string())?;
        self.reload_chats();
        self.sync();
        Ok(())
    }
    fn delete_chat(&mut self, id: &str) -> Result<(), String> {
        // The headless chat store has no delete yet (tracked for v0.2); say so rather than pretend.
        let _ = id;
        Err("Deleting chats isn't available in this build yet.".to_owned())
    }
    fn add_workspace_folder(&mut self, path: PathBuf, _tx: &mut Tx) {
        match crate::workspaces::add_folder(self, &path) {
            Ok(id) => {
                self.composer_snap.active_workspace_id = Some(id);
                self.reload_workspaces();
                self.sync();
            }
            Err(e) => self.toast_error_now("The folder could not be added.", Some(&e)),
        }
    }
    fn new_empty_workspace(&mut self, _tx: &mut Tx) {
        match crate::workspaces::create(self, "New workspace", None) {
            Ok(_) => {
                self.reload_workspaces();
                self.sync();
            }
            Err(e) => self.toast_error_now("The workspace could not be created.", Some(&e)),
        }
    }
    fn workspace_action(&mut self, _workspace_id: &str, _item: GroupMenuItem, _tx: &mut Tx) {}
    fn retry_load(&mut self, _tx: &mut Tx) {
        self.reload_chats();
        self.sync();
    }
    fn persist(&mut self, key: &str, value: String) {
        crate::ui_state::persist(self, key, &value);
    }
    fn history(&self) -> (bool, bool) {
        (self.history_index > 0, self.history_index + 1 < self.history.len())
    }
    fn traverse(&mut self, direction: i32, _tx: &mut Tx) {
        self.traverse_history(direction);
    }
    fn regions(&self) -> Vec<RegionSpec> {
        vec![RegionSpec {
            region: FocusRegion::Composer,
            container: "chat-page".to_owned(),
            entry: Some(aiden_feature_composer::COMPOSER_INPUT_KEY.to_owned()),
        }]
    }
    fn command_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        crate::commands::dispatch_key(self, ev, tx)
    }
}

impl ChatTopBarHost for App {
    fn top_bar(&self) -> &TopBarData {
        &self.top
    }
    fn rename_open_chat(&mut self, title: &str) -> Result<(), String> {
        let Some(id) = self.open_chat_id().map(str::to_owned) else { return Ok(()) };
        SidebarHost::rename_chat(self, &id, title)
    }
}

// -------------------------------------------------------------------------------------------
// Transcript.

impl TranscriptSource for App {
    fn transcript(&self) -> &TranscriptSnapshot {
        &self.transcript
    }
}

impl TranscriptActions for App {
    fn transcript_effect(&mut self, effect: TranscriptEffect, tx: &mut Tx) {
        match effect {
            TranscriptEffect::CopyText(text) => tx.copy(text),
            TranscriptEffect::OpenLink(url) => {
                if let Err(e) = crate::links::open_external(self, &url) {
                    self.toast_error_now("The link could not be opened.", Some(&e));
                }
            }
            _ => {}
        }
    }
    /// `useProviderFailureAction`: Open Providers opens Settings; Try again and Continue send
    /// their visible follow-up turn. Compact lands with compaction (v0.2).
    fn provider_failure_action(&mut self, _message_id: &str, action: ProviderFailureAction, _tx: &mut Tx) {
        match action {
            ProviderFailureAction::OpenProviders => {
                App::navigate(self, Route::Settings { section: Some("providers".to_owned()) });
            }
            ProviderFailureAction::TryAgain | ProviderFailureAction::Continue => {
                let Some(follow_up) = action.follow_up() else { return };
                if let Some(actions) = self.transcript.failure_actions.as_mut() {
                    actions.busy = true;
                }
                if let Err(error) = self.send_message(follow_up) {
                    if let Some(actions) = self.transcript.failure_actions.as_mut() {
                        actions.busy = false;
                    }
                    self.toast_error_now(&error, None);
                }
            }
            ProviderFailureAction::Compact => {
                self.toast_now(
                    ToastKind::Normal,
                    "Compacting isn't available in this build yet.",
                    Some("Start a new chat to continue with a shorter context."),
                );
            }
        }
    }
    fn switch_model(&mut self, tx: &mut Tx) {
        aiden_feature_models::popover::open_model_popover(self, tx);
    }
}

impl TranscriptClock for App {
    fn now_ms(&self) -> f64 {
        self.now() as f64
    }
}

impl TranscriptHost for App {
    fn transcript_ui(&self) -> &TranscriptUi {
        &self.transcript_ui
    }
    fn transcript_ui_mut(&mut self) -> &mut TranscriptUi {
        &mut self.transcript_ui
    }
    fn reduced_motion(&self) -> bool {
        self.applied.reduce_motion
    }
    /// The card docks above the composer (`ScrollAreaFooterStack`), never in the scrolled
    /// transcript as well: see the composer's `ApprovalCard` slot.
    fn approval_slot(&self) -> Option<El> {
        None
    }
    fn markdown_theme(&self) -> MarkdownTheme {
        MarkdownTheme::new(&self.applied, self.applied.reduce_motion)
    }
}

// -------------------------------------------------------------------------------------------
// Composer.

impl ComposerHost for App {
    fn appearance(&self) -> Option<&aiden_theme::AppliedAppearance> {
        Some(&self.applied)
    }
    fn open_folder_shortcut(&self) -> Option<String> {
        let binding = self.bindings().get(aiden_keymap::CommandId::WorkspaceOpenFolder)?;
        let platform = aiden_keymap::accelerator::KeyboardPlatform::from_host(self.env.platform);
        Some(aiden_keymap::accelerator::pretty_accelerator_for_platform(Some(binding), platform))
    }
    fn composer(&self) -> &ComposerState {
        &self.composer
    }
    fn composer_mut(&mut self) -> &mut ComposerState {
        &mut self.composer
    }
    fn snapshot(&self) -> &ComposerSnapshot {
        &self.composer_snap
    }
    fn send(&mut self, draft: SubmittedDraft, mode: SendMode) -> Result<(), String> {
        match mode {
            SendMode::Send => self.send_message(&draft.text),
            // v0.1 runs no steering (`steer_available` is false), so a steer queues like TS
            // does when the running reply cannot take steering.
            SendMode::Queue | SendMode::Steer => {
                let chat_id = self.composer_chat_id();
                if !self.live.contains_key(&chat_id) {
                    return self.send_message(&draft.text);
                }
                self.queue_message(&chat_id, &draft.text);
                Ok(())
            }
        }
    }
    fn remove_queued(&mut self, id: &str) {
        App::remove_queued(self, id);
    }
    fn set_busy_mode(&mut self, mode: aiden_composer_core::submission::BusySendMode) {
        self.busy_mode = mode;
        self.sync();
    }
    fn stop(&mut self) {
        App::stop(self);
    }
    fn pick_files(&mut self, tx: &mut Tx) {
        let _ = tx;
        self.toast_now(ToastKind::Info, "Attachments arrive in a later version.", None);
    }
    fn select_workspace(&mut self, id: &str) {
        self.composer_snap.active_workspace_id = Some(id.to_owned());
        let patch = aiden_json::json!({ "lastWorkspaceId": id });
        if self.services.settings.set(&patch).is_ok() {
            self.reload_settings();
        }
        self.sync();
    }
    fn create_scratch_workspace(&mut self) {
        match crate::workspaces::create(self, "Scratch", None) {
            Ok(id) => {
                self.reload_workspaces();
                ComposerHost::select_workspace(self, &id);
            }
            Err(e) => self.toast_error_now("The workspace could not be created.", Some(&e)),
        }
    }
    fn choose_no_workspace(&mut self) {
        self.composer_snap.active_workspace_id = None;
        self.sync();
    }
    fn open_folder(&mut self, path: PathBuf) {
        match crate::workspaces::add_folder(self, &path) {
            Ok(id) => {
                self.reload_workspaces();
                ComposerHost::select_workspace(self, &id);
            }
            Err(e) => self.toast_error_now("The folder could not be added.", Some(&e)),
        }
    }
    fn answer_question(&mut self, _response: AskUserQuestionResponse) {}
    fn run_slash_command(&mut self, name: &str, _argument: &str) {
        match name {
            "new" => App::new_chat(self, None),
            "settings" => App::navigate(self, Route::Settings { section: None }),
            _ => {}
        }
    }
    fn slot(&self, slot: ComposerSlot, p: &Pal, t: &Type) -> Option<El> {
        match slot {
            ComposerSlot::ModelTrigger => {
                let look = aiden_feature_models::Look { p: *p, t: *t, m: Motion::new(self.applied.reduce_motion) };
                Some(aiden_feature_models::popover::agent_model_popover(self, &look))
            }
            ComposerSlot::ThinkingControl => None,
            ComposerSlot::ApprovalCard => {
                // The card while one waits, then its status line (`ApprovalStatusLine`).
                (self.approvals.pending.is_some() || self.approvals.answered.is_some())
                    .then(|| aiden_feature_approvals::view_with(self, p, t))
            }
        }
    }
}

// -------------------------------------------------------------------------------------------
// Approvals.

impl ApprovalsHost for App {
    fn appearance(&self) -> Option<&aiden_theme::AppliedAppearance> {
        Some(&self.applied)
    }
    fn approvals(&self) -> &ApprovalsState {
        &self.approvals
    }
    fn approvals_mut(&mut self) -> &mut ApprovalsState {
        &mut self.approvals
    }
    fn send_decision(&mut self, reply: &ApprovalReply) {
        self.decide(reply);
    }
    fn shortcut_target(&self, focused: Option<&str>) -> ShortcutTarget {
        let message_box = focused.is_some_and(|f| f.ends_with(aiden_feature_composer::COMPOSER_INPUT_KEY));
        ShortcutTarget {
            reserved_surface: false,
            editable: message_box || crate::commands::is_text_field(focused),
            message_box,
            overlay_open: self.shell.overlay_open(),
        }
    }
    fn message_drafts(&self) -> Vec<String> {
        vec![self.composer.edit.text.clone()]
    }
}

// -------------------------------------------------------------------------------------------
// Settings.

fn providers_page(s: &App, _section: aiden_settings_core::SettingsSection, look: &aiden_feature_settings::Look) -> El {
    let look = aiden_feature_providers::Look { p: look.p, t: look.t, m: look.m };
    aiden_feature_providers::providers_page(s, &look)
}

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
        if self.history_index > 0 {
            self.traverse_history(-1);
        } else {
            App::navigate(self, Route::Home);
        }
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
        self.sync();
        Ok(())
    }
    fn appearance_config(&self) -> Option<&AppearanceConfig> {
        Some(&self.appearance)
    }
    fn preview_appearance(&mut self, config: &AppearanceConfig) {
        self.appearance = config.clone();
        self.apply_appearance();
    }
    fn save_appearance(&mut self, config: &AppearanceConfig) -> Result<(), String> {
        self.services.settings.set_appearance(config).map_err(|e| e.to_string())?;
        self.appearance = config.clone();
        self.apply_appearance();
        Ok(())
    }
    fn system_dark(&self) -> bool {
        self.env.dark
    }
    fn request_theme_source(&mut self, _mode: AppearanceMode) {}
    fn sidebar_view(&self) -> SidebarView {
        SidebarView::Projects
    }
    fn set_sidebar_view(&mut self, _view: SidebarView) {}
    fn usable_model(&self) -> Option<bool> {
        Some(!self.selection.model.is_empty())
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
        self.onboarding_ui = OnboardingUi::default();
        Ok(())
    }
    fn usage_data_status(&self) -> Option<UsageDataStatus> {
        Some(UsageDataStatus { enabled: false, env_disabled: true, has_key: false, notice_pending: false })
    }
    fn set_usage_data_enabled(&mut self, _enabled: bool) -> Result<(), String> {
        Err("Usage data isn't sent from this build.".to_owned())
    }
}

// -------------------------------------------------------------------------------------------
// Onboarding.

fn chooser(s: &App, look: &aiden_feature_onboarding::Look) -> El {
    let look = aiden_feature_providers::Look { p: look.p, t: look.t, m: look.m };
    aiden_feature_providers::connection_chooser(s, false, &look)
}

impl App {
    fn readiness(&self, provider_id: Option<&str>) -> OnboardingReadiness {
        let profile_ready = self.services.profile.ready().unwrap_or(false);
        let provider_ready = provider_id
            .and_then(|id| self.providers.iter().find(|p| p.id == id))
            .is_some_and(|p| !p.models.is_empty() && (!p.needs_key || p.has_key));
        OnboardingReadiness { profile_ready, provider_ready, selected_provider_id: provider_id.map(str::to_owned) }
    }

    fn onboarding_snapshot(&self) -> Result<OnboardingSnapshot, String> {
        let profile_ready = self.services.profile.ready().unwrap_or(false);
        let providers = crate::onboarding::onboarding_providers(&self.providers);
        self.services.onboarding.snapshot(profile_ready, &providers).map_err(|e| e.to_string())
    }
}

impl OnboardingHost for App {
    fn onboarding_ui(&self) -> &OnboardingUi {
        &self.onboarding_ui
    }
    fn onboarding_ui_mut(&mut self) -> &mut OnboardingUi {
        &mut self.onboarding_ui
    }
    fn onboarding_look(&self) -> aiden_feature_onboarding::Look {
        aiden_feature_onboarding::Look::applied(&self.applied, self.applied.reduce_motion)
    }
    fn viewport(&self) -> (f32, f32) {
        App::viewport(self)
    }
    fn save_profile_name(&mut self, name: &str) -> Result<(), String> {
        self.services.profile.set_name(name).map(|_| ()).map_err(|e| e.to_string())
    }
    fn set_onboarding_progress(
        &mut self,
        _step: SatisfiedStep,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String> {
        let ready = self.readiness(provider_id);
        self.services.onboarding.record_progress(&ready).map_err(|e| e.to_string())?;
        self.onboarding_snapshot()
    }
    fn set_onboarding_outcome(
        &mut self,
        outcome: OnboardingOutcome,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String> {
        let ready = self.readiness(provider_id);
        match outcome {
            OnboardingOutcome::Completed => self.services.onboarding.complete(&ready).map(|_| ()),
            OnboardingOutcome::Deferred => self.services.onboarding.defer(&ready).map(|_| ()),
            OnboardingOutcome::Incomplete => self.services.onboarding.record_progress(&ready).map(|_| ()),
        }
        .map_err(|e| e.to_string())?;
        self.onboarding_snapshot()
    }
    fn onboarding_providers(&self) -> ProvidersState {
        if self.providers_loaded { ProvidersState::Ready(self.providers.clone()) } else { ProvidersState::Loading }
    }
    fn reload_providers(&mut self) {
        App::reload_providers(self);
    }
    fn available_chat_model(&self, provider: &Provider) -> Option<String> {
        let provider = self.providers.iter().find(|p| p.id == provider.id).unwrap_or(provider);
        provider
            .default_model
            .clone()
            .filter(|m| provider.models.contains(m))
            .or_else(|| provider.models.first().cloned())
    }
    fn persist_model_selection(&mut self, provider_id: &str, model: &str) {
        self.selection =
            ModelSelection { provider_id: provider_id.to_owned(), model: model.to_owned(), thinking_level: None };
        self.save_selection();
        self.sync();
    }
    fn provider_chooser(&self) -> Option<ChooserView<Self>> {
        Some(chooser)
    }
    fn usage_data(&self) -> Option<UsageDataView> {
        None
    }
    fn set_usage_data_enabled(&mut self, _enabled: bool) -> Result<(), String> {
        Ok(())
    }
    fn mark_usage_notice_shown(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn onboarding_closed(&mut self, tx: &mut Tx) {
        self.reload_providers();
        self.sync();
        tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
    }
}

// -------------------------------------------------------------------------------------------
// Models.

impl ModelsHost for App {
    fn models_ui(&self) -> &ModelsUi {
        &self.models_ui
    }
    fn models_ui_mut(&mut self) -> &mut ModelsUi {
        &mut self.models_ui
    }
    fn model_providers(&self) -> &[Provider] {
        &self.providers
    }
    fn model_catalog(&self) -> Option<&InfoByProvider> {
        self.models_info.as_ref()
    }
    fn model_preferences(&self) -> ModelPreferences {
        let stored = self.services.settings.get_raw().ok();
        model_preferences_from(stored.as_ref())
    }
    fn save_pinned_models(&mut self, pinned: Vec<String>) -> Result<Vec<String>, String> {
        let patch = aiden_json::json!({ "pinnedModels": pinned.clone() });
        self.services.settings.set(&patch).map_err(|e| e.to_string())?;
        Ok(pinned)
    }
    fn save_recent_models(&mut self, recent: Vec<String>) -> Result<(), String> {
        let patch = aiden_json::json!({ "recentModels": recent });
        self.services.settings.set(&patch).map(|_| ()).map_err(|e| e.to_string())
    }
    fn model_selection(&self) -> ModelSelection {
        self.selection.clone()
    }
    fn choose_model(&mut self, provider_id: &str, model: &str) {
        self.selection =
            ModelSelection { provider_id: provider_id.to_owned(), model: model.to_owned(), thinking_level: None };
        self.save_selection();
        self.sync();
    }
    fn choose_stop(&mut self, provider_id: &str, model: &str, thinking_level: Option<&str>) {
        self.selection = ModelSelection {
            provider_id: provider_id.to_owned(),
            model: model.to_owned(),
            thinking_level: thinking_level.map(str::to_owned),
        };
        self.save_selection();
        self.sync();
    }
    fn agent_slider(&self) -> Option<&AgentSliderSettings> {
        None
    }
    fn save_agent_slider(&mut self, _next: AgentSliderSettings) -> Result<(), String> {
        Ok(())
    }
    fn seed_agent_slider(
        &mut self,
        _provider_id: &str,
        _model: &str,
        _thinking_level: Option<&str>,
        _levels: &[&'static str],
    ) -> Result<(), String> {
        Ok(())
    }
    fn generation_busy(&self) -> bool {
        self.open_chat_busy()
    }
    fn open_settings_section(&mut self, section: &str) {
        App::navigate(self, Route::Settings { section: Some(section.to_owned()) });
    }
    fn viewport(&self) -> (f32, f32) {
        App::viewport(self)
    }
}

// -------------------------------------------------------------------------------------------
// Providers.

impl ProvidersHost for App {
    fn providers_ui(&self) -> &ProvidersUi {
        &self.providers_ui
    }
    fn providers_ui_mut(&mut self) -> &mut ProvidersUi {
        &mut self.providers_ui
    }
    fn provider_list(&self) -> ProvidersLoad<'_> {
        if self.providers_loaded { ProvidersLoad::Ready(&self.providers) } else { ProvidersLoad::Loading }
    }
    fn refetch_providers(&mut self) {
        App::reload_providers(self);
    }
    fn catalog_status(&self) -> CatalogStatus {
        CatalogStatus { source: "bundled".to_owned(), fetched_at: None }
    }
    fn request(&mut self, request: ProvidersRequest) -> RequestId {
        let id = self.next_request_id();
        self.provider_requests.insert(id, request.clone());
        crate::providers::run_request(
            self.services.stores.clone(),
            self.services.discovery.clone(),
            self.services.ui.clone(),
            id,
            request,
        );
        id
    }
    fn viewport(&self) -> (f32, f32) {
        App::viewport(self)
    }
}

/// The composer's draft workspace, for tests.
pub fn active_workspace(s: &App) -> Option<&WorkspaceEntry> {
    let id = s.composer_snap.active_workspace_id.as_deref()?;
    s.workspaces.iter().find(|w| w.id == id)
}
