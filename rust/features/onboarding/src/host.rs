//! `OnboardingHost`: what the onboarding overlay needs from the app, and the UI state it keeps
//! there. Every call answers at once (the in-process services); a failure is its message.

use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_provider_prefs::types::Provider;
use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingSnapshot, SatisfiedStep};
use rune::{El, TextEdit};

use crate::Look;

/// The connection the provider step confirmed (`connected`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connected {
    pub id: String,
    pub label: String,
    pub model: String,
}

/// `providers:list` as the provider step sees it.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum ProvidersState {
    #[default]
    Loading,
    Failed,
    Ready(Vec<Provider>),
}

/// `AnalyticsStatusView` as the usage-data row reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageDataView {
    pub enabled: bool,
    pub env_disabled: bool,
    pub has_key: bool,
    pub notice_pending: bool,
}

impl UsageDataView {
    /// The switch shows on only when enabled and not turned off by the environment.
    pub const fn shown_enabled(self) -> bool {
        self.enabled && !self.env_disabled
    }
}

/// The overlay's state, kept in the host.
#[derive(Debug, Clone)]
pub struct OnboardingUi {
    /// The overlay is shown.
    pub open: bool,
    /// Main's onboarding state was read (`stateReady`).
    pub state_ready: bool,
    pub load_error: Option<String>,
    /// The visible step (`index`).
    pub index: usize,
    pub name: TextEdit,
    pub name_focused: bool,
    pub connected: Option<Connected>,
    pub saving: bool,
    pub provider_skipped: bool,
    pub provider_error: Option<String>,
    /// The provider the provider step saved (`readyProviderIdRef`).
    pub ready_provider_id: Option<String>,
    /// The snapshot's selected provider.
    pub snapshot_provider_id: Option<String>,
    /// Bumped on every new connection attempt (`attempt`).
    pub attempt: u32,
    /// The two disclosures on the last step.
    pub features_open: bool,
    pub privacy_open: bool,
    /// The usage-data row's "What’s sent" sheet is open (`UsageDataSheet layer="onboarding"`).
    pub usage_sheet_open: bool,
    /// The one-time usage-data notice was answered or closed in this session.
    pub notice_answered: bool,
}

impl Default for OnboardingUi {
    fn default() -> Self {
        Self {
            open: true,
            state_ready: false,
            load_error: None,
            index: 0,
            name: TextEdit::new(""),
            name_focused: false,
            connected: None,
            saving: false,
            provider_skipped: false,
            provider_error: None,
            ready_provider_id: None,
            snapshot_provider_id: None,
            attempt: 0,
            features_open: false,
            privacy_open: false,
            usage_sheet_open: false,
            notice_answered: false,
        }
    }
}

/// Draws the guided provider chooser (the providers feature registers it).
pub type ChooserView<H> = fn(&H, &Look) -> El;

/// What onboarding needs from the app.
pub trait OnboardingHost: AppEnv + AppFeedback + AppOverlays {
    fn onboarding_ui(&self) -> &OnboardingUi;
    fn onboarding_ui_mut(&mut self) -> &mut OnboardingUi;
    fn onboarding_look(&self) -> Look;
    /// The window size (the panel is `min(860, w−32) × min(600, h−60)`).
    fn viewport(&self) -> (f32, f32) {
        (1280.0, 800.0)
    }
    /// The app icon image (`resources/app-icon.png`, `<img src={APP_ICON_URL}>`), decoded by the
    /// app. `None` draws the monochrome Aiden mark instead.
    fn app_icon(&self) -> Option<rune::Pixels> {
        None
    }

    /// `profileApi.setName`.
    fn save_profile_name(&mut self, name: &str) -> Result<(), String>;
    /// `appApi.setOnboardingProgress(step, providerId)`.
    fn set_onboarding_progress(
        &mut self,
        step: SatisfiedStep,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String>;
    /// `appApi.setOnboardingOutcome(outcome, providerId)`.
    fn set_onboarding_outcome(
        &mut self,
        outcome: OnboardingOutcome,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String>;

    /// `providers:list`.
    fn onboarding_providers(&self) -> ProvidersState;
    /// Retry a failed `providers:list`.
    fn reload_providers(&mut self) {}
    /// `availableChatModel(provider, settings)`: the model a chat would use, if any.
    fn available_chat_model(&self, provider: &Provider) -> Option<String>;
    /// Remembers the confirmed model for new chats (`persistModelSelection`).
    fn persist_model_selection(&mut self, _provider_id: &str, _model: &str) {}
    /// `seedAgentSliderForModel` (onboarding-flow.tsx): first run builds the Agent Slider around
    /// the model just connected, writing only while none is saved; a failure is left for the
    /// composer to seed when its popover first opens.
    fn seed_agent_slider_for_model(&mut self, _provider_id: &str, _model: &str) {}
    /// The guided chooser the providers feature draws, when registered.
    fn provider_chooser(&self) -> Option<ChooserView<Self>>
    where
        Self: Sized,
    {
        None
    }

    /// `analytics:status`; `None` while loading or after a failed read.
    fn usage_data(&self) -> Option<UsageDataView>;
    /// `analytics:setEnabled`.
    fn set_usage_data_enabled(&mut self, enabled: bool) -> Result<(), String>;
    /// `analytics:markNoticeShown("ok")`.
    fn mark_usage_notice_shown(&mut self) -> Result<(), String>;
    /// `analytics:markNoticeShown(choice)` (`"ok"` or `"turn-off"`).
    fn mark_usage_notice_choice(&mut self, choice: &str) -> Result<(), String> {
        if choice == "turn-off" { self.set_usage_data_enabled(false) } else { self.mark_usage_notice_shown() }
    }

    /// Onboarding closed: the composer takes focus once shown.
    fn onboarding_closed(&mut self, _tx: &mut rune::Tx) {}
}
