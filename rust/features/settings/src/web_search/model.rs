//! View models, pure helpers, and local UI state for Settings → Web Search
//! (`web-search-settings.tsx`, `web-search-key-pool.tsx`, `web-page-settings.tsx`).

use aiden_ui::components::text::BadgeColor;
use aiden_web::extract_keys::WEB_EXTRACT_POOL_ID;
use aiden_web::search::key_pool::{CooldownReason, KeyPoolStrategy, RendererEntry, RendererState, format_cooldown};
use aiden_web::search::registry::{
    Capability, ConfigurationStatus, CostClass, CredentialKind, CredentialMode, ReleaseState, RouteEntry, Selection,
    WebSearchSettings,
};
use rune::TextEdit;

/// Default fallback categories when switching back to Automatic (`DEFAULT_FALLBACK_ON`).
pub const DEFAULT_FALLBACK_ON: [&str; 5] = ["transient", "quota", "network", "invalid-response", "unsupported"];

/// OpenAI saved-account consent copy (`OPENAI_EXISTING_AUTH_CONSENT_COPY`).
pub const OPENAI_EXISTING_AUTH_CONSENT_COPY: &str = "Allow Web Search to use the saved OpenAI API key. Searches use your OpenAI API quota and billing; the key stays encrypted on this device and is never copied into Web Search settings.";

/// Redacted provider metadata projected to Settings (`WebSearchProviderRendererMetadata`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchProviderView {
    pub id: String,
    pub label: String,
    pub description: String,
    pub credential_kind: CredentialKind,
    pub cost_class: CostClass,
    pub capabilities: Vec<Capability>,
    pub privacy_url: String,
    pub terms_url: String,
    pub adapter_version: u32,
    pub release_state: ReleaseState,
    pub explicit_only: bool,
    pub automatic_by_default: bool,
    pub configuration_status: ConfigurationStatus,
    pub ready: bool,
    pub configured_credential_modes: Vec<CredentialMode>,
}

/// One route entry's readiness (`WebSearchRendererSnapshot["routeReadiness"][number]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchRouteReadinessView {
    pub provider_id: String,
    pub ready: bool,
    pub configuration_status: ConfigurationStatus,
}

/// One selectable model for existing-provider auth (`existingAuth.options[].models[]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchExistingAuthModelView {
    pub id: String,
    pub label: String,
}

/// One existing-provider auth option (`existingAuth.options[]`). Never carries keys or fingerprints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchExistingAuthOptionView {
    pub source_provider_id: String,
    pub label: String,
    pub available: bool,
    pub models: Vec<WebSearchExistingAuthModelView>,
}

/// Redacted existing-provider auth status (`existingAuth.status`). Never carries tokens or keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchExistingAuthStatusView {
    pub target_provider_id: String,
    /// `"not-consented"`, `"ready"`, `"revoked"`, `"stale"`, etc.
    pub state: String,
    pub configured: bool,
    pub source_provider_id: Option<String>,
    pub model_id: Option<String>,
}

impl Default for WebSearchExistingAuthStatusView {
    fn default() -> Self {
        Self {
            target_provider_id: "openai".to_owned(),
            state: "not-consented".to_owned(),
            configured: false,
            source_provider_id: None,
            model_id: None,
        }
    }
}

/// Redacted existing-provider auth projection (`WebSearchRendererSnapshot["existingAuth"]`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebSearchExistingAuthView {
    pub options: Vec<WebSearchExistingAuthOptionView>,
    pub status: WebSearchExistingAuthStatusView,
}

/// Redacted Web Search settings snapshot (`WebSearchRendererSnapshot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchSnapshot {
    pub settings: WebSearchSettings,
    pub providers: Vec<WebSearchProviderView>,
    pub selection: Selection,
    pub route: Vec<RouteEntry>,
    pub route_readiness: Vec<WebSearchRouteReadinessView>,
    pub existing_auth: WebSearchExistingAuthView,
}

impl WebSearchSnapshot {
    pub fn route_entry_for(&self, provider_id: &str) -> Option<&RouteEntry> {
        self.route.iter().find(|entry| entry.provider_id == provider_id)
    }

