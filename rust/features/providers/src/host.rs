//! `ProvidersHost`: what Settings → Providers needs from the app, the requests it sends, the
//! replies the app delivers back, and the UI state it keeps in the host.
//!
//! Every network-touching action is an attempt: the page calls [`ProvidersHost::request`] once
//! per user action and the app answers later with [`crate::deliver`]. Nothing here runs from a
//! render (AGENTS.md: catalogs and checks are manual-only).

use aiden_json::Value;
use aiden_kernel::{AppEnv, AppFeedback};
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use aiden_ui::components::overlay::DialogState;
use aiden_ui::info_hint::InfoHintState;
use rune::TextEdit;
use std::collections::{BTreeMap, BTreeSet};

/// A request id the app echoes in its reply.
pub type RequestId = u64;

/// What the page asks the app to do.
#[derive(Debug, Clone, PartialEq)]
pub enum ProvidersRequest {
    /// `providers:validateOnboardingApiKey` (checks the key without a chat message; stores an
    /// accepted key encrypted).
    ValidateKey { provider_id: String, key: String },
    /// `providers:test`: discover a server's models.
    Discover { draft: Provider, api_key: Option<String> },
    /// `providers:save`.
    Save { provider: Provider, api_key: Option<String> },
    /// `providers:remove`.
    Remove { provider_id: String },
    /// `providers:updateCatalogs`: the manual models.dev and inventory refresh.
    UpdateCatalogs,
    /// Pi's native provider setup with an API key (`providers:auth:setApiKey`).
    SetBuiltinKey { provider_id: String, key: String },
    /// Pi's native provider setup by sign-in (`providers:auth:start`).
    StartBuiltinAuth { provider_id: String, method: String },
    /// Submit a manual redirect URL / code response during an interactive sign-in (`providers:auth:respond`).
    RespondBuiltinAuth { provider_id: String, value: String },
    /// Cancel an in-flight interactive sign-in (`providers:auth:cancel`).
    CancelBuiltinAuth { provider_id: String },
    /// Read an ACP harness's runtime status (`providers:harness:status`).
    HarnessStatus { provider_id: String },
    /// Manually install/update an ACP harness runtime (`providers:harness:install`).
    HarnessInstall { provider_id: String },
    /// Cancel an in-flight ACP harness install (`providers:harness:cancel`).
    HarnessCancelInstall { provider_id: String },
    /// Remove an installed ACP harness runtime (`providers:harness:remove`).
    HarnessRemove { provider_id: String },
    /// Which models the pickers offer (`settings:setModelVisibility`,
    /// `settings:hideAllProviderModels`, `settings:showAllProviderModels`).
    SetVisibility { provider_id: String, change: crate::model_visibility::VisibilityChange },
    /// Turns a chosen icon file into display artwork (`providers:normalizeArtwork`).
    NormalizeArtwork { name: String, bytes: Vec<u8> },
    /// `titleProviders:status`, or `titleProviders:refresh` when `force`d: whether this Mac can
    /// write chat titles. Local only.
    FoundationModelsStatus { force: bool },
    /// `providers:auth:status` for ChatGPT / Codex. Reads this device only.
    CodexStatus,
    /// `providers:logout` for ChatGPT / Codex.
    CodexLogout,
}

/// What the models.dev side of a catalog update did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatalogUpdate {
    /// Every inventory source refreshed.
    pub inventory_ok: bool,
    /// models.dev refreshed.
    pub models_dev_ok: bool,
}

/// `providers:test`'s answer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Discovery {
    pub models: Vec<String>,
    pub model_metadata: BTreeMap<String, ProviderModelMetadata>,
    pub recommended_model: Option<String>,
}

