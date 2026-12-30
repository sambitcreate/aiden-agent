//! `OnboardingHost`: what the onboarding overlay needs from the app, and the UI state it keeps
//! there. Every call answers at once (the in-process services); a failure is its message.

use std::collections::{BTreeMap, BTreeSet};

use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingSnapshot, SatisfiedStep};
use aiden_theme::{AppearanceConfig, AppearanceMode, PresetId};
use rune::{El, TextEdit};

use crate::Look;
use crate::gallery::FeatureGroupId;
use crate::provider::OnboardingProviderChoice;

/// Minimal workspace fields Step 3 reads to show the picked project folder and inherit starter
/// workspace approvals (`Workspace` in `onboarding-flow.tsx`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingWorkspaceSummary {
    pub id: String,
    pub name: String,
    pub folder_path: Option<String>,
    pub permission: String,
    pub approval_mode: Option<String>,
}

/// Starter workspace approval choice on Step 3 (`StarterWorkspaceSafetyChoice`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StarterWorkspaceSafetyChoice {
    #[default]
    Auto,
    Ask,
    Never,
    ChatOnly,
}

impl StarterWorkspaceSafetyChoice {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ask => "ask",
            Self::Never => "never",
            Self::ChatOnly => "chat-only",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "ask" => Some(Self::Ask),
            "never" => Some(Self::Never),
            "chat-only" => Some(Self::ChatOnly),
            _ => None,
        }
    }
}

/// Workspace approval fields written when onboarding finishes (`starterWorkspaceApprovalPatch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StarterWorkspaceApprovalPatch {
    pub approval_mode: Option<&'static str>,
    pub permission: &'static str,
}

/// Discovery answer returned for an inline LM Studio, Ollama, or Tailscale server check.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OnboardingEndpointDiscovery {
    pub models: Vec<String>,
    pub model_metadata: BTreeMap<String, ProviderModelMetadata>,
    pub recommended_model: Option<String>,
}

/// Live UI update pushed during an inline built-in OAuth sign-in (`providers:auth:event`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineAuthEvent {
    Progress { provider_id: String, message: String },
    AuthUrl { provider_id: String, url: String, instructions: String },
    Prompt { provider_id: String, question: InlineAuthQuestion, message: String, placeholder: Option<String> },
    Info { provider_id: String, message: String },
}

impl InlineAuthEvent {
    /// The provider being signed in to.
    pub fn provider_id(&self) -> &str {
        match self {
            Self::Progress { provider_id, .. }
            | Self::AuthUrl { provider_id, .. }
            | Self::Prompt { provider_id, .. }
            | Self::Info { provider_id, .. } => provider_id,
        }
    }
}

/// One choice of a sign-in's question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineAuthOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
}

/// What a provider asks for inside its card (`ProviderAuthPrompt.type`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum InlineAuthQuestion {
    /// An API key or other secret.
    #[default]
    Secret,
    Text,
    /// The redirect address or code, when the browser cannot come back to Aiden by itself.
    ManualCode,
    Select(Vec<InlineAuthOption>),
}

/// Verified hosted API key kept inline on Step 2 (`validatedHosted`).
/// Stores only a non-reversible fingerprint of the validated key (never the secret itself) so
/// editing the input invalidates the banner without relying on Rune's `on_edit` accessor.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedHostedKey {
    pub choice: OnboardingProviderChoice,
    pub provider: Provider,
    pub key_fingerprint: u64,
}

/// Reachable local/Tailscale server summary shown inline on Step 2 (`localServerModels`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalServerModels {
    pub choice: OnboardingProviderChoice,
    pub count: usize,
    pub base_url: String,
}

/// See [`InlineBuiltinAuth::types_key`].
pub(crate) fn types_key(provider_id: &str, method_type: &str) -> bool {
    method_type == "api_key" && !aiden_provider_prefs::helpers::asks_more_than_a_key(provider_id)
}

/// Active inline authentication session inside an expanded built-in provider card
/// (`InlineBuiltinAuthBody`).
#[derive(Debug, Clone)]
pub struct InlineBuiltinAuth {
    pub provider_id: String,
    pub method_type: String,
    pub method_label: String,
    pub input: TextEdit,
    pub input_focused: bool,
    pub question: InlineAuthQuestion,
    pub prompt_message: Option<String>,
    pub prompt_placeholder: Option<String>,
    pub progress_message: Option<String>,
    pub auth_url: Option<String>,
    pub starting: bool,
    pub responding: bool,
}

impl InlineBuiltinAuth {
    /// Whether the key is typed right here. Every other way in asks its own questions, also the key of a
    /// provider that needs more than a key, such as Cloudflare's account id.
    pub fn types_key(&self) -> bool {
        types_key(&self.provider_id, &self.method_type)
    }