    pub fn shipped_providers(&self) -> impl Iterator<Item = &WebSearchProviderView> {
        self.providers.iter().filter(|provider| provider.release_state == ReleaseState::Shipped)
    }
}

/// `WebExtractModelDefinition`: the extraction model metadata (`WEB_EXTRACT_MODELS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebExtractModelDefinition {
    pub id: &'static str,
    pub label: &'static str,
    pub vendor: &'static str,
    pub credential_id: &'static str,
    pub account_id_label: &'static str,
    pub key_help_url: &'static str,
}

/// The single shipped extraction model (`WEB_EXTRACT_MODELS["cloudflare-clairic"]`).
pub const CLOUDFLARE_CLAIRIC_MODEL: WebExtractModelDefinition = WebExtractModelDefinition {
    id: "cloudflare-clairic",
    label: "Cloudflare Workers AI · Clairic",
    vendor: "Cloudflare",
    credential_id: WEB_EXTRACT_POOL_ID,
    account_id_label: "Cloudflare account ID",
    key_help_url: "https://developers.cloudflare.com/workers-ai/get-started/rest-api/",
};

/// `normalizeWebExtractAccountId`: 32 lowercase hex characters.
pub fn normalize_web_extract_account_id(value: &str) -> Option<String> {
    let trimmed = value.trim().to_ascii_lowercase();
    if trimmed.len() == 32 && trimmed.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Some(trimmed)
    } else {
        None
    }
}

/// `WebFetchSettingsV1.extract`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebFetchExtractSettingsDoc {
    pub enabled: bool,
    pub model: String,
    pub account_id: Option<String>,
}

impl Default for WebFetchExtractSettingsDoc {
    fn default() -> Self {
        Self { enabled: false, model: CLOUDFLARE_CLAIRIC_MODEL.id.to_owned(), account_id: None }
    }
}

/// `WebFetchSettingsV1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebFetchSettingsDoc {
    pub enabled: bool,
    pub extract: WebFetchExtractSettingsDoc,
}

impl Default for WebFetchSettingsDoc {
    fn default() -> Self {
        Self { enabled: true, extract: WebFetchExtractSettingsDoc::default() }
    }
}

/// `WebFetchRendererSnapshot["extract"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebFetchExtractState {
    pub has_account_id: bool,
    pub key_count: usize,
    pub ready: bool,
    pub active: bool,
}

/// `WebFetchRendererSnapshot`. Never holds a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebFetchSnapshot {
    pub settings: WebFetchSettingsDoc,
    pub web_search_enabled: bool,
    pub extract: WebFetchExtractState,
}

impl WebFetchSnapshot {
    /// `webFetchRendererSnapshot`.
    pub fn from_settings(settings: WebFetchSettingsDoc, web_search_enabled: bool, key_count: usize) -> Self {
        let has_account_id = settings.extract.account_id.is_some();
        let ready = has_account_id && key_count > 0;
        let active = settings.extract.enabled && ready;
        Self {
            settings,
            web_search_enabled,
            extract: WebFetchExtractState { has_account_id, key_count, ready, active },
        }
    }
}

/// `webExtractStatus`: badge label + color for the extract row.
pub fn web_extract_status(snapshot: &WebFetchSnapshot) -> (&'static str, BadgeColor) {
    if snapshot.extract.active {
        ("On", BadgeColor::Green)
    } else if !snapshot.extract.ready {
        ("Needs setup", BadgeColor::Warning)
    } else {
        ("Off", BadgeColor::Gray)
    }
}

/// `webSearchKeyPoolEntryStatus`: status badge label + color for one pooled key.
pub fn web_search_key_pool_entry_status(entry: &RendererEntry, now: i64) -> (String, BadgeColor) {
    let Some(cooldown) = entry.cooldown else {
        return ("Active".to_owned(), BadgeColor::Green);
    };
    if cooldown.until <= now {
        return ("Active".to_owned(), BadgeColor::Green);
    }
    let remaining = format_cooldown(cooldown.until, now);
    match cooldown.reason {
        CooldownReason::Auth => (format!("Rejected · retry in {remaining}"), BadgeColor::Red),
        CooldownReason::Quota => (format!("Rate limited · retry in {remaining}"), BadgeColor::Warning),
    }
}

