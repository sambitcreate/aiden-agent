//! `FakeOnboardingHost`: an in-memory [`OnboardingHost`] for tests, goldens and the gallery;
//! every call is recorded.

use aiden_core::Platform;
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_provider_prefs::types::Provider;
use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingSnapshot, OnboardingState, SatisfiedStep};

use crate::Look;
use crate::host::{OnboardingHost, OnboardingUi, ProvidersState, UsageDataView};

/// A call the fake recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeCall {
    SetName(String),
    Progress(SatisfiedStep, Option<String>),
    Outcome(OnboardingOutcome, Option<String>),
    UsageEnabled(bool),
    MarkNoticeShown,
    MarkNoticeChoice(String),
    PersistModel(String, String),
    Closed,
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
}