    /// Whether what is typed can be sent. A plain question may have an empty answer: GitHub
    /// Copilot's "blank for github.com".
    pub fn can_submit(&self) -> bool {
        !self.responding
            && self.prompt_message.is_some()
            && match self.question {
                InlineAuthQuestion::Text => true,
                InlineAuthQuestion::Secret | InlineAuthQuestion::ManualCode => !self.input.text.trim().is_empty(),
                InlineAuthQuestion::Select(_) => false,
            }
    }
}

impl Default for InlineBuiltinAuth {
    fn default() -> Self {
        Self {
            provider_id: String::new(),
            method_type: String::new(),
            method_label: String::new(),
            input: TextEdit::default().secure(),
            input_focused: false,
            question: InlineAuthQuestion::Secret,
            prompt_message: None,
            prompt_placeholder: None,
            progress_message: None,
            auth_url: None,
            starting: false,
            responding: false,
        }
    }
}

/// Tracks the in-flight async Step 2 request by exact host request id so late or out-of-order
/// replies from an earlier check or sign-in attempt are strictly ignored.
#[derive(Debug, Clone, PartialEq)]
pub enum PendingOnboardingRequest {
    ValidateHostedKey {
        request_id: u64,
        choice: OnboardingProviderChoice,
        key_fingerprint: u64,
        advance_on_success: bool,
    },
    CheckEndpoint {
        request_id: u64,
        choice: OnboardingProviderChoice,
        base_url: String,
    },
    ConnectEndpoint {
        request_id: u64,
        choice: OnboardingProviderChoice,
        draft: Box<Provider>,
    },
    SaveEndpoint {
        request_id: u64,
        choice: OnboardingProviderChoice,
    },
    BuiltinKey {
        request_id: u64,
        provider_id: String,
    },
    BuiltinOAuth {
        request_id: u64,
        provider_id: String,
    },
}

