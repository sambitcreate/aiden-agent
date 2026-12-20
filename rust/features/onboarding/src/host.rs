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
    /// Whether the Tour step shows the first-Bot card (`firstBotShown`).
    pub first_bot_shown: bool,
    /// Finish waits while the first Bot is being made (`creatingBot`).
    pub creating_bot: bool,
    /// State of the first-Bot card (`OnboardingBotsStep`).
    pub first_bot: crate::bots_step::FirstBotState,
    /// The first Bot onboarding made; its chat opens when onboarding finishes (`startedBotIdRef`).
    pub started_bot_id: Option<String>,
    /// How the first Bot may act; accepted only when Start using Aiden is pressed (`firstBotAccessRef`).
    pub first_bot_access: Option<crate::bots_step::FirstBotAccess>,
    /// Selected scope in the Google Gemini access dialog (`Some("transcription_only" | "models_and_transcription")`) when open.
    pub google_scope_dialog: Option<String>,
    /// "Manage individual models" is open in that dialog, and what its search field holds.
    pub google_models_open: bool,
    pub google_models_query: TextEdit,
    pub google_models_focused: bool,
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
            first_bot_shown: false,
            creating_bot: false,
            first_bot: crate::bots_step::FirstBotState::Idle,
            started_bot_id: None,
            first_bot_access: None,
            google_scope_dialog: None,
            google_models_open: false,
            google_models_query: TextEdit::new(""),
            google_models_focused: false,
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

    /// Opens the repair / auth flow for an existing provider that has no usable chat model yet
    /// (`"Finish connection: <label>"`).
    fn repair_connection(&mut self, _provider: &Provider, _tx: &mut rune::Tx) {}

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

    /// Host capabilities for filtering the feature gallery on the final onboarding step.
    /// `None` hides Bots, Bot computers, design mode and chats that start chats.
    fn feature_capabilities(&self) -> Option<crate::provider::FeatureCapabilities> {
        None
    }

    /// Onboarding closed: the composer takes focus once shown.
    fn onboarding_closed(&mut self, _tx: &mut rune::Tx) {}

    // ---- First Bot step (`OnboardingBotsStep`) ----

    /// `bots:list` check during onboarding load: returns `Ok(true)` only when no Bots exist yet.
    /// Never called when onboarding is already complete or when `feature_capabilities().bots` is false.
    fn bots_list_is_empty(&mut self) -> Result<bool, String> {
        Ok(false)
    }

    /// `bots:createFirst`: idempotently creates the first Bot ("Chief").
    fn create_first_bot(&mut self) -> Result<crate::bots_step::FirstBotSummary, String> {
        Err("Bots are unavailable.".to_owned())
    }

    /// `bots:getAccessNotice`: reads the current Full-access notice.
    fn first_bot_access_notice(&mut self) -> Result<crate::bots_step::FirstBotNotice, String> {
        Err("Bot access is unavailable.".to_owned())
    }

    /// `bots:acceptFirstBotAccess({ decision })`: accepts Full access on Start using Aiden while
    /// preserving any prior review-first decision.
    fn accept_first_bot_access_decision(
        &mut self,
        _decision: &str,
    ) -> Result<crate::bots_step::FirstBotNotice, String> {
        Err("Bot access is unavailable.".to_owned())
    }

    /// `bots:introduce(botId)`: triggers the first Bot's greeting after Full access is accepted.
    fn introduce_bot(&mut self, _bot_id: &str) -> Result<(), String> {
        Ok(())
    }

    /// Opens the first Bot's chat once onboarding finishes (`onOpenBotChat`).
    fn open_bot_chat(&mut self, _bot_id: &str) {}

    /// The saved `geminiUsageScope`. `"transcription_only"` with a Google key means Google has no
    /// chat access yet, so onboarding asks for it instead of confirming the connection.
    fn onboarding_gemini_usage_scope(&self) -> Option<String> {
        None
    }

    /// `ProviderModelVisibility` for Google, drawn in the access dialog once Models +
    /// transcription is chosen. The providers feature owns it, so the app lends it.
    fn google_model_visibility(&self) -> Option<ChooserView<Self>>
    where
        Self: Sized,
    {
        None
    }

    /// `settings:setGeminiUsageScope`: saves the user's explicit Gemini chat access choice.
    fn set_gemini_usage_scope(&mut self, _scope: &str) -> Result<(), String> {
        Ok(())
    }

    /// Onboarding left or reset its provider chooser route; `clear_method` returns to the top-level
    /// method picker (`setRoute(null)`).
    fn provider_route_reset(&mut self, _clear_method: bool) {}
}
