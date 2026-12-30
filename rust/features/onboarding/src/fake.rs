//! `FakeOnboardingHost`: an in-memory [`OnboardingHost`] for tests, goldens and the gallery;
//! every call is recorded.

use aiden_core::Platform;
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_provider_prefs::types::Provider;
use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingSnapshot, OnboardingState, SatisfiedStep};
use aiden_theme::{AppearanceConfig, AppearanceMode, PresetId, Scheme, preset_variant};

use crate::Look;
use crate::host::{OnboardingHost, OnboardingUi, OnboardingWorkspaceSummary, ProvidersState, UsageDataView};

/// A call the fake recorded.
#[derive(Debug, Clone, PartialEq)]
pub enum FakeCall {
    SetName(String),
    Progress(SatisfiedStep, Option<String>),
    Outcome(OnboardingOutcome, Option<String>),
    UsageEnabled(bool),
    MarkNoticeShown,
    MarkNoticeChoice(String),
    PersistModel(String, String),
    Closed,
    BotsList,
    CreateFirstBot,
    GetAccessNotice,
    AcceptFirstBotAccess(String),
    IntroduceBot(String),
    OpenBotChat(String),
    SetAppearanceMode(AppearanceMode),
    SetAppearancePreset(PresetId),
    PickFolder,
    ApplyStarterApprovals { workspace_id: String, permission: String, approval_mode: Option<String> },
    OpenNewChatInWorkspace(String),
    GetStartedOpenFolder,
    GetStartedTryBot,
    DismissGetStarted,
    ReloadOnboarding,
    SelectChatGpt,
    ValidateHostedApiKey { provider_id: String, key: String },
    CheckEndpoint(Provider),
    SaveEndpoint(Provider),
    SetBuiltinKey { provider_id: String, key: String },
    StartBuiltinOAuth { provider_id: String, method_type: String },
    RespondBuiltinAuth { provider_id: String, value: String },
    CancelBuiltinAuth(String),
    OpenCustomProvider,
    RequestHarnessStatus(String),
}

/// An in-memory onboarding host.
#[derive(Debug)]
pub struct FakeOnboardingHost {
    pub ui: OnboardingUi,
    pub dark: bool,
    pub platform: Platform,
    pub viewport: (f32, f32),
    pub providers: ProvidersState,
    /// The chat model each provider id offers.
    pub chat_models: Vec<(String, String)>,
    pub usage: Option<UsageDataView>,
    pub fail_usage_save: bool,
    pub fail_name: Option<String>,
    pub calls: Vec<FakeCall>,
    pub errors: Vec<String>,
    /// What `app_icon` answers.
    pub app_icon: Option<rune::Pixels>,
    /// Capabilities returned by `feature_capabilities()`.
    pub capabilities: Option<crate::provider::FeatureCapabilities>,
    /// Existing bots count (`Ok(true)` = empty store, `Ok(false)` = bots exist, `Err` = read failed).
    pub bots_list_empty: Result<bool, String>,
    /// Failure for `create_first_bot`.
    pub fail_create_first_bot: Option<String>,
    /// Stored access-notice decision (`None` = pending, `Some("customize_first")` = review-first, `Some("continue_full")` = accepted).
    pub notice_decision: Option<String>,
    /// Failure for `first_bot_access_notice`.
    pub fail_access_notice: Option<String>,
    /// Failure for `accept_first_bot_access_decision`.
    pub fail_accept_access: Option<String>,
    /// Appearance config shown and mutated by Step 1.
    pub appearance: AppearanceConfig,
    /// Trailing window-controls inset for Linux Aiden chrome layout tests.
    pub window_controls_inset: f32,
    pub leading_cluster_offset: f32,
    /// Gemini usage scope (`"transcription_only"` / `"models_and_transcription"`).
    pub gemini_usage_scope: Option<String>,
    /// Active workspace reported to Step 3.
    pub active_workspace: Option<OnboardingWorkspaceSummary>,
    /// Workspace returned when `pick_onboarding_folder` is triggered.
    pub pick_folder_result: Option<OnboardingWorkspaceSummary>,
    /// Monotonic request id returned by async Step 2 host methods.
    pub next_request_id: u64,
    /// Whether an agent-backed provider runtime (Google Antigravity) reports installed.
    pub harness_ready: bool,
    /// Optional sign-in hint shown while the agent-backed runtime is not installed.
    pub harness_hint: Option<String>,
    /// Whether the fake renders a stub `harness-runtime-section` for agent-backed cards.
    pub render_harness_section: bool,
}