/// What Step 3 says new Bots start with (`BotAccessDisclosure` in `onboarding-flow.tsx`, B-43):
/// Full access, the review-first choice made earlier, or (when the notice couldn't be read) no
/// claim at all — failing closed so finishing accepts nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotAccessDisclosure {
    Full,
    ReviewFirst,
    Unknown,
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
    pub saving: bool,
    pub provider_skipped: bool,
    pub provider_error: Option<String>,
    /// Fingerprint of Step 2 input fields when `provider_error` was set, so editing a key or
    /// server address immediately clears a stale error without side effects in Rune's `on_edit`.
    pub provider_error_fingerprint: Option<u64>,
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
    /// Whether Step 1 displayed the usage-data switch turned on (`usageShownEnabled`).
    pub usage_shown_enabled: bool,
    /// The one-time usage-data notice was answered or closed in this session.
    pub notice_answered: bool,
    /// Whether the Tour step shows the first-Bot card (`firstBotShown`, retired in `#1047`; kept
    /// off on load and only rendered if explicitly opted into by legacy tests).
    pub first_bot_shown: bool,
    /// Finish waits while the first Bot is being made (`creatingBot`).
    pub creating_bot: bool,
    /// State of the first-Bot card (`OnboardingBotsStep`).
    pub first_bot: crate::bots_step::FirstBotState,
    /// The first Bot onboarding made; its chat opens when onboarding finishes (`startedBotIdRef`).
    pub started_bot_id: Option<String>,
    /// How the first Bot may act; accepted only when Start using Aiden is pressed (`firstBotAccessRef`).
    pub first_bot_access: Option<crate::bots_step::FirstBotAccess>,
    /// Optional project folder picked on Step 3 (`pickedWorkspace`).
    pub picked_workspace: Option<OnboardingWorkspaceSummary>,
    /// Whether the folder picker dialog is currently open on Step 3 (`pickingFolder`).
    pub picking_folder: bool,
    /// Starter workspace approval choice on Step 3 (`safetyChoice`).
    pub safety_choice: StarterWorkspaceSafetyChoice,
    /// Whether the user explicitly clicked a starter safety radio option (`safetyTouched`).
    pub safety_touched: bool,
    /// B-43 fail-closed Bot access disclosure read when Step 3 opens (`botAccessDisclosure`).
    pub bot_access_disclosure: Option<BotAccessDisclosure>,
    /// Selected scope in the Google Gemini access dialog (`Some("transcription_only" | "models_and_transcription")`) when open.
    pub google_scope_dialog: Option<String>,
    /// "Manage individual models" is open in that dialog, and what its search field holds.
    pub google_models_open: bool,
    pub google_models_query: TextEdit,
    pub google_models_focused: bool,
    /// Step 2 (`#1047`): expanded "More providers & custom endpoints" disclosure and search filter.
    pub more_providers_open: bool,
    pub provider_search: TextEdit,
    pub provider_search_focused: bool,
    /// Step 2 (`#1047`): active inline provider card selection.
    pub provider_choice: Option<OnboardingProviderChoice>,
    /// Step 2 (`#1047`): active built-in provider card selection (Google, OpenRouter, Antigravity, More…).
    pub builtin_choice_id: Option<String>,
    /// Step 2 (`#1047`): inline hosted API key input (`Anthropic` / `OpenAI`).
    pub api_key: TextEdit,
    pub api_key_focused: bool,
    /// Step 2 (`#1047`): inline server URL input (`LM Studio` / `Ollama` / `Tailscale`).
    pub base_url: TextEdit,
    pub base_url_focused: bool,
    /// Step 2 (`#1047`): in-flight validation/discovery triggered by Continue or Validate key.
    pub discovering: bool,
    /// Step 2 (`#1047`): in-flight "Check server" probe.
    pub checking_server: bool,
    /// Step 2 (`#1047`): verified hosted API key for the current choice.
    pub validated_hosted: Option<ValidatedHostedKey>,
    /// Step 2 (`#1047`): verified reachable model count for the current local/Tailscale choice.
    pub local_server_models: Option<LocalServerModels>,
    /// Step 2 (`#1047`): custom provider saved from the Configure Custom Provider dialog.
    pub saved_custom_provider: Option<Provider>,
    /// Step 2 (`#1047`): active inline auth session inside a built-in provider card.
    pub inline_auth: Option<InlineBuiltinAuth>,
    /// Step 2 (`#1047`): active async provider request guard.
    pub pending_request: Option<PendingOnboardingRequest>,
    /// Host request ids dispatched by Step 2 inline flows so late replies are never misrouted.
    pub onboarding_request_ids: BTreeSet<u64>,
    /// Post-onboarding `Get started` strip dismissal (`ONBOARDING_GET_STARTED_DISMISSED_KEY`).
    pub get_started_dismissed: bool,
    /// Post-onboarding `CapabilityStudioDialog` open state and filter controls.
    pub get_started_capabilities_open: bool,
    pub get_started_query: TextEdit,
    pub get_started_query_focused: bool,
    pub get_started_group: Option<FeatureGroupId>,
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
            saving: false,
            provider_skipped: false,
            provider_error: None,
            provider_error_fingerprint: None,
            ready_provider_id: None,
            snapshot_provider_id: None,
            attempt: 0,
            features_open: false,
            privacy_open: false,
            usage_sheet_open: false,
            usage_shown_enabled: false,
            notice_answered: false,
            first_bot_shown: false,
            creating_bot: false,
            first_bot: crate::bots_step::FirstBotState::Idle,
            started_bot_id: None,
            first_bot_access: None,
            picked_workspace: None,
            picking_folder: false,
            safety_choice: StarterWorkspaceSafetyChoice::Auto,
            safety_touched: false,
            bot_access_disclosure: None,
            google_scope_dialog: None,
            google_models_open: false,
            google_models_query: TextEdit::new(""),
            google_models_focused: false,
            more_providers_open: false,
            provider_search: TextEdit::new(""),
            provider_search_focused: false,
            provider_choice: None,
            builtin_choice_id: None,
            api_key: TextEdit::default().secure(),
            api_key_focused: false,
            base_url: TextEdit::new(""),
            base_url_focused: false,
            discovering: false,
            checking_server: false,
            validated_hosted: None,
            local_server_models: None,
            saved_custom_provider: None,
            inline_auth: None,
            pending_request: None,
            onboarding_request_ids: BTreeSet::new(),
            get_started_dismissed: false,
            get_started_capabilities_open: false,
            get_started_query: TextEdit::new(""),
            get_started_query_focused: false,
            get_started_group: None,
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
    /// The window size (the panel is `min(740, w−40)` on Step 2, `min(540, w−40)` on Steps 1 & 3).
    fn viewport(&self) -> (f32, f32) {
        (1280.0, 800.0)
    }
    /// Where content may start in the window's top band (TS `leadingClusterOffset`): past the
    /// traffic lights with macOS chrome (`90.0`), else `12.0`.
    fn leading_cluster_offset(&self) -> f32 {
        12.0
    }
    /// Trailing inset reserved for Aiden-drawn window controls (Linux Aiden chrome: `120.0`, else `0.0`).
    fn window_controls_inset(&self) -> f32 {
        0.0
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

    /// Retry loading onboarding state after a load error (`Try again`).
    fn reload_onboarding(&mut self) {}

    /// `providers:list`.
    fn onboarding_providers(&self) -> ProvidersState;
    /// Retry a failed `providers:list`.
    fn reload_providers(&mut self) {}
    /// Marks the ChatGPT / Codex card chosen on Step 2 so its status refreshes.
    fn select_onboarding_chatgpt(&mut self) {}
    /// Starts `providers:validateOnboardingApiKey` for an inline Anthropic or OpenAI API key.
    fn validate_onboarding_api_key(&mut self, _provider_id: &str, _key: &str) -> u64 {
        0
    }
    /// Starts `providers:test` to discover models from LM Studio, Ollama, or Tailscale.
    fn check_onboarding_endpoint(&mut self, _draft: Provider) -> u64 {
        0
    }
    /// Starts `providers:save` for a discovered LM Studio, Ollama, or Tailscale provider.
    fn save_onboarding_endpoint(&mut self, _provider: Provider) -> u64 {
        0
    }
    /// Starts `providers:auth:setApiKey` for an inline built-in provider API key.
    fn set_onboarding_builtin_key(&mut self, _provider_id: &str, _key: &str) -> u64 {
        0
    }
    /// Starts `providers:auth:start` for an inline built-in provider OAuth sign-in.
    fn start_onboarding_builtin_oauth(&mut self, _provider_id: &str, _method_type: &str, _tx: &mut rune::Tx) -> u64 {
        0
    }
    /// Reads local runtime status for an agent-backed provider card (e.g. Google Antigravity).
    /// Never downloads anything; downloads only happen when the person presses Install.
    fn request_onboarding_harness_status(&mut self, _provider_id: &str) {}
    /// Renders the inline managed-runtime section (`HarnessRuntimeSection`) inside an agent-backed
    /// provider card on Step 2.
    fn onboarding_harness_runtime_section(&self, _provider_id: &str, _label: &str, _look: &Look) -> Option<El> {
        None
    }
    /// Whether the managed runtime for an agent-backed provider is installed and ready for sign-in.
    fn onboarding_harness_ready(&self, _provider_id: &str) -> bool {
        true
    }
    /// Explanation shown below the disabled Sign in button when the managed runtime is not ready.
    fn onboarding_harness_sign_in_hint(&self, _provider_id: &str) -> Option<String> {
        None
    }
    /// Submits a manual code/redirect URL for an active inline built-in OAuth sign-in.
    fn respond_onboarding_builtin_auth(&mut self, _provider_id: &str, _value: &str) {}
    /// Cancels an active inline built-in OAuth sign-in.
    fn cancel_onboarding_builtin_auth(&mut self, _provider_id: &str) {}
    /// Opens the Custom Provider editor dialog (`Other Custom Provider`).
    fn open_onboarding_custom_provider(&mut self, _existing: Option<Provider>, _tx: &mut rune::Tx) {}
    /// Opens an external sign-in URL in the system browser.
    fn open_external_url(&mut self, _url: &str) -> Result<(), String> {
        Ok(())
    }
    /// Optional inline ChatGPT / Codex sign-in card rendered inside the Step 2 Sign-in section.
    fn onboarding_codex_card(&self) -> Option<ChooserView<Self>>
    where
        Self: Sized,
    {
        None
    }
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

    // ---- Step 1 theme picker (`Identity & Theme`) ----

    /// Current appearance config for Step 1's mode and theme preset pickers.
    fn onboarding_appearance(&self) -> AppearanceConfig {
        AppearanceConfig::default()
    }

    /// Selects the appearance mode (`System` / `Light` / `Dark`) on Step 1.
    fn set_onboarding_appearance_mode(&mut self, _mode: AppearanceMode) {}

    /// Selects a theme preset on Step 1.
    fn set_onboarding_appearance_preset(&mut self, _preset: PresetId) {}

    // ---- Step 3 project folder & starter workspace approvals (`Project & Safety`) ----

    /// Active workspace before onboarding finishes, used to inherit starter safety settings.
    fn active_onboarding_workspace(&self) -> Option<OnboardingWorkspaceSummary> {
        None
    }

    /// Opens the OS folder picker to choose a starter project folder on Step 3.
    fn pick_onboarding_folder(&mut self, _tx: &mut rune::Tx) {}

    /// Applies the starter workspace approval patch (`workspaces:update`) when Step 3 finishes.
    fn apply_starter_workspace_approvals(
        &mut self,
        _workspace_id: &str,
        _permission: &str,
        _approval_mode: Option<&str>,
    ) -> Result<(), String> {
        Ok(())
    }

    /// Opens a fresh chat inside the picked project folder once Step 3 finishes.
    fn open_new_chat_in_workspace(&mut self, _workspace_id: &str) {}

    // ---- Post-onboarding `Get started` strip ----

    /// Opens a folder as a workspace from the `Get started` strip.
    fn open_folder_from_get_started(&mut self, _tx: &mut rune::Tx) {}

    /// Opens the Bot templates dialog from the `Get started` strip (`Try a Bot`).
    fn open_bot_templates_from_get_started(&mut self, _tx: &mut rune::Tx) {}

    /// Dismisses the `Get started` strip and persists the dismissal.
    fn dismiss_get_started(&mut self) {
        self.onboarding_ui_mut().get_started_dismissed = true;
    }
}