/// The app's answer to a request.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant, reason = "a reply is delivered once and dropped, never stored in bulk")]
pub enum ProvidersReply {
    /// The validated (or set-up) provider.
    Provider(Result<Provider, String>),
    /// `providers:validateOnboardingApiKey`'s full answer: the key was accepted and stored, and
    /// `catalog_warning` (`catalogWarning`) says the follow-up refresh of that provider's catalog
    /// failed. The key dialog treats it as [`ProvidersReply::Provider`]`(Ok)` and then shows the
    /// warning. Wave 2: the desktop's `ValidateKey` arm answers with this whenever the TS handler
    /// would return a `catalogWarning`.
    KeyStored {
        provider: Provider,
        catalog_warning: Option<String>,
    },
    Discovered(Result<Discovery, String>),
    Removed(Result<(), String>),
    Catalogs(Result<CatalogUpdate, String>),
    /// Answer to `HarnessStatus`, `HarnessInstall`, or `HarnessRemove`.
    HarnessStatus(Result<aiden_acp::shared::AcpHarnessStatus, String>),
    /// Answer to `HarnessCancelInstall`.
    HarnessCancelled,
    /// Answer to `SetVisibility`.
    Visibility(Result<(), String>),
    /// Answer to `NormalizeArtwork`.
    Artwork(Result<Value, String>),
    /// Answer to `RespondBuiltinAuth` or `CancelBuiltinAuth`.
    AuthAcknowledged,
    /// Answer to `FoundationModelsStatus`; `None` where there is no such connection.
    FoundationModels(Result<Option<FoundationModelsConnectionStatus>, String>),
    /// Answer to `CodexStatus`.
    CodexStatus(Result<crate::codex::CodexStatus, String>),
    /// Answer to `CodexLogout`.
    CodexLogout(Result<(), String>),
}

/// `FoundationModelsConnectionState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoundationModelsState {
    Ready,
    ModelPreparing,
    AppleIntelligenceDisabled,
    DeviceNotEligible,
    UnsupportedOs,
    HelperUnavailable,
    Unavailable,
    Error,
}

impl FoundationModelsState {
    /// The state for its wire name; an unknown name is an error.
    pub fn from_name(name: &str) -> Self {
        match name {
            "ready" => Self::Ready,
            "model_preparing" => Self::ModelPreparing,
            "apple_intelligence_disabled" => Self::AppleIntelligenceDisabled,
            "device_not_eligible" => Self::DeviceNotEligible,
            "unsupported_os" => Self::UnsupportedOs,
            "helper_unavailable" => Self::HelperUnavailable,
            "unavailable" => Self::Unavailable,
            _ => Self::Error,
        }
    }
}

/// `FoundationModelsConnectionStatus`, as the card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundationModelsConnectionStatus {
    pub state: FoundationModelsState,
    /// The sentence under the card's title.
    pub detail: String,
}

/// Live UI update pushed during an interactive sign-in (`providers:auth:event` / `providers:auth:prompt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuiltinAuthUiEvent {
    Progress { provider_id: String, message: String },
    AuthUrl { provider_id: String, url: String, instructions: String },
    Prompt { provider_id: String, prompt: BuiltinAuthPrompt },
    Info { provider_id: String, message: String },
}

impl BuiltinAuthUiEvent {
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

/// What a sign-in asks for (`ProviderAuthPrompt.type`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuiltinAuthQuestion {
    Text,
    Secret,
    /// The redirect address or code, when the browser cannot come back to Aiden by itself.
    ManualCode,
    Select(Vec<crate::codex::CodexChoice>),
}

/// `ProviderAuthPrompt`, as the setup asks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinAuthPrompt {
    pub question: BuiltinAuthQuestion,
    pub message: String,
    pub placeholder: Option<String>,
}

impl BuiltinAuthPrompt {
    /// Whether `answer` can be sent. A plain question may have an empty answer: GitHub Copilot's
    /// "blank for github.com".
    pub fn accepts(&self, answer: &str) -> bool {
        match self.question {
            BuiltinAuthQuestion::Text => true,
            BuiltinAuthQuestion::Secret | BuiltinAuthQuestion::ManualCode => !answer.is_empty(),
            BuiltinAuthQuestion::Select(_) => false,
        }
    }

