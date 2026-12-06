//! The Web Search provider inventory (port of `main/services/web-search-provider-registry-core.ts`).
//!
//! The 28-provider Pi inventory with its labels, reviewed HTTPS origins, capabilities, cost
//! classes and release states; the redacted renderer projection; and the settings model with its
//! normalization, migration and routability rules.

use aiden_json::{Object, Value};
use url::Url;

/// The 28 provider ids in registry order.
pub const WEB_SEARCH_PROVIDER_IDS: [&str; 28] = [
    "openai",
    "brave",
    "parallel",
    "parallel-mcp",
    "tinyfish",
    "search1api",
    "searchinfinity",
    "querit",
    "tavily",
    "firecrawl",
    "jina",
    "searxng",
    "duckduckgo",
    "perplexity",
    "gemini",
    "kimi",
    "exa",
    "serpdive",
    "kagi",
    "ollama",
    "anysearch",
    "xai",
    "brightdata",
    "serpbase",
    "serper",
    "valyu",
    "bocha",
    "xcrawl",
];

/// `WebSearchCredentialKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialKind {
    /// No credential.
    None,
    /// Optional key (anonymous allowed).
    OptionalApiKey,
    /// Required key.
    ApiKey,
    /// Existing model-provider auth.
    ExistingProviderAuth,
    /// A reviewed endpoint.
    Endpoint,
    /// Endpoint plus key.
    EndpointAndApiKey,
    /// Key plus zone.
    ApiKeyAndZone,
}

impl CredentialKind {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::OptionalApiKey => "optional-api-key",
            Self::ApiKey => "api-key",
            Self::ExistingProviderAuth => "existing-provider-auth",
            Self::Endpoint => "endpoint",
            Self::EndpointAndApiKey => "endpoint-and-api-key",
            Self::ApiKeyAndZone => "api-key-and-zone",
        }
    }
}

/// `WebSearchReleaseState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseState {
    /// Shipped.
    Shipped,
    /// Experimental.
    Experimental,
    /// Not routable.
    Blocked,
}

impl ReleaseState {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shipped => "shipped",
            Self::Experimental => "experimental",
            Self::Blocked => "blocked",
        }
    }
}

/// `WebSearchCostClass`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostClass {
    /// Anonymous route Aiden ships.
    BuiltInFree,
    /// Free from the provider.
    ProviderFree,
    /// Counted against a plan or quota.
    Quota,
    /// Paid per call.
    Paid,
    /// Runs on the person's endpoint.
    SelfHosted,
}

impl CostClass {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BuiltInFree => "built-in-free",
            Self::ProviderFree => "provider-free",
            Self::Quota => "quota",
            Self::Paid => "paid",
            Self::SelfHosted => "self-hosted",
        }
    }
}

/// `WebSearchCapability`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    /// Search.
    Search,
    /// Search with page content.
    SearchWithContent,
    /// Domain filters.
    DomainFilters,
    /// No credential needed.
    Anonymous,
    /// Reuses an existing model-provider sign-in.
    ExistingProviderAuth,
    /// The person's own endpoint.
    SelfHosted,
}

impl Capability {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::SearchWithContent => "search-with-content",
            Self::DomainFilters => "domain-filters",
            Self::Anonymous => "anonymous",
            Self::ExistingProviderAuth => "existing-provider-auth",
            Self::SelfHosted => "self-hosted",
        }
    }
}

/// A provider definition (`WebSearchProviderDefinition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderDefinition {
    /// Id.
    pub id: &'static str,
    /// Display name.
    pub label: &'static str,
    /// One-line description.
    pub description: &'static str,
    /// Credential kind.
    pub credential_kind: CredentialKind,
    /// Cost class.
    pub cost_class: CostClass,
    /// Fixed, reviewed origins; empty for endpoint-driven providers.
    pub fixed_origins: &'static [&'static str],
    /// Capabilities.
    pub capabilities: &'static [Capability],
    /// Privacy policy URL.
    pub privacy_url: &'static str,
    /// Terms URL.
    pub terms_url: &'static str,
    /// Adapter version.
    pub adapter_version: u32,
    /// Release state.
    pub release_state: ReleaseState,
    /// Selectable, but never an implicit route member.
    pub explicit_only: bool,
    /// Selected automatically by default.
    pub automatic_by_default: bool,
}

#[allow(clippy::too_many_arguments, reason = "one registry row mirrors the TS definition's fields")]
const fn provider(
    id: &'static str,
    label: &'static str,
    description: &'static str,
    credential_kind: CredentialKind,
    cost_class: CostClass,
    fixed_origins: &'static [&'static str],
    capabilities: &'static [Capability],
    privacy_url: &'static str,
    terms_url: &'static str,
    release_state: ReleaseState,
    explicit_only: bool,
    automatic_by_default: bool,
) -> ProviderDefinition {
    ProviderDefinition {
        id,
        label,
        description,
        credential_kind,
        cost_class,
        fixed_origins,
        capabilities,
        privacy_url,
        terms_url,
        adapter_version: 1,
        release_state,
        explicit_only,
        automatic_by_default,
    }
}

use Capability::{Anonymous, DomainFilters, ExistingProviderAuth, Search, SearchWithContent, SelfHosted};
use CostClass::{BuiltInFree, Paid, ProviderFree, Quota, SelfHosted as SelfHostedCost};