/// `WebSearchFilter`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WebSearchFilter {
    #[default]
    All,
    Free,
    Connected,
    ApiKey,
    ExistingAccount,
    SelfHosted,
}

impl WebSearchFilter {
    pub const ALL: [Self; 6] =
        [Self::All, Self::Free, Self::Connected, Self::ApiKey, Self::ExistingAccount, Self::SelfHosted];

    pub const fn id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Free => "free",
            Self::Connected => "connected",
            Self::ApiKey => "api-key",
            Self::ExistingAccount => "existing-account",
            Self::SelfHosted => "self-hosted",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Free => "Free",
            Self::Connected => "Connected",
            Self::ApiKey => "API key",
            Self::ExistingAccount => "Existing account",
            Self::SelfHosted => "Self-hosted",
        }
    }
}

/// `WebSearchSettingsView`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WebSearchSettingsView {
    #[default]
    Overview,
    Providers,
}

/// `COST_LABELS`.
pub const fn cost_label(cost: CostClass) -> &'static str {
    match cost {
        CostClass::BuiltInFree => "Built-in free",
        CostClass::ProviderFree => "Provider free",
        CostClass::Quota => "Quota-based",
        CostClass::Paid => "Paid usage",
        CostClass::SelfHosted => "Self-hosted",
    }
}

/// `CREDENTIAL_LABELS`.
pub const fn credential_label(kind: CredentialKind) -> &'static str {
    match kind {
        CredentialKind::None => "No credentials",
        CredentialKind::OptionalApiKey => "Optional API key",
        CredentialKind::ApiKey => "API key",
        CredentialKind::ExistingProviderAuth => "Existing provider account",
        CredentialKind::Endpoint => "Endpoint",
        CredentialKind::EndpointAndApiKey => "Endpoint + API key",
        CredentialKind::ApiKeyAndZone => "API key + zone",
    }
}

/// `CREDENTIAL_MODE_LABELS`.
pub const fn credential_mode_label(mode: CredentialMode) -> &'static str {
    match mode {
        CredentialMode::Anonymous => "Anonymous route",
        CredentialMode::ApiKey => "API key",
        CredentialMode::ExistingProviderAuth => "Existing account",
        CredentialMode::Endpoint => "Configured endpoint",
    }
}

/// `FALLBACK_LABELS`.
pub fn fallback_label(kind: &str) -> &str {
    match kind {
        "timeout" => "Timeout",
        "network" => "Network error",
        "quota" => "Quota or rate limit",
        "transient" => "Temporary provider error",
        "unsupported" => "Unsupported capability",
        "invalid-response" => "Invalid response",
        other => other,
    }
}

/// `defaultCredentialMode`.
pub const fn default_credential_mode(provider: &WebSearchProviderView) -> CredentialMode {
    match provider.credential_kind {
        CredentialKind::None | CredentialKind::OptionalApiKey => CredentialMode::Anonymous,
        CredentialKind::ExistingProviderAuth => CredentialMode::ExistingProviderAuth,
        CredentialKind::Endpoint => CredentialMode::Endpoint,
        CredentialKind::ApiKey | CredentialKind::EndpointAndApiKey | CredentialKind::ApiKeyAndZone => {
            CredentialMode::ApiKey
        }
    }
}

/// `providerNeedsApiKey`.
pub const fn provider_needs_api_key(provider: &WebSearchProviderView) -> bool {
    matches!(
        provider.credential_kind,
        CredentialKind::OptionalApiKey
            | CredentialKind::ApiKey
            | CredentialKind::EndpointAndApiKey
            | CredentialKind::ApiKeyAndZone
    )
}

/// `providerNeedsEndpoint`.
pub const fn provider_needs_endpoint(provider: &WebSearchProviderView) -> bool {
    matches!(provider.credential_kind, CredentialKind::Endpoint | CredentialKind::EndpointAndApiKey)
}

/// `providerNeedsZone`.
pub const fn provider_needs_zone(provider: &WebSearchProviderView) -> bool {
    matches!(provider.credential_kind, CredentialKind::ApiKeyAndZone)
}