    /// An empty field for the answer; only a secret is hidden while it is typed.
    pub fn answer_edit(&self) -> TextEdit {
        let edit = TextEdit::default();
        if self.question == BuiltinAuthQuestion::Secret { edit.secure() } else { edit }
    }
}

/// `useModelCatalogStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatalogStatus {
    /// `"device-cache"` or `"bundled"`.
    pub source: String,
    /// When the device cache was fetched, already formatted for the locale.
    pub fetched_at: Option<String>,
}

/// The connection chooser's method (`Method`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChooserMethod {
    OAuth,
    ApiKey,
    Local,
    Other,
}

/// `GuidedProviderChooser`'s state.
#[derive(Debug, Clone, Default)]
pub struct ChooserUi {
    pub method: Option<ChooserMethod>,
    pub advanced_open: bool,
}

/// A local runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runtime {
    LmStudio,
    Ollama,
}

impl Runtime {
    /// The runtime's name.
    pub fn label(self) -> &'static str {
        match self {
            Runtime::LmStudio => "LM Studio",
            Runtime::Ollama => "Ollama",
        }
    }

    /// The custom provider id it saves as.
    pub fn provider_id(self) -> &'static str {
        match self {
            Runtime::LmStudio => "custom:lmstudio",
            Runtime::Ollama => "custom:ollama",
        }
    }
}

/// The API-key dialog (`ProviderKeyDialog`) for OpenAI or Anthropic.
#[derive(Debug, Clone, Default)]
pub struct KeyDialogUi {
    pub provider_id: String,
    pub key: TextEdit,
    pub key_focused: bool,
    pub pending: Option<RequestId>,
    pub error: Option<String>,
    /// The key text `error` answered; editing the key clears the error (`setError("")`).
    pub error_key: Option<String>,
    pub dialog: DialogState,
}

/// `LocalProviderDialog`.
#[derive(Debug, Clone)]
pub struct LocalDialogUi {
    pub runtime: Runtime,
    pub draft: Option<Provider>,
    pub discover: Option<RequestId>,
    pub save: Option<RequestId>,
    pub error: Option<String>,
    pub advanced_open: bool,
    pub dialog: DialogState,
}

/// Pi's native setup for a built-in provider (`BuiltinProviderEditor`, API key and sign-in).
#[derive(Debug, Clone, Default)]
pub struct BuiltinSetupUi {
    pub provider: Provider,
    /// `"api_key"` or `"oauth"`.
    pub method: String,
    /// `method` of the editor: the only way to set up offered here, else every one is.
    pub chosen_method: Option<String>,
    pub started: bool,
    pub advanced_open: bool,
    pub key: TextEdit,
    pub key_focused: bool,
    pub pending: Option<RequestId>,
    pub error: Option<String>,
    /// Voice-only setup (`requireChatModel: false`): accept a saved key without a chat model.
    pub allow_no_chat_model: bool,
    /// Google only: the access to save once its key is saved (`onSaved={saveGeminiSetup}`).
    pub gemini_scope: Option<String>,
    /// Managed runtime UI state for ACP harness providers (e.g. Google Antigravity).
    pub harness: crate::harness_runtime::HarnessRuntimeUi,
    /// Live sign-in status message pushed during interactive OAuth (`message`).
    pub auth_status: Option<String>,
    /// The checked sign-in or verification page (`authLink`).
    pub auth_url: Option<String>,
    /// The question on screen (`prompt`).
    pub auth_prompt: Option<BuiltinAuthPrompt>,
    /// The answer being typed (`value`).
    pub auth_answer: TextEdit,
    pub auth_answer_focused: bool,
    pub dialog: DialogState,
}