/// `WEB_SEARCH_PROVIDER_REGISTRY` in Pi's registry order.
pub const WEB_SEARCH_PROVIDER_REGISTRY: [ProviderDefinition; 28] = [
    provider(
        "openai",
        "OpenAI",
        "Search through OpenAI's hosted web-search API.",
        CredentialKind::ApiKey,
        Quota,
        &["https://api.openai.com"],
        &[Search, SearchWithContent, DomainFilters, ExistingProviderAuth],
        "https://openai.com/policies/privacy-policy",
        "https://openai.com/policies/terms-of-use",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "brave",
        "Brave Search",
        "Search the web through Brave Search's API.",
        CredentialKind::ApiKey,
        Quota,
        &["https://api.search.brave.com"],
        &[Search, SearchWithContent, DomainFilters],
        "https://api-dashboard.search.brave.com/privacy-policy",
        "https://api-dashboard.search.brave.com/terms-of-service",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "parallel",
        "Parallel",
        "Search through Parallel's hosted search API.",
        CredentialKind::ApiKey,
        Quota,
        &["https://api.parallel.ai"],
        &[Search, SearchWithContent, DomainFilters],
        "https://parallel.ai/privacy",
        "https://parallel.ai/terms",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "parallel-mcp",
        "Parallel MCP",
        "Search through Parallel's hosted MCP service.",
        CredentialKind::OptionalApiKey,
        ProviderFree,
        &["https://search.parallel.ai"],
        &[Search, SearchWithContent, Anonymous],
        "https://parallel.ai/privacy",
        "https://parallel.ai/terms",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "tinyfish",
        "TinyFish",
        "Search through TinyFish's hosted web agent service.",
        CredentialKind::ApiKey,
        Quota,
        &["https://api.search.tinyfish.ai"],
        &[Search, SearchWithContent],
        "https://tinyfish.ai/privacy",
        "https://tinyfish.ai/terms",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "search1api",
        "Search1API",
        "Search through Search1API's hosted search service.",
        CredentialKind::ApiKey,
        Quota,
        &["https://api.search1api.com"],
        &[Search, SearchWithContent],
        "https://search1api.com/privacy-policy",
        "https://search1api.com/terms-of-service",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "searchinfinity",
        "Searchinfinity",
        "Search through BytePlus Search Infinity.",
        CredentialKind::ApiKey,
        Quota,
        &["https://torchlight.byteintlapi.com"],
        &[Search, SearchWithContent],
        "https://www.byteplus.com/en/privacy",
        "https://www.byteplus.com/en/terms",
        ReleaseState::Experimental,
        true,
        false,
    ),
    provider(
        "querit",
        "Querit",
        "Search through Querit's hosted search API.",
        CredentialKind::ApiKey,
        Quota,
        &["https://api.querit.ai"],
        &[Search, SearchWithContent],
        "https://www.querit.ai/en/privacy",
        "https://www.querit.ai/en/terms",
        ReleaseState::Experimental,
        true,
        false,
    ),
    provider(
        "tavily",
        "Tavily",
        "Search through Tavily's AI-search API.",
        CredentialKind::ApiKey,
        Quota,
        &["https://api.tavily.com"],
        &[Search, SearchWithContent, DomainFilters],
        "https://tavily.com/privacy",
        "https://tavily.com/terms-of-service",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "firecrawl",
        "Firecrawl",
        "Search through a reviewed Firecrawl hosted or self-hosted endpoint.",
        CredentialKind::EndpointAndApiKey,
        SelfHostedCost,
        &[],
        &[Search, SearchWithContent, SelfHosted],
        "https://www.firecrawl.dev/privacy",
        "https://www.firecrawl.dev/terms",
        ReleaseState::Experimental,
        true,
        false,
    ),
    provider(
        "jina",
        "Jina",
        "Search through Jina AI's hosted reader/search service.",
        CredentialKind::ApiKey,
        Quota,
        &["https://s.jina.ai"],
        &[Search, SearchWithContent],
        "https://jina.ai/legal/privacy-policy",
        "https://jina.ai/legal/terms-of-service",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "searxng",
        "SearXNG",
        "Search through an endpoint the user explicitly hosts or selects.",
        CredentialKind::Endpoint,
        SelfHostedCost,
        &[],
        &[Search, DomainFilters, SelfHosted],
        "https://docs.searxng.org/",
        "https://docs.searxng.org/",
        ReleaseState::Experimental,
        true,
        false,
    ),
    provider(
        "duckduckgo",
        "DuckDuckGo",
        "Search through DuckDuckGo's explicit experimental HTML route.",
        CredentialKind::None,
        ProviderFree,
        &["https://html.duckduckgo.com"],
        &[Search, Anonymous],
        "https://duckduckgo.com/privacy",
        "https://duckduckgo.com/terms",
        ReleaseState::Experimental,
        true,
        false,
    ),
    provider(
        "perplexity",
        "Perplexity",
        "Search through Perplexity's hosted API.",
        CredentialKind::ApiKey,
        Quota,
        &["https://api.perplexity.ai"],
        &[Search, SearchWithContent],
        "https://www.perplexity.ai/privacy",
        "https://www.perplexity.ai/terms-of-service",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "gemini",
        "Gemini",
        "Search through Google's Gemini API web-search capability.",
        CredentialKind::ApiKey,
        Quota,
        &["https://generativelanguage.googleapis.com"],
        &[Search, SearchWithContent],
        "https://policies.google.com/privacy",
        "https://policies.google.com/terms",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "kimi",
        "Kimi",
        "Search through Kimi Code Plan's explicitly bound session.",
        CredentialKind::ExistingProviderAuth,
        Quota,
        &["https://api.kimi.com"],
        &[Search, SearchWithContent, ExistingProviderAuth],
        "https://www.kimi.com/privacy",
        "https://www.kimi.com/terms",
        ReleaseState::Experimental,
        true,
        false,
    ),
    provider(
        "exa",
        "Exa",
        "Search through Exa's built-in anonymous MCP route or your API key.",
        CredentialKind::OptionalApiKey,
        BuiltInFree,
        &["https://mcp.exa.ai", "https://api.exa.ai"],
        &[Search, SearchWithContent, Anonymous],
        "https://exa.ai/privacy-policy",
        "https://exa.ai/terms",
        ReleaseState::Shipped,
        false,
        true,
    ),
    provider(
        "serpdive",
        "SERPdive",
        "Search through SERPdive's hosted retrieval API.",
        CredentialKind::ApiKey,
        Quota,
        &["https://api.serpdive.com"],
        &[Search, SearchWithContent, DomainFilters],
        "https://serpdive.com/privacy",
        "https://serpdive.com/terms",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "kagi",
        "Kagi",
        "Search through Kagi's hosted search API.",
        CredentialKind::ApiKey,
        Paid,
        &["https://kagi.com"],
        &[Search, SearchWithContent],
        "https://kagi.com/privacy",
        "https://kagi.com/terms",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "ollama",
        "Ollama Cloud",
        "Search through Ollama Cloud's hosted web-search API.",
        CredentialKind::ApiKey,
        Quota,
        &["https://ollama.com"],
        &[Search, SearchWithContent],
        "https://ollama.com/privacy",
        "https://ollama.com/terms",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "anysearch",
        "AnySearch",
        "Search through AnySearch's explicit hosted route.",
        CredentialKind::OptionalApiKey,
        ProviderFree,
        &["https://api.anysearch.com"],
        &[Search, Anonymous],
        "https://anysearch.com/privacy",
        "https://anysearch.com/terms",
        ReleaseState::Experimental,
        true,
        false,
    ),
    provider(
        "xai",
        "xAI",
        "Search through xAI's hosted Responses web-search capability.",
        CredentialKind::ApiKey,
        Quota,
        &["https://api.x.ai"],
        &[Search, SearchWithContent, ExistingProviderAuth],
        "https://x.ai/legal/privacy-policy",
        "https://x.ai/legal/terms-of-service",
        ReleaseState::Experimental,
        true,
        false,
    ),
    provider(
        "brightdata",
        "Bright Data",
        "Search through Bright Data's explicit SERP route.",
        CredentialKind::ApiKeyAndZone,
        Paid,
        &["https://api.brightdata.com"],
        &[Search, SearchWithContent],
        "https://brightdata.com/legal/privacy-policy",
        "https://brightdata.com/legal/terms-of-service",
        ReleaseState::Experimental,
        true,
        false,
    ),
    provider(
        "serpbase",
        "SerpBase",
        "SerpBase requires a reviewed no-secret-in-URL contract before release.",
        CredentialKind::ApiKey,
        Paid,
        &["https://api.serpbase.dev"],
        &[Search, SearchWithContent],
        "https://serpbase.dev/privacy",
        "https://serpbase.dev/terms",
        ReleaseState::Blocked,
        true,
        false,
    ),
    provider(
        "serper",
        "Serper",
        "Search through Serper's explicit Google Search API route.",
        CredentialKind::ApiKey,
        Quota,
        &["https://google.serper.dev"],
        &[Search, SearchWithContent, DomainFilters],
        "https://serper.dev/privacy-policy",
        "https://serper.dev/terms-of-service",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "valyu",
        "Valyu",
        "Search through Valyu's hosted search API.",
        CredentialKind::ApiKey,
        Quota,
        &["https://api.valyu.ai"],
        &[Search, SearchWithContent],
        "https://www.valyu.ai/privacy",
        "https://www.valyu.ai/terms",
        ReleaseState::Shipped,
        true,
        false,
    ),
    provider(
        "bocha",
        "Bocha",
        "Search through Bocha AI's hosted web-search API.",
        CredentialKind::ApiKey,
        Quota,
        &["https://api.bochaai.com"],
        &[Search, SearchWithContent],
        "https://bochaai.com/privacy",
        "https://bochaai.com/terms",
        ReleaseState::Experimental,
        true,
        false,
    ),
    provider(
        "xcrawl",
        "XCrawl",
        "Search through XCrawl's explicit hosted SERP route.",
        CredentialKind::ApiKey,
        Quota,
        &["https://run.xcrawl.com"],
        &[Search, SearchWithContent],
        "https://xcrawl.com/privacy",
        "https://xcrawl.com/terms",
        ReleaseState::Shipped,
        true,
        false,
    ),
];