/// `providerStatus`.
pub const fn provider_status(provider: &WebSearchProviderView) -> (&'static str, BadgeColor) {
    match provider.configuration_status {
        ConfigurationStatus::Invalid => ("Needs attention", BadgeColor::Red),
        ConfigurationStatus::NeedsSetup => ("Needs setup", BadgeColor::Gray),
        ConfigurationStatus::Configured => {
            if provider.ready {
                ("Configured", BadgeColor::Green)
            } else {
                ("Unavailable", BadgeColor::Red)
            }
        }
        ConfigurationStatus::NotRequired => {
            if provider.ready {
                ("Built-in ready", BadgeColor::Blue)
            } else {
                ("Unavailable", BadgeColor::Gray)
            }
        }
    }
}

/// `routeStatusLabel`.
pub fn route_status_label(
    provider: Option<&WebSearchProviderView>,
    readiness: Option<&WebSearchRouteReadinessView>,
) -> (&'static str, BadgeColor) {
    if provider.is_none() {
        return ("Unavailable", BadgeColor::Gray);
    }
    let Some(r) = readiness else {
        return ("Needs attention", BadgeColor::Red);
    };
    if r.configuration_status == ConfigurationStatus::NeedsSetup {
        return ("Needs setup", BadgeColor::Gray);
    }
    if r.configuration_status == ConfigurationStatus::Invalid || !r.ready {
        return ("Needs attention", BadgeColor::Red);
    }
    if r.configuration_status == ConfigurationStatus::Configured {
        return ("Ready", BadgeColor::Green);
    }
    ("Ready", BadgeColor::Blue)
}

/// `providerMatchesFilter`.
pub fn provider_matches_filter(provider: &WebSearchProviderView, filter: WebSearchFilter) -> bool {
    match filter {
        WebSearchFilter::All => true,
        WebSearchFilter::Free => matches!(provider.cost_class, CostClass::BuiltInFree | CostClass::ProviderFree),
        WebSearchFilter::Connected => provider.configuration_status == ConfigurationStatus::Configured,
        WebSearchFilter::ApiKey => provider_needs_api_key(provider),
        WebSearchFilter::ExistingAccount => {
            provider.credential_kind == CredentialKind::ExistingProviderAuth
                || provider.capabilities.contains(&Capability::ExistingProviderAuth)
        }
        WebSearchFilter::SelfHosted => {
            provider.cost_class == CostClass::SelfHosted
                || matches!(provider.credential_kind, CredentialKind::Endpoint | CredentialKind::EndpointAndApiKey)
        }
    }
}

/// `providerMatchesSearch`.
pub fn provider_matches_search(provider: &WebSearchProviderView, search_lower: &str) -> bool {
    if search_lower.is_empty() {
        return true;
    }
    let haystack = format!("{} {} {}", provider.label, provider.description, provider.id).to_lowercase();
    haystack.contains(search_lower)
}

/// Local UI state for one `WebSearchKeyPoolEditor` instance (one for the search provider dialog,
/// one for the Web pages Cloudflare extraction pool).
#[derive(Debug, Clone)]
pub struct WebSearchKeyPoolUi {
    pub provider_id: String,
    pub state: Option<RendererState>,
    pub label_draft: TextEdit,
    pub label_focused: bool,
    pub key_draft: TextEdit,
    pub key_focused: bool,
    pub message: Option<String>,
    pub error: Option<String>,
}

impl Default for WebSearchKeyPoolUi {
    fn default() -> Self {
        Self {
            provider_id: String::new(),
            state: None,
            label_draft: TextEdit::default(),
            label_focused: false,
            // `type="password"` in `web-search-key-pool.tsx`.
            key_draft: TextEdit::default().secure(),
            key_focused: false,
            message: None,
            error: None,
        }
    }
}

impl WebSearchKeyPoolUi {
    pub fn reset_for(&mut self, provider_id: &str) {
        if self.provider_id != provider_id {
            self.provider_id = provider_id.to_owned();
            self.state = None;
            self.label_draft.clear();
            self.key_draft.clear();
            self.message = None;
            self.error = None;
        }
    }
}

/// Local UI state for `ProviderSetupDialog`.
#[derive(Debug, Clone)]
pub struct WebSearchDialogUi {
    pub provider_id: String,
    pub route_mode: CredentialMode,
    pub key_draft: TextEdit,
    pub key_focused: bool,
    pub endpoint_draft: TextEdit,
    pub endpoint_focused: bool,
    pub zone_draft: TextEdit,
    pub zone_focused: bool,
    pub existing_auth_model_id: String,
    pub existing_auth_model_open: bool,
    pub message: Option<String>,
    pub error: Option<String>,
    /// Key of the button that opened the dialog, for focus return.
    pub opener: Option<String>,
}