/// The custom endpoint editor (`ProviderEditor`).
#[derive(Debug, Clone, Default)]
pub struct EditorUi {
    pub provider: Provider,
    pub name: TextEdit,
    pub base_url: TextEdit,
    pub api_key: TextEdit,
    pub use_key: bool,
    pub auth_open: bool,
    pub kind: String,
    pub kind_open: bool,
    pub deployment: String,
    pub deployment_open: bool,
    pub llama_cpp_classifier_enabled: bool,
    /// The open "About …" hint of Advanced.
    pub open_hint: aiden_ui::info_hint::OpenHint,
    pub default_model: Option<String>,
    pub default_model_open: bool,
    /// The chosen icon file is being turned into artwork.
    pub artwork: Option<RequestId>,
    pub advanced_open: bool,
    pub more_options_open: bool,
    pub manual_models: Vec<String>,
    pub add_model_id: TextEdit,
    pub add_model_focused: bool,
    pub expanded_models: BTreeSet<String>,
    pub open_effort_select: Option<String>,
    pub open_effort_levels: Option<String>,
    pub number_edits: BTreeMap<(String, &'static str), TextEdit>,
    pub focused_number: Option<(String, &'static str)>,
    pub focused: Option<&'static str>,
    pub models: Vec<String>,
    pub model_metadata: BTreeMap<String, ProviderModelMetadata>,
    /// The connection the editor's models were discovered (or opened) for; an edit makes it
    /// stale until the next successful discovery.
    pub discovered: Option<DiscoveredConnection>,
    /// `modelsStale`: a connection setting changed. Set once an edit is committed (the field loses
    /// focus, the Authentication choice changes, or Save is pressed), so reverting the text does
    /// not clear it; only the next discovery does.
    pub stale: bool,
    pub discover: Option<RequestId>,
    pub save: Option<RequestId>,
    pub notice: Option<(String, bool)>,
    pub dialog: DialogState,
    /// Where focus returns when the editor closes.
    pub return_focus: Option<String>,
    /// `requireReady`: when opened from onboarding, saving without discovered models is refused.
    pub require_ready: bool,
}

/// The connection a discovery ran against (`baseUrl`, `needsKey` and the typed key draft).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveredConnection {
    pub base_url: String,
    pub use_key: bool,
    /// The API-key draft as typed (`keyDraft`); any edit to it is a connection change.
    pub api_key: String,
}

/// The remove confirmation.
#[derive(Debug, Clone, Default)]
pub struct RemoveUi {
    pub provider: Provider,
    pub pending: Option<RequestId>,
    pub error: Option<String>,
    pub dialog: DialogState,
    /// Where focus returns when the confirmation closes (the row's Remove button).
    pub return_focus: Option<String>,
}

/// The page's state.
#[derive(Debug, Clone, Default)]
pub struct ProvidersUi {
    pub chooser_open: bool,
    pub chooser: ChooserUi,
    pub advanced_open: bool,
    pub hint: InfoHintState,
    pub catalog_hint: InfoHintState,
    pub title_hint: InfoHintState,
    pub title_select_open: bool,
    /// `useFoundationModelsConnection().data`: the last answer, `None` before the first one.
    pub foundation_models: Option<FoundationModelsConnectionStatus>,
    /// The refresh the person started (`refreshingFoundationModels`).
    pub foundation_models_refresh: Option<RequestId>,
    pub foundation_models_hint: InfoHintState,
    /// The ChatGPT / Codex card and its sign-in.
    pub codex: crate::codex::CodexCardUi,
    pub catalog_pending: Option<RequestId>,
    pub catalog_outcome: Option<String>,
    pub key_dialog: Option<KeyDialogUi>,
    pub local_dialog: Option<LocalDialogUi>,
    pub builtin: Option<BuiltinSetupUi>,
    /// Inline Antigravity runtime status inside onboarding Step 2 (when `builtin` modal is closed).
    pub onboarding_harness: Option<(String, crate::harness_runtime::HarnessRuntimeUi)>,
    pub gemini_access: Option<crate::gemini_access::GeminiAccessUi>,
    pub editor: Option<EditorUi>,
    pub remove: Option<RemoveUi>,
    pub visibility: crate::model_visibility::VisibilityUi,
    /// One-shot return-focus target for every provider dialog
    /// (`ProviderEditorFocusTarget` in `provider-editor-focus.ts`): the latest opener wins, a
    /// detached one is never focused, and closing consumes it once.
    pub editor_focus: aiden_ui::components::overlay::ProviderEditorFocusTarget<String>,
}

impl ProvidersUi {
    /// Captures `opener` as the dialog's return target and consumes it for the dialog opening
    /// now; `None` clears a stale capture, as `capture(null)` does.
    pub fn take_editor_focus(&mut self, opener: Option<&str>) -> Option<String> {
        self.editor_focus.capture(opener.map(|key| (key.to_owned(), true)));
        self.editor_focus.take()
    }
}

/// The providers query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ProvidersLoad<'a> {
    Loading,
    Failed,
    Ready(&'a [Provider]),
}

/// What Settings → Providers needs.
pub trait ProvidersHost: AppEnv + AppFeedback {
    fn providers_ui(&self) -> &ProvidersUi;
    fn providers_ui_mut(&mut self) -> &mut ProvidersUi;
    /// `useProviders` (unported providers already filtered out, D10).
    fn provider_list(&self) -> ProvidersLoad<'_>;
    /// `providers.refetch()`.
    fn refetch_providers(&mut self);
    /// `settings.hiddenModelsByProvider`.
    fn hidden_models(&self) -> Option<&Value> {
        None
    }
    /// `settings.geminiUsageScope`.
    fn gemini_usage_scope(&self) -> Option<&str> {
        None
    }
    /// `settings:setGeminiUsageScope`: what Google's key may be used for; Voice keeps its provider.
    fn save_gemini_usage_scope(&mut self, _scope: &str) -> Result<(), String> {
        Err("Gemini access is unavailable.".to_owned())
    }
    /// `useModelCatalogStatus`.
    fn catalog_status(&self) -> CatalogStatus;
    /// Sends a request; the app answers with [`crate::deliver`].
    fn request(&mut self, request: ProvidersRequest) -> RequestId;
    /// `providers:setConnectorKeySharing`: whether custom connectors may use this provider's saved
    /// API key. Answers the state main recorded.
    fn set_connector_key_sharing(&mut self, _provider_id: &str, _allowed: bool) -> Result<bool, String> {
        Err("Provider key sharing is unavailable.".to_owned())
    }
    /// The viewport, for dialog sizing.
    fn viewport(&self) -> (f32, f32) {
        (1280.0, 900.0)
    }
    /// `capabilities.appleFoundationModels`: whether on-device Apple Foundation Models titles are
    /// supported on this host.
    fn apple_foundation_models_supported(&self) -> bool {
        false
    }
    /// `settings.chatTitleProviderId`: `"automatic"`, `"apple-foundation-models"`, or
    /// `"chat-model"`. `None` omits the chat-title row (used by v0.1 golden fixtures).
    fn chat_title_provider_id(&self) -> Option<&str> {
        None
    }
    /// Persist a new `settings.chatTitleProviderId`.
    fn set_chat_title_provider_id(&mut self, _value: &str) {}
    /// The banner over Advanced while a title provider choice did not save.
    fn title_provider_save_banner(&self) -> Option<rune::El> {
        None
    }
    /// Asks for an icon file; the app answers with [`crate::dialogs::artwork_chosen`].
    fn choose_provider_artwork(&mut self, _tx: &mut rune::Tx) {}
    /// A custom provider's artwork as pixels, when it can be drawn.
    fn provider_artwork(&self, _artwork: &Value) -> Option<rune::Pixels> {
        None
    }
    /// Open an external URL in the system browser (only on explicit user click).
    fn open_external(&mut self, _url: &str) -> Result<(), String> {
        Ok(())
    }
    /// The connection chooser left its active provider route (e.g. Back to methods).
    fn codex_surface_left(&mut self) {}
}