/// `isWebSearchProviderId`.
pub fn is_web_search_provider_id(value: &str) -> bool {
    WEB_SEARCH_PROVIDER_IDS.contains(&value)
}

/// `webSearchProviderDefinition`.
pub fn web_search_provider_definition(id: &str) -> Option<ProviderDefinition> {
    WEB_SEARCH_PROVIDER_REGISTRY.iter().copied().find(|p| p.id == id)
}

/// `WebSearchCredentialMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialMode {
    /// No credential.
    Anonymous,
    /// Stored key.
    ApiKey,
    /// Existing model-provider auth.
    ExistingProviderAuth,
    /// Endpoint only.
    Endpoint,
}

impl CredentialMode {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anonymous => "anonymous",
            Self::ApiKey => "api-key",
            Self::ExistingProviderAuth => "existing-provider-auth",
            Self::Endpoint => "endpoint",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "anonymous" => Self::Anonymous,
            "api-key" => Self::ApiKey,
            "existing-provider-auth" => Self::ExistingProviderAuth,
            "endpoint" => Self::Endpoint,
            _ => return None,
        })
    }
}

/// `WEB_SEARCH_FALLBACK_KINDS` (= `DEFAULT_WEB_SEARCH_FALLBACK_ON`).
pub const WEB_SEARCH_FALLBACK_KINDS: [&str; 5] = ["transient", "quota", "network", "invalid-response", "unsupported"];
/// `DEFAULT_WEB_SEARCH_FALLBACK_ON`.
pub const DEFAULT_WEB_SEARCH_FALLBACK_ON: [&str; 5] = WEB_SEARCH_FALLBACK_KINDS;
const MAX_ENDPOINT_CHARS: usize = 2_048;
const MAX_ZONE_CHARS: usize = 256;

/// `WebSearchProviderConfigurationStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigurationStatus {
    /// This provider needs no credential.
    NotRequired,
    /// A credential or endpoint is still needed.
    NeedsSetup,
    /// Set up.
    Configured,
    /// Present but unusable.
    Invalid,
}

impl ConfigurationStatus {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotRequired => "not-required",
            Self::NeedsSetup => "needs-setup",
            Self::Configured => "configured",
            Self::Invalid => "invalid",
        }
    }
}

/// `WebSearchProviderStatus` from main-owned credential/config resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderStatus {
    /// Categorical configuration state.
    pub configuration_status: ConfigurationStatus,
    /// Usable for the selected mode right now.
    pub ready: bool,
    /// A stored API key exists for this exact binding.
    pub has_credential: bool,
    /// Existing model-provider auth is explicitly bound.
    pub has_existing_provider_auth: bool,
}

impl Default for ProviderStatus {
    fn default() -> Self {
        Self {
            configuration_status: ConfigurationStatus::NeedsSetup,
            ready: false,
            has_credential: false,
            has_existing_provider_auth: false,
        }
    }
}

fn valid_status(definition: &ProviderDefinition, status: Option<&ProviderStatus>) -> ProviderStatus {
    let unsafe_status = match status {
        Some(status) => ProviderStatus {
            configuration_status: status.configuration_status,
            ready: status.ready,
            has_credential: status.has_credential,
            has_existing_provider_auth: status.has_existing_provider_auth,
        },
        None if definition.id == "exa" => ProviderStatus {
            configuration_status: ConfigurationStatus::NotRequired,
            ready: true,
            ..ProviderStatus::default()
        },
        None if definition.credential_kind == CredentialKind::None => {
            ProviderStatus { configuration_status: ConfigurationStatus::NotRequired, ..ProviderStatus::default() }
        }
        None => ProviderStatus::default(),
    };
    if definition.release_state == ReleaseState::Blocked {
        return ProviderStatus { configuration_status: ConfigurationStatus::Invalid, ..ProviderStatus::default() };
    }
    unsafe_status
}

/// `projectWebSearchProviderForRenderer`: renderer-safe metadata, never origins, keys or errors.
pub fn project_web_search_provider_for_renderer(
    definition: &ProviderDefinition,
    status: Option<&ProviderStatus>,
) -> Value {
    let safe_status = valid_status(definition, status);
    let mut modes: Vec<Value> = Vec::new();
    if safe_status.has_credential {
        modes.push(Value::from("api-key"));
    }
    if safe_status.has_existing_provider_auth {
        modes.push(Value::from("existing-provider-auth"));
    }
    let mut o = Object::new();
    o.insert("id", Value::from(definition.id));
    o.insert("label", Value::from(definition.label));
    o.insert("description", Value::from(definition.description));
    o.insert("credentialKind", Value::from(definition.credential_kind.as_str()));
    o.insert("costClass", Value::from(definition.cost_class.as_str()));
    o.insert("capabilities", Value::Array(definition.capabilities.iter().map(|c| Value::from(c.as_str())).collect()));
    o.insert("privacyUrl", Value::from(definition.privacy_url));
    o.insert("termsUrl", Value::from(definition.terms_url));
    o.insert("adapterVersion", Value::Number(f64::from(definition.adapter_version)));
    o.insert("releaseState", Value::from(definition.release_state.as_str()));
    o.insert("explicitOnly", Value::Bool(definition.explicit_only));
    o.insert("automaticByDefault", Value::Bool(definition.automatic_by_default));
    o.insert("configurationStatus", Value::from(safe_status.configuration_status.as_str()));
    o.insert("ready", Value::Bool(safe_status.ready));
    o.insert("configuredCredentialModes", Value::Array(modes));
    Value::Object(o)
}

/// `webSearchProviderRegistryForRenderer` over per-provider statuses.
pub fn web_search_provider_registry_for_renderer(statuses: &[(&str, ProviderStatus)]) -> Vec<Value> {
    WEB_SEARCH_PROVIDER_REGISTRY
        .iter()
        .map(|definition| {
            let status = statuses.iter().find(|(id, _)| *id == definition.id).map(|(_, s)| s);
            project_web_search_provider_for_renderer(definition, status)
        })
        .collect()
}

fn assert_safe_url(value: &str, label: &str) -> Result<(), String> {
    let parsed = Url::parse(value).map_err(|_| format!("Web Search {label} must be an absolute URL."))?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(format!("Web Search {label} must be an HTTPS URL without credentials or query data."));
    }
    Ok(())
}