impl Default for WebSearchDialogUi {
    fn default() -> Self {
        Self {
            provider_id: String::new(),
            route_mode: CredentialMode::Anonymous,
            // `type="password"` in `ProviderSetupDialog`.
            key_draft: TextEdit::default().secure(),
            key_focused: false,
            endpoint_draft: TextEdit::new(""),
            endpoint_focused: false,
            zone_draft: TextEdit::new(""),
            zone_focused: false,
            existing_auth_model_id: String::new(),
            existing_auth_model_open: false,
            message: None,
            error: None,
            opener: None,
        }
    }
}

/// Local UI state for `WebPageSettingsView`.
#[derive(Debug, Clone, Default)]
pub struct WebPageUi {
    pub setup_open: bool,
    pub account_draft: TextEdit,
    pub account_focused: bool,
    pub synced_account_id: Option<String>,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub key_pool: WebSearchKeyPoolUi,
}

/// All local UI state for Settings → Web Search.
#[derive(Debug, Clone, Default)]
pub struct WebSearchUi {
    pub view: WebSearchSettingsView,
    pub browser_provider_id: Option<String>,
    pub routing_expanded: bool,
    pub fallback_details_open: bool,
    pub add_route_select_open: bool,
    pub fixed_provider_select_open: bool,
    pub search: TextEdit,
    pub search_focused: bool,
    pub filter: WebSearchFilter,
    pub show_more_providers: bool,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub dialog: Option<WebSearchDialogUi>,
    pub dialog_key_pool: WebSearchKeyPoolUi,
    pub web_page: WebPageUi,
    /// Cached snapshot from the last successful load/mutation (cleared on retry).
    pub snapshot: Option<WebSearchSnapshot>,
    /// Last catalog read error when no snapshot is loaded.
    pub load_error: Option<String>,
    /// Cached `WebFetchSnapshot`.
    pub web_fetch_snapshot: Option<WebFetchSnapshot>,
    /// Whether initial snapshot has been fetched at least once.
    pub initialized: bool,
}

impl WebSearchUi {
    /// Shows the providers, or `provider`'s details, in place of the page.
    pub fn open_providers(&mut self, provider: Option<String>) {
        self.view = WebSearchSettingsView::Providers;
        self.browser_provider_id = provider;
    }

    /// Shows the page itself again.
    pub fn close_providers(&mut self) {
        self.view = WebSearchSettingsView::Overview;
        self.browser_provider_id = None;
    }
}

/// Helper to format a `KeyPoolStrategy` as its radio value.
pub const fn strategy_str(strategy: KeyPoolStrategy) -> &'static str {
    match strategy {
        KeyPoolStrategy::Ordered => "ordered",
        KeyPoolStrategy::RoundRobin => "round-robin",
    }
}

/// Helper to build a `KeyPoolStrategy` from a radio value.
pub fn parse_strategy(value: &str) -> Option<KeyPoolStrategy> {
    match value {
        "ordered" => Some(KeyPoolStrategy::Ordered),
        "round-robin" => Some(KeyPoolStrategy::RoundRobin),
        _ => None,
    }
}

/// Helper to build a `CredentialMode` from a radio value.
pub fn parse_credential_mode(value: &str) -> Option<CredentialMode> {
    match value {
        "anonymous" => Some(CredentialMode::Anonymous),
        "api-key" => Some(CredentialMode::ApiKey),
        "existing-provider-auth" => Some(CredentialMode::ExistingProviderAuth),
        "endpoint" => Some(CredentialMode::Endpoint),
        _ => None,
    }
}

/// Helper to extract the active route for a `Selection`.
pub fn route_for_selection(selection: &Selection) -> Vec<RouteEntry> {
    match selection {
        Selection::Automatic { route, .. } => route.clone(),
        Selection::Fixed { provider_id, credential_mode } => {
            vec![RouteEntry { provider_id: provider_id.clone(), credential_mode: *credential_mode }]
        }
    }
}