impl FakeOnboardingHost {
    /// A host whose state has loaded at the profile step.
    pub fn new() -> Self {
        let mut host = Self {
            ui: OnboardingUi::default(),
            dark: false,
            platform: Platform::MacOs,
            viewport: (1280.0, 800.0),
            providers: ProvidersState::Ready(Vec::new()),
            chat_models: Vec::new(),
            usage: Some(UsageDataView { enabled: true, env_disabled: false, has_key: true, notice_pending: false }),
            fail_usage_save: false,
            fail_name: None,
            calls: Vec::new(),
            errors: Vec::new(),
            app_icon: None,
            capabilities: None,
            bots_list_empty: Ok(true),
            fail_create_first_bot: None,
            notice_decision: None,
            fail_access_notice: None,
            fail_accept_access: None,
            appearance: AppearanceConfig::default(),
            window_controls_inset: 0.0,
            leading_cluster_offset: 90.0,
            gemini_usage_scope: None,
            active_workspace: None,
            pick_folder_result: None,
            next_request_id: 1,
            harness_ready: true,
            harness_hint: None,
            render_harness_section: true,
        };
        crate::machine::loaded(&mut host, Ok(snapshot(SatisfiedStep::None, None, false, false)));
        host
    }

    /// The calls on one channel.
    pub fn calls_matching(&self, f: impl Fn(&FakeCall) -> bool) -> Vec<&FakeCall> {
        self.calls.iter().filter(|c| f(c)).collect()
    }

    /// A provider ready for chat with `model`.
    pub fn add_provider(&mut self, provider: Provider, model: &str) {
        self.chat_models.push((provider.id.clone(), model.to_owned()));
        if let ProvidersState::Ready(list) = &mut self.providers {
            list.push(provider);
        }
    }
}

impl Default for FakeOnboardingHost {
    fn default() -> Self {
        Self::new()
    }
}

/// A snapshot for the fake to answer with.
pub fn snapshot(
    step: SatisfiedStep,
    provider: Option<&str>,
    profile_ready: bool,
    provider_ready: bool,
) -> OnboardingSnapshot {
    OnboardingSnapshot {
        state: OnboardingState {
            outcome: OnboardingOutcome::Incomplete,
            last_satisfied_step: step,
            selected_provider_id: provider.map(str::to_owned),
        },
        profile_ready,
        provider_ready,
    }
}

impl AppEnv for FakeOnboardingHost {
    fn now_ms(&self) -> i64 {
        0
    }

    fn platform(&self) -> Platform {
        self.platform
    }

    fn reduced_motion(&self) -> bool {
        true
    }
}

impl AppFeedback for FakeOnboardingHost {
    fn toast_error(&mut self, title: &str, _description: Option<&str>) {
        self.errors.push(title.to_owned());
    }
}

impl AppOverlays for FakeOnboardingHost {}

impl OnboardingHost for FakeOnboardingHost {
    fn app_icon(&self) -> Option<rune::Pixels> {
        self.app_icon.clone()
    }
    fn onboarding_ui(&self) -> &OnboardingUi {
        &self.ui
    }

    fn onboarding_ui_mut(&mut self) -> &mut OnboardingUi {
        &mut self.ui
    }

    fn onboarding_look(&self) -> Look {
        Look::fallback(self.dark)
    }

    fn viewport(&self) -> (f32, f32) {
        self.viewport
    }

    fn window_controls_inset(&self) -> f32 {
        self.window_controls_inset
    }
    fn leading_cluster_offset(&self) -> f32 {
        self.leading_cluster_offset
    }

    fn onboarding_gemini_usage_scope(&self) -> Option<String> {
        self.gemini_usage_scope.clone()
    }

    fn save_profile_name(&mut self, name: &str) -> Result<(), String> {
        if let Some(message) = &self.fail_name {
            return Err(message.clone());
        }
        self.calls.push(FakeCall::SetName(name.to_owned()));
        Ok(())
    }