/// `assertWebSearchProviderRegistry`: every id once, safe reviewed URLs, adapter version ≥ 1.
pub fn assert_web_search_provider_registry() -> Result<(), String> {
    let mut seen: Vec<&str> = WEB_SEARCH_PROVIDER_REGISTRY.iter().map(|d| d.id).collect();
    seen.sort_unstable();
    seen.dedup();
    if seen.len() != WEB_SEARCH_PROVIDER_IDS.len() {
        return Err("Web Search provider registry contains duplicate or missing provider ids.".to_owned());
    }
    for provider_id in WEB_SEARCH_PROVIDER_IDS {
        let definition = web_search_provider_definition(provider_id)
            .ok_or_else(|| format!("Web Search provider registry is missing {provider_id}."))?;
        if definition.id != provider_id || definition.adapter_version < 1 {
            return Err(format!("Web Search provider registry is missing {provider_id}."));
        }
        for origin in definition.fixed_origins {
            let parsed = Url::parse(origin)
                .map_err(|_| format!("Web Search provider {provider_id} has an unsafe fixed origin."))?;
            let serialized = parsed.origin().ascii_serialization();
            if parsed.scheme() != "https"
                || serialized != *origin
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.query().is_some()
                || parsed.fragment().is_some()
            {
                return Err(format!("Web Search provider {provider_id} has an unsafe fixed origin."));
            }
        }
        assert_safe_url(definition.privacy_url, &format!("{provider_id} privacy URL"))?;
        assert_safe_url(definition.terms_url, &format!("{provider_id} terms URL"))?;
    }
    Ok(())
}

/// `WebSearchRouteEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteEntry {
    /// Provider.
    pub provider_id: String,
    /// Mode.
    pub credential_mode: CredentialMode,
}

impl RouteEntry {
    /// A new entry.
    pub fn new(provider_id: &str, credential_mode: CredentialMode) -> Self {
        Self { provider_id: provider_id.to_owned(), credential_mode }
    }

    /// As JSON.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("providerId", Value::from(self.provider_id.as_str()));
        o.insert("credentialMode", Value::from(self.credential_mode.as_str()));
        Value::Object(o)
    }
}

/// `WebSearchSelection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// One provider, no fallback.
    Fixed {
        /// Provider.
        provider_id: String,
        /// Mode.
        credential_mode: CredentialMode,
    },
    /// An ordered route.
    Automatic {
        /// Route.
        route: Vec<RouteEntry>,
        /// Categories that continue the route.
        fallback_on: Vec<String>,
    },
}

/// `BoundedNonSecretProviderConfig`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProviderConfig {
    /// Reviewed endpoint.
    pub endpoint: Option<String>,
    /// SERP zone.
    pub zone: Option<String>,
}

/// `WebSearchSettingsV2`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchSettings {
    /// Enabled.
    pub enabled: bool,
    /// Selection.
    pub selection: Selection,
    /// Per-provider config, in key order.
    pub provider_config: Vec<(String, ProviderConfig)>,
}

impl WebSearchSettings {
    /// Config for a provider.
    pub fn config(&self, provider_id: &str) -> Option<&ProviderConfig> {
        self.provider_config.iter().find(|(id, _)| id == provider_id).map(|(_, c)| c)
    }

    /// As JSON (TS key order).
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("version", Value::Number(2.0));
        o.insert("enabled", Value::Bool(self.enabled));
        let mut s = Object::new();
        match &self.selection {
            Selection::Fixed { provider_id, credential_mode } => {
                s.insert("mode", Value::from("fixed"));
                s.insert("providerId", Value::from(provider_id.as_str()));
                s.insert("credentialMode", Value::from(credential_mode.as_str()));
            }
            Selection::Automatic { route, fallback_on } => {
                s.insert("mode", Value::from("automatic"));
                s.insert("route", Value::Array(route.iter().map(RouteEntry::to_value).collect()));
                s.insert("fallbackOn", Value::Array(fallback_on.iter().map(|k| Value::from(k.as_str())).collect()));
            }
        }
        o.insert("selection", Value::Object(s));
        let mut pc = Object::new();
        for (id, config) in &self.provider_config {
            let mut c = Object::new();
            if let Some(e) = &config.endpoint {
                c.insert("endpoint", Value::from(e.as_str()));
            }
            if let Some(z) = &config.zone {
                c.insert("zone", Value::from(z.as_str()));
            }
            pc.insert(id.clone(), Value::Object(c));
        }
        o.insert("providerConfig", Value::Object(pc));
        Value::Object(o)
    }
}

/// `freshWebSearchSettings`: enabled, anonymous Exa only, explicit fallback policy.
pub fn fresh_web_search_settings() -> WebSearchSettings {
    WebSearchSettings {
        enabled: true,
        selection: Selection::Automatic {
            route: vec![RouteEntry::new("exa", CredentialMode::Anonymous)],
            fallback_on: DEFAULT_WEB_SEARCH_FALLBACK_ON.iter().map(|s| (*s).to_owned()).collect(),
        },
        provider_config: Vec::new(),
    }
}

fn has_control(value: &str) -> bool {
    value.chars().any(|c| (c as u32) <= 0x1f || c as u32 == 0x7f)
}

