//! The onboarding golden's host while the guided provider chooser is on screen: the providers
//! feature draws that chooser (`connection_chooser`), so the mounted host must be both an
//! `OnboardingHost` and a `ProvidersHost`. The production app's `App` is the same pair; this
//! wrapper is the test's stand-in around `FakeOnboardingHost`.

use aiden_feature_onboarding::fake::FakeOnboardingHost;
use aiden_feature_onboarding::{Look, OnboardingHost, OnboardingUi, ProvidersState, UsageDataView};
use aiden_feature_providers::host::{
    CatalogStatus, ProvidersHost, ProvidersLoad, ProvidersRequest, ProvidersUi, RequestId,
};
use aiden_provider_prefs::types::Provider;
use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingSnapshot, SatisfiedStep};
use rune::El;

/// The fake onboarding host plus the chooser's own state.
pub struct ChooserHost {
    pub onboarding: FakeOnboardingHost,
    pub providers_ui: ProvidersUi,
}

impl ChooserHost {
    pub fn new(onboarding: FakeOnboardingHost) -> Self {
        Self { onboarding, providers_ui: ProvidersUi::default() }
    }
}

impl aiden_kernel::AppEnv for ChooserHost {
    fn now_ms(&self) -> i64 {
        self.onboarding.now_ms()
    }
    fn platform(&self) -> aiden_core::Platform {
        self.onboarding.platform()
    }
    fn reduced_motion(&self) -> bool {
        self.onboarding.reduced_motion()
    }
}

impl aiden_kernel::AppFeedback for ChooserHost {
    fn toast_error(&mut self, title: &str, description: Option<&str>) {
        self.onboarding.toast_error(title, description);
    }
}

impl aiden_kernel::AppOverlays for ChooserHost {}

impl OnboardingHost for ChooserHost {
    fn onboarding_ui(&self) -> &OnboardingUi {
        self.onboarding.onboarding_ui()
    }
    fn onboarding_ui_mut(&mut self) -> &mut OnboardingUi {
        self.onboarding.onboarding_ui_mut()
    }
    fn onboarding_look(&self) -> Look {
        self.onboarding.onboarding_look()
    }
    fn viewport(&self) -> (f32, f32) {
        self.onboarding.viewport()
    }
    fn leading_cluster_offset(&self) -> f32 {
        self.onboarding.leading_cluster_offset()
    }
    fn window_controls_inset(&self) -> f32 {
        self.onboarding.window_controls_inset()
    }
    fn app_icon(&self) -> Option<rune::Pixels> {
        self.onboarding.app_icon()
    }
    fn save_profile_name(&mut self, name: &str) -> Result<(), String> {
        self.onboarding.save_profile_name(name)
    }
    fn set_onboarding_progress(
        &mut self,
        step: SatisfiedStep,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String> {
        self.onboarding.set_onboarding_progress(step, provider_id)
    }
    fn set_onboarding_outcome(
        &mut self,
        outcome: OnboardingOutcome,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String> {
        self.onboarding.set_onboarding_outcome(outcome, provider_id)
    }
    fn onboarding_providers(&self) -> ProvidersState {
        self.onboarding.onboarding_providers()
    }
    fn available_chat_model(&self, provider: &Provider) -> Option<String> {
        self.onboarding.available_chat_model(provider)
    }
    fn persist_model_selection(&mut self, provider_id: &str, model: &str) {
        self.onboarding.persist_model_selection(provider_id, model);
    }
    fn provider_chooser(&self) -> Option<aiden_feature_onboarding::ChooserView<Self>> {
        Some(chooser)
    }
    fn usage_data(&self) -> Option<UsageDataView> {
        self.onboarding.usage_data()
    }
    fn set_usage_data_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.onboarding.set_usage_data_enabled(enabled)
    }
    fn mark_usage_notice_shown(&mut self) -> Result<(), String> {
        self.onboarding.mark_usage_notice_shown()
    }
}

impl ProvidersHost for ChooserHost {
    fn providers_ui(&self) -> &ProvidersUi {
        &self.providers_ui
    }
    fn providers_ui_mut(&mut self) -> &mut ProvidersUi {
        &mut self.providers_ui
    }
    fn provider_list(&self) -> ProvidersLoad<'_> {
        match &self.onboarding.providers {
            ProvidersState::Loading => ProvidersLoad::Loading,
            ProvidersState::Failed => ProvidersLoad::Failed,
            ProvidersState::Ready(list) => ProvidersLoad::Ready(list),
        }
    }
    fn refetch_providers(&mut self) {
        self.onboarding.reload_providers();
    }
    fn catalog_status(&self) -> CatalogStatus {
        CatalogStatus { source: "bundled".to_owned(), fetched_at: None }
    }
    fn request(&mut self, _request: ProvidersRequest) -> RequestId {
        0
    }
}

/// The chooser the onboarding step mounts (`onboarding-flow.tsx` -> `GuidedProviderChooser`).
fn chooser(host: &ChooserHost, look: &Look) -> El {
    let look = aiden_feature_providers::Look { p: look.p, t: look.t, m: look.m };
    aiden_feature_providers::connection_chooser(host, false, &look)
}