    fn set_onboarding_progress(
        &mut self,
        step: SatisfiedStep,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String> {
        self.calls.push(FakeCall::Progress(step, provider_id.map(str::to_owned)));
        Ok(snapshot(step, provider_id, true, provider_id.is_some()))
    }

    fn set_onboarding_outcome(
        &mut self,
        outcome: OnboardingOutcome,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String> {
        self.calls.push(FakeCall::Outcome(outcome, provider_id.map(str::to_owned)));
        let mut s = snapshot(SatisfiedStep::Tour, provider_id, true, provider_id.is_some());
        s.state.outcome = outcome;
        Ok(s)
    }

    fn onboarding_providers(&self) -> ProvidersState {
        self.providers.clone()
    }

    fn available_chat_model(&self, provider: &Provider) -> Option<String> {
        self.chat_models.iter().find(|(id, _)| *id == provider.id).map(|(_, m)| m.clone())
    }

    fn persist_model_selection(&mut self, provider_id: &str, model: &str) {
        self.calls.push(FakeCall::PersistModel(provider_id.to_owned(), model.to_owned()));
    }

    fn usage_data(&self) -> Option<UsageDataView> {
        self.usage
    }

    fn set_usage_data_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.calls.push(FakeCall::UsageEnabled(enabled));
        if self.fail_usage_save {
            return Err("disk full".to_owned());
        }
        if let Some(status) = &mut self.usage {
            status.enabled = enabled;
            status.notice_pending = false;
        }
        Ok(())
    }

    fn mark_usage_notice_shown(&mut self) -> Result<(), String> {
        self.calls.push(FakeCall::MarkNoticeShown);
        if let Some(status) = &mut self.usage {
            status.notice_pending = false;
        }
        Ok(())
    }

    fn mark_usage_notice_choice(&mut self, choice: &str) -> Result<(), String> {
        self.calls.push(FakeCall::MarkNoticeChoice(choice.to_owned()));
        if let Some(status) = &mut self.usage {
            status.enabled = choice != "turn-off";
            status.notice_pending = false;
        }
        Ok(())
    }

    fn onboarding_closed(&mut self, _tx: &mut rune::Tx) {
        self.calls.push(FakeCall::Closed);
    }

    fn feature_capabilities(&self) -> Option<crate::provider::FeatureCapabilities> {
        self.capabilities
    }

    fn bots_list_is_empty(&mut self) -> Result<bool, String> {
        self.calls.push(FakeCall::BotsList);
        self.bots_list_empty.clone()
    }

    fn create_first_bot(&mut self) -> Result<crate::bots_step::FirstBotSummary, String> {
        self.calls.push(FakeCall::CreateFirstBot);
        if let Some(err) = &self.fail_create_first_bot {
            return Err(err.clone());
        }
        Ok(crate::bots_step::FirstBotSummary { id: "bot-chief".to_owned(), name: "Chief".to_owned() })
    }

    fn first_bot_access_notice(&mut self) -> Result<crate::bots_step::FirstBotNotice, String> {
        self.calls.push(FakeCall::GetAccessNotice);
        if let Some(err) = &self.fail_access_notice {
            return Err(err.clone());
        }
        Ok(crate::bots_step::FirstBotNotice {
            requires_acknowledgement: self.notice_decision.is_none(),
            accepted_decision: self.notice_decision.clone(),
        })
    }

    fn accept_first_bot_access_decision(&mut self, decision: &str) -> Result<crate::bots_step::FirstBotNotice, String> {
        self.calls.push(FakeCall::AcceptFirstBotAccess(decision.to_owned()));
        if let Some(err) = &self.fail_accept_access {
            return Err(err.clone());
        }
        if self.notice_decision.as_deref() != Some("customize_first") {
            self.notice_decision = Some(decision.to_owned());
        }
        Ok(crate::bots_step::FirstBotNotice {
            requires_acknowledgement: self.notice_decision.is_none(),
            accepted_decision: self.notice_decision.clone(),
        })
    }

    fn introduce_bot(&mut self, bot_id: &str) -> Result<(), String> {
        self.calls.push(FakeCall::IntroduceBot(bot_id.to_owned()));
        Ok(())
    }

    fn open_bot_chat(&mut self, bot_id: &str) {
        self.calls.push(FakeCall::OpenBotChat(bot_id.to_owned()));
    }

    fn onboarding_appearance(&self) -> AppearanceConfig {
        self.appearance.clone()
    }

    fn set_onboarding_appearance_mode(&mut self, mode: AppearanceMode) {
        self.appearance.mode = mode;
        self.calls.push(FakeCall::SetAppearanceMode(mode));
    }

    fn set_onboarding_appearance_preset(&mut self, preset: PresetId) {
        self.appearance.light = preset_variant(preset, Scheme::Light);
        self.appearance.dark = preset_variant(preset, Scheme::Dark);
        self.calls.push(FakeCall::SetAppearancePreset(preset));
    }

    fn active_onboarding_workspace(&self) -> Option<OnboardingWorkspaceSummary> {
        self.active_workspace.clone()
    }

    fn pick_onboarding_folder(&mut self, _tx: &mut rune::Tx) {
        self.calls.push(FakeCall::PickFolder);
        if let Some(ws) = self.pick_folder_result.clone() {
            self.ui.picked_workspace = Some(ws);
        }
    }

    fn apply_starter_workspace_approvals(
        &mut self,
        workspace_id: &str,
        permission: &str,
        approval_mode: Option<&str>,
    ) -> Result<(), String> {
        self.calls.push(FakeCall::ApplyStarterApprovals {
            workspace_id: workspace_id.to_owned(),
            permission: permission.to_owned(),
            approval_mode: approval_mode.map(str::to_owned),
        });
        Ok(())
    }

    fn open_new_chat_in_workspace(&mut self, workspace_id: &str) {
        self.calls.push(FakeCall::OpenNewChatInWorkspace(workspace_id.to_owned()));
    }

    fn open_folder_from_get_started(&mut self, _tx: &mut rune::Tx) {
        self.calls.push(FakeCall::GetStartedOpenFolder);
    }

    fn open_bot_templates_from_get_started(&mut self, _tx: &mut rune::Tx) {
        self.calls.push(FakeCall::GetStartedTryBot);
    }

    fn dismiss_get_started(&mut self) {
        self.ui.get_started_dismissed = true;
        self.calls.push(FakeCall::DismissGetStarted);
    }

    fn reload_onboarding(&mut self) {
        self.calls.push(FakeCall::ReloadOnboarding);
    }

    fn select_onboarding_chatgpt(&mut self) {
        self.calls.push(FakeCall::SelectChatGpt);
    }

    fn validate_onboarding_api_key(&mut self, provider_id: &str, key: &str) -> u64 {
        self.calls.push(FakeCall::ValidateHostedApiKey { provider_id: provider_id.to_owned(), key: key.to_owned() });
        let id = self.next_request_id;
        self.next_request_id += 1;
        id
    }

    fn check_onboarding_endpoint(&mut self, draft: Provider) -> u64 {
        self.calls.push(FakeCall::CheckEndpoint(draft));
        let id = self.next_request_id;
        self.next_request_id += 1;
        id
    }

    fn save_onboarding_endpoint(&mut self, provider: Provider) -> u64 {
        self.calls.push(FakeCall::SaveEndpoint(provider));
        let id = self.next_request_id;
        self.next_request_id += 1;
        id
    }

    fn set_onboarding_builtin_key(&mut self, provider_id: &str, key: &str) -> u64 {
        self.calls.push(FakeCall::SetBuiltinKey { provider_id: provider_id.to_owned(), key: key.to_owned() });
        let id = self.next_request_id;
        self.next_request_id += 1;
        id
    }

    fn start_onboarding_builtin_oauth(&mut self, provider_id: &str, method_type: &str, _tx: &mut rune::Tx) -> u64 {
        self.calls.push(FakeCall::StartBuiltinOAuth {
            provider_id: provider_id.to_owned(),
            method_type: method_type.to_owned(),
        });
        let id = self.next_request_id;
        self.next_request_id += 1;
        id
    }

    fn request_onboarding_harness_status(&mut self, provider_id: &str) {
        self.calls.push(FakeCall::RequestHarnessStatus(provider_id.to_owned()));
    }

    fn onboarding_harness_runtime_section(&self, _provider_id: &str, label: &str, look: &Look) -> Option<rune::El> {
        if !self.render_harness_section {
            return None;
        }
        let status_label = if self.harness_ready { "Installed" } else { "Not installed" };
        Some(
            rune::col()
                .key("harness-runtime-section")
                .child(rune::text(format!("{label} runtime — {status_label}")).font(look.t.small).color(look.p.text2)),
        )
    }

    fn onboarding_harness_ready(&self, _provider_id: &str) -> bool {
        self.harness_ready
    }

    fn onboarding_harness_sign_in_hint(&self, _provider_id: &str) -> Option<String> {
        self.harness_hint.clone()
    }

    fn respond_onboarding_builtin_auth(&mut self, provider_id: &str, value: &str) {
        self.calls.push(FakeCall::RespondBuiltinAuth { provider_id: provider_id.to_owned(), value: value.to_owned() });
    }

    fn cancel_onboarding_builtin_auth(&mut self, provider_id: &str) {
        self.calls.push(FakeCall::CancelBuiltinAuth(provider_id.to_owned()));
    }

    fn open_onboarding_custom_provider(&mut self, _existing: Option<Provider>, _tx: &mut rune::Tx) {
        self.calls.push(FakeCall::OpenCustomProvider);
    }
}