fn bounded_text(value: Option<&Value>, label: &str, maximum: usize) -> Result<String, String> {
    let Some(s) = value.and_then(Value::as_str) else { return Err(format!("Web Search {label} must be a string.")) };
    if has_control(s) {
        return Err(format!("Web Search {label} is invalid or exceeds its size limit."));
    }
    let n = crate::js_trim(s);
    if n.is_empty() || n.encode_utf16().count() > maximum {
        return Err(format!("Web Search {label} is invalid or exceeds its size limit."));
    }
    Ok(n.to_owned())
}

fn normalize_endpoint(value: Option<&Value>, id: &str) -> Result<String, String> {
    let n = bounded_text(value, &format!("{id} endpoint"), MAX_ENDPOINT_CHARS)?;
    let mut parsed =
        url::Url::parse(&n).map_err(|_| format!("Web Search {id} endpoint must be an absolute HTTP(S) URL."))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some_and(|q| !q.is_empty())
        || parsed.fragment().is_some_and(|f| !f.is_empty())
    {
        return Err(format!("Web Search {id} endpoint must not contain credentials, query, or fragment data."));
    }
    parsed.set_query(None);
    parsed.set_fragment(None);
    if parsed.path().len() > 1 {
        let trimmed = parsed.path().trim_end_matches('/').to_owned();
        parsed.set_path(&trimmed);
    }
    let text = parsed.to_string();
    if parsed.path() == "/" {
        return Ok(text);
    }
    Ok(text.strip_suffix('/').map(str::to_owned).unwrap_or(text))
}

fn normalize_provider_config(id: &str, value: &Value) -> Result<ProviderConfig, String> {
    let Some(o) = value.as_object() else { return Err(format!("Web Search providerConfig.{id} must be an object.")) };
    let endpoint_ok = matches!(id, "searxng" | "firecrawl");
    let zone_ok = id == "brightdata";
    if o.keys().any(|k| !((k == "endpoint" && endpoint_ok) || (k == "zone" && zone_ok))) {
        return Err(format!("Web Search providerConfig.{id} contains an unsupported field."));
    }
    let mut c = ProviderConfig::default();
    if o.contains_key("endpoint") {
        c.endpoint = Some(normalize_endpoint(o.get("endpoint"), id)?);
    }
    if o.contains_key("zone") {
        c.zone = Some(bounded_text(o.get("zone"), &format!("{id} zone"), MAX_ZONE_CHARS)?);
    }
    Ok(c)
}

fn mode_allowed(d: &ProviderDefinition, mode: CredentialMode) -> bool {
    use CredentialMode as M;
    match d.credential_kind {
        CredentialKind::None => mode == M::Anonymous,
        CredentialKind::OptionalApiKey => matches!(mode, M::Anonymous | M::ApiKey),
        CredentialKind::ApiKey => {
            mode == M::ApiKey
                || (mode == M::ExistingProviderAuth && d.capabilities.contains(&Capability::ExistingProviderAuth))
        }
        CredentialKind::ExistingProviderAuth => mode == M::ExistingProviderAuth,
        CredentialKind::Endpoint => mode == M::Endpoint,
        CredentialKind::EndpointAndApiKey | CredentialKind::ApiKeyAndZone => mode == M::ApiKey,
    }
}

fn default_mode(d: &ProviderDefinition) -> CredentialMode {
    match d.credential_kind {
        CredentialKind::None | CredentialKind::OptionalApiKey => CredentialMode::Anonymous,
        CredentialKind::ExistingProviderAuth => CredentialMode::ExistingProviderAuth,
        CredentialKind::Endpoint => CredentialMode::Endpoint,
        _ => CredentialMode::ApiKey,
    }
}

fn normalize_mode(value: Option<&Value>, id: &str) -> Result<CredentialMode, String> {
    let d = web_search_provider_definition(id).ok_or_else(|| format!("Unknown Web Search provider {id}."))?;
    let mode = match value {
        None => default_mode(&d),
        Some(v) => v
            .as_str()
            .and_then(CredentialMode::parse)
            .ok_or_else(|| format!("Web Search provider {id} has an invalid credential mode."))?,
    };
    if !mode_allowed(&d, mode) {
        return Err(format!("Web Search provider {id} does not support {} mode.", mode.as_str()));
    }
    Ok(mode)
}

/// `normalizeWebSearchRouteEntry`.
pub fn normalize_web_search_route_entry(value: &Value) -> Result<RouteEntry, String> {
    let Some(o) = value.as_object() else { return Err("Web Search route entries must be objects.".to_owned()) };
    if o.keys().any(|k| k != "providerId" && k != "credentialMode") {
        return Err("Web Search route entries contain unsupported fields.".to_owned());
    }
    let id = o
        .get("providerId")
        .and_then(Value::as_str)
        .filter(|id| is_web_search_provider_id(id))
        .ok_or_else(|| "Web Search route contains an unknown provider.".to_owned())?;
    match web_search_provider_definition(id) {
        Some(d) if d.release_state != ReleaseState::Blocked => {}
        _ => return Err(format!("Web Search provider {id} is not available for routing.")),
    }
    Ok(RouteEntry::new(id, normalize_mode(o.get("credentialMode"), id)?))
}

/// `normalizeWebSearchRoute`.
pub fn normalize_web_search_route(value: &Value) -> Result<Vec<RouteEntry>, String> {
    let Some(items) = value.as_array().filter(|a| !a.is_empty() && a.len() <= WEB_SEARCH_PROVIDER_IDS.len()) else {
        return Err("Web Search automatic route must contain one to twenty-eight providers.".to_owned());
    };
    let mut route: Vec<RouteEntry> = Vec::new();
    for item in items {
        let entry = normalize_web_search_route_entry(item)?;
        if route.iter().any(|e| e.provider_id == entry.provider_id) {
            return Err(format!("Web Search automatic route contains duplicate provider {}.", entry.provider_id));
        }
        route.push(entry);
    }
    Ok(route)
}

fn normalize_fallback_on(value: Option<&Value>) -> Result<Vec<String>, String> {
    let default: Vec<Value> = DEFAULT_WEB_SEARCH_FALLBACK_ON.iter().map(|k| Value::from(*k)).collect();
    let source = match value {
        None => &default,
        Some(v) => v.as_array().ok_or_else(|| "Web Search fallbackOn must be a non-empty array.".to_owned())?,
    };
    if source.is_empty() {
        return Err("Web Search fallbackOn must be a non-empty array.".to_owned());
    }
    let mut out: Vec<String> = Vec::new();
    for item in source {
        let kind = item.as_str().filter(|k| *k == "timeout" || WEB_SEARCH_FALLBACK_KINDS.contains(k));
        let Some(kind) = kind else {
            return Err(format!("Web Search fallback category {} is not supported.", js_string_of(item)));
        };
        if !out.iter().any(|k| k == kind) {
            out.push(kind.to_owned());
        }
    }
    Ok(out)
}

fn js_string_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.as_str().to_owned(),
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => aiden_json::js_number_to_string(*n),
        Value::Array(_) => String::new(),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

fn normalize_selection(value: Option<&Value>) -> Result<Selection, String> {
    let o = value.and_then(Value::as_object);
    let mode = o.and_then(|o| o.get("mode")).and_then(Value::as_str);
    let (Some(o), Some(mode @ ("fixed" | "automatic"))) = (o, mode) else {
        return Err("Web Search selection must be fixed or automatic.".to_owned());
    };
    if mode == "fixed" {
        if o.keys().any(|k| !matches!(k.as_str(), "mode" | "providerId" | "credentialMode")) {
            return Err("Web Search fixed selection contains unsupported fields.".to_owned());
        }
        let id = o
            .get("providerId")
            .and_then(Value::as_str)
            .filter(|id| is_web_search_provider_id(id))
            .ok_or_else(|| "Web Search fixed selection contains an unknown provider.".to_owned())?;
        match web_search_provider_definition(id) {
            Some(d) if d.release_state != ReleaseState::Blocked => {}
            _ => return Err(format!("Web Search provider {id} is not available for selection.")),
        }
        return Ok(Selection::Fixed {
            provider_id: id.to_owned(),
            credential_mode: normalize_mode(o.get("credentialMode"), id)?,
        });
    }
    if o.keys().any(|k| !matches!(k.as_str(), "mode" | "route" | "fallbackOn")) {
        return Err("Web Search automatic selection contains unsupported fields.".to_owned());
    }
    Ok(Selection::Automatic {
        route: normalize_web_search_route(o.get("route").unwrap_or(&Value::Null))?,
        fallback_on: normalize_fallback_on(o.get("fallbackOn"))?,
    })
}

/// `normalizeWebSearchSettings`.
pub fn normalize_web_search_settings(value: &Value) -> Result<WebSearchSettings, String> {
    let Some(o) = value.as_object().filter(|o| o.get("version").and_then(Value::as_f64) == Some(2.0)) else {
        return Err("Web Search settings must be version 2.".to_owned());
    };
    if o.keys().any(|k| !matches!(k.as_str(), "version" | "enabled" | "selection" | "providerConfig")) {
        return Err("Web Search settings contain unsupported fields.".to_owned());
    }
    let Some(enabled) = o.get("enabled").and_then(Value::as_bool) else {
        return Err("Web Search enabled must be a boolean.".to_owned());
    };
    let mut provider_config = Vec::new();
    if let Some(pc) = o.get("providerConfig") {
        let Some(pc) = pc.as_object() else { return Err("Web Search providerConfig must be an object.".to_owned()) };
        if pc.len() > WEB_SEARCH_PROVIDER_IDS.len() {
            return Err("Web Search providerConfig exceeds its size limit.".to_owned());
        }
        for (key, config) in pc.iter() {
            if !is_web_search_provider_id(key) {
                return Err(format!("Unknown Web Search provider {key}."));
            }
            provider_config.push((key.clone(), normalize_provider_config(key, config)?));
        }
    }
    Ok(WebSearchSettings { enabled, selection: normalize_selection(o.get("selection"))?, provider_config })
}

/// `parseWebSearchSettings`.
pub fn parse_web_search_settings(value: &Value) -> Option<WebSearchSettings> {
    normalize_web_search_settings(value).ok()
}

/// `WebSearchProviderReadiness`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProviderReadiness {
    /// A stored key exists for the exact binding.
    pub has_credential: bool,
    /// Existing provider auth was rebound to this provider.
    pub has_existing_provider_auth: bool,
}

/// `webSearchRouteEntryReady`.
pub fn web_search_route_entry_ready(
    entry: &RouteEntry,
    config: Option<&ProviderConfig>,
    readiness: ProviderReadiness,
) -> bool {
    let Some(d) = web_search_provider_definition(&entry.provider_id) else { return false };
    if d.release_state == ReleaseState::Blocked {
        return false;
    }
    let endpoint = config.and_then(|c| c.endpoint.as_ref()).is_some_and(|e| !e.is_empty());
    let zone = config.and_then(|c| c.zone.as_ref()).is_some_and(|z| !z.is_empty());
    if entry.credential_mode == CredentialMode::Endpoint && !endpoint {
        return false;
    }
    if d.credential_kind == CredentialKind::EndpointAndApiKey && !endpoint {
        return false;
    }
    if d.credential_kind == CredentialKind::ApiKeyAndZone && !zone {
        return false;
    }
    if entry.credential_mode == CredentialMode::ApiKey && !readiness.has_credential {
        return false;
    }
    if entry.credential_mode == CredentialMode::ExistingProviderAuth && !readiness.has_existing_provider_auth {
        return false;
    }
    true
}

/// `WebSearchProfileKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileKind {
    /// A new profile.
    Fresh,
    /// An existing profile.
    Upgrade,
}

fn onboarding_looks_fresh(value: Option<&Value>) -> bool {
    let Some(o) = value.and_then(Value::as_object) else { return false };
    o.get("outcome").and_then(Value::as_str) == Some("incomplete")
        && matches!(o.get("lastSatisfiedStep").and_then(Value::as_str), Some("none" | "profile" | "provider"))
}

/// `classifyWebSearchProfile` over a JSON evidence object.
pub fn classify_web_search_profile(source: Option<&Value>) -> ProfileKind {
    let Some(source) = source.and_then(Value::as_object) else { return ProfileKind::Upgrade };
    let evidence = match source.get("evidence").and_then(Value::as_object) {
        Some(e) => e,
        None => source,
    };
    let b = |k: &str| evidence.get(k).and_then(Value::as_bool);
    let install = |k: &str| evidence.get("install").and_then(|i| i.get(k)).and_then(Value::as_bool);
    match evidence.get("profileKind").and_then(Value::as_str) {
        Some("fresh") => return ProfileKind::Fresh,
        Some("upgrade") => return ProfileKind::Upgrade,
        _ => {}
    }
    if b("freshProfile") == Some(true) || b("isFreshInstall") == Some(true) {
        return ProfileKind::Fresh;
    }
    if b("profileInitialized") == Some(false) {
        return ProfileKind::Fresh;
    }
    if install("initialized") == Some(false) || install("seeded") == Some(false) {
        return ProfileKind::Fresh;
    }
    if b("seeded") == Some(false) {
        return ProfileKind::Fresh;
    }
    if onboarding_looks_fresh(evidence.get("onboarding"))
        && b("hasPersistedProfile") != Some(true)
        && b("settingsFileExists") != Some(true)
        && b("seeded") != Some(true)
        && install("seeded") != Some(true)
    {
        return ProfileKind::Fresh;
    }
    ProfileKind::Upgrade
}

fn read_legacy_exa_enabled(input: &Object) -> Option<bool> {
    let candidates = [
        input.get("exaEnabled"),
        input.get("legacySettings").and_then(|l| l.get("exaEnabled")),
        input.get("legacy").and_then(|l| l.get("exaEnabled")),
    ];
    candidates.into_iter().flatten().next().and_then(Value::as_bool)
}

fn legacy_settings(legacy: Option<bool>, kind: ProfileKind, has_key: bool) -> WebSearchSettings {
    if legacy == Some(false) {
        return WebSearchSettings { enabled: false, ..fresh_web_search_settings() };
    }
    if legacy == Some(true) && has_key {
        return WebSearchSettings {
            selection: Selection::Fixed { provider_id: "exa".to_owned(), credential_mode: CredentialMode::ApiKey },
            ..fresh_web_search_settings()
        };
    }
    if legacy == Some(true) || kind == ProfileKind::Fresh {
        return fresh_web_search_settings();
    }
    WebSearchSettings { enabled: false, ..fresh_web_search_settings() }
}

/// `WebSearchMigrationReport`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    /// Result.
    pub settings: WebSearchSettings,
    /// Fresh or upgrade.
    pub profile_kind: ProfileKind,
    /// The legacy flag, when explicit.
    pub legacy_exa_enabled: Option<bool>,
    /// A legacy key exists but was not selected.
    pub dormant_legacy_credential: bool,
}

fn existing_document(input: &Object) -> Option<&Value> {
    input.get("settings").filter(|v| !v.is_null()).or_else(|| input.get("webSearch").filter(|v| !v.is_null()))
}

/// `migrateWebSearchSettingsWithReport`.
pub fn migrate_web_search_settings_with_report(input: &Value) -> Result<MigrationReport, String> {
    let empty = Object::new();
    let o = input.as_object().unwrap_or(&empty);
    let has_key = o.get("hasExaKey").and_then(Value::as_bool) == Some(true);
    let self_doc = (o.get("version").and_then(Value::as_f64) == Some(2.0)).then_some(input);
    if let Some(existing) = existing_document(o).or(self_doc) {
        let settings =
            parse_web_search_settings(existing).ok_or_else(|| "Invalid Web Search settings v2 document.".to_owned())?;
        return Ok(MigrationReport {
            settings,
            profile_kind: classify_web_search_profile(Some(input)),
            legacy_exa_enabled: read_legacy_exa_enabled(o),
            dormant_legacy_credential: has_key,
        });
    }
    let legacy = read_legacy_exa_enabled(o);
    let kind = classify_web_search_profile(Some(input));
    Ok(MigrationReport {
        settings: legacy_settings(legacy, kind, has_key),
        profile_kind: kind,
        legacy_exa_enabled: legacy,
        dormant_legacy_credential: has_key,
    })
}

/// `migrateWebSearchSettings`.
pub fn migrate_web_search_settings(input: &Value) -> Result<WebSearchSettings, String> {
    migrate_web_search_settings_with_report(input).map(|r| r.settings)
}
