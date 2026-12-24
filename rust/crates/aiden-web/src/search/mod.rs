//! Web Search: contracts ([`core`]), the adapter kit ([`kit`]), the Exa route ([`exa`]), the
//! settings model ([`registry`]) and the route runner ([`WebSearchService`]).
//!
//! v0.1 routes only the default anonymous Exa provider (master plan D7). Every other provider has
//! no adapter yet and answers `unavailable` (fixed mode) or is skipped (automatic mode), exactly
//! as TS treats a provider without an adapter.

pub mod adapters;
pub mod core;
pub mod exa;
pub mod existing_auth;
pub mod key_pool;
pub mod kit;
pub mod registry;
pub mod rollout;

use std::sync::Arc;
use std::time::Duration;

use aiden_net_trust::{BoundedBodyError, read_bounded_body};

use self::adapters::ResolvedExistingAuth;
use self::core::{
    CaughtError, WebSearchError, WebSearchRequest, WebSearchResultSet, WebSearchRouteSnapshot,
    can_fallback_web_search_error, normalize_web_search_error, normalize_web_search_result_set,
    snapshot_web_search_route, web_search_error,
};
use self::exa::{ExaCredential, ExaMcpResponse, build_exa_mcp_request, parse_exa_mcp_response};
use self::key_pool::{KeyPool, KeyPoolError, KeyPoolTracker, run_with_key_pool};
use self::kit::Body;
use self::registry::{
    ConfigurationStatus, CredentialKind, CredentialMode, ProviderReadiness, RouteEntry, WebSearchSettings,
    migrate_web_search_settings, parse_web_search_settings, web_search_provider_definition,
    web_search_route_entry_ready,
};
use self::rollout::web_search_settings_for_rollout;
use crate::bounded::{Bounded, run_bounded};
use crate::transport::CancelProbe;

/// The tool name.
pub const WEB_SEARCH_TOOL_NAME: &str = "web_search";
/// Per-attempt time limit.
pub const WEB_SEARCH_ATTEMPT_TIMEOUT: Duration = Duration::from_millis(20_000);

/// What an adapter receives. `Debug` never prints the credential or bound auth.
#[derive(Clone, PartialEq, Eq)]
pub struct AdapterRequest {
    /// Query.
    pub query: String,
    /// Result count.
    pub num_results: u32,
    /// Mode.
    pub credential_mode: CredentialMode,
    /// The stored key for keyed modes.
    pub credential: Option<String>,
    /// Main-only, already re-verified provider binding; never renderer input.
    pub existing_auth: Option<ResolvedExistingAuth>,
}

impl std::fmt::Debug for AdapterRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdapterRequest")
            .field("query", &self.query)
            .field("num_results", &self.num_results)
            .field("credential_mode", &self.credential_mode)
            .field("credential", &self.credential.as_ref().map(|_| "<redacted>"))
            .field("existing_auth", &self.existing_auth.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// A provider adapter. Blocking; it must bound its own I/O time.
pub trait SearchAdapter: Send + Sync {
    /// Search once.
    fn search(&self, request: &AdapterRequest) -> Result<WebSearchResultSet, CaughtError>;
}

/// The hosted Exa MCP adapter (fixed endpoint, POST, redirects refused, 256 KiB bound).
#[derive(Clone)]
pub struct ExaAdapter {
    endpoint: String,
    timeout: Duration,
    /// An injected transport (tests' loopback fakes); production talks to the endpoint directly.
    transport: Option<Arc<dyn adapters::HttpTransport>>,
}

impl std::fmt::Debug for ExaAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExaAdapter").field("endpoint", &self.endpoint).finish_non_exhaustive()
    }
}

impl Default for ExaAdapter {
    fn default() -> Self {
        Self { endpoint: exa::EXA_MCP_ENDPOINT.to_owned(), timeout: WEB_SEARCH_ATTEMPT_TIMEOUT, transport: None }
    }
}

impl ExaAdapter {
    /// Tests only: point the adapter at a loopback recording of the Exa endpoint.
    #[doc(hidden)]
    pub fn with_endpoint_for_tests(endpoint: impl Into<String>) -> Self {
        Self { endpoint: endpoint.into(), timeout: WEB_SEARCH_ATTEMPT_TIMEOUT, transport: None }
    }

    /// The fixed Exa endpoint through an injected transport (no ambient network in tests).
    pub fn with_transport(transport: Arc<dyn adapters::HttpTransport>) -> Self {
        Self { transport: Some(transport), ..Self::default() }
    }
}

impl SearchAdapter for ExaAdapter {
    fn search(&self, request: &AdapterRequest) -> Result<WebSearchResultSet, CaughtError> {
        let provider = Some("exa");
        let fail = |kind: &str| CaughtError::Search(web_search_error(kind, provider));
        let credential = match request.credential_mode {
            CredentialMode::Anonymous => ExaCredential::Anonymous,
            CredentialMode::ApiKey => ExaCredential::ApiKey(request.credential.clone()),
            _ => ExaCredential::Invalid,
        };
        let built = build_exa_mcp_request(&request.query, Some(f64::from(request.num_results)), &credential)
            .map_err(|_| fail("invalid-request"))?;
        if let Some(transport) = &self.transport {
            let sent = adapters::HttpRequest {
                url: built.url.to_owned(),
                method: built.method,
                headers: built.headers.iter().map(|(name, value)| ((*name).to_owned(), value.clone())).collect(),
                body: Some(built.body.clone()),
            };
            let response = transport.send(&sent).map_err(|error| match error {
                adapters::TransportError::Timeout => fail("timeout"),
                adapters::TransportError::Cancelled => fail("cancelled"),
                _ => fail("network"),
            })?;
            let mut body = response.body;
            body.truncate(exa::MAX_EXA_MCP_RESPONSE_BYTES + 1);
            return exa_result(
                &ExaMcpResponse {
                    status: Some(f64::from(response.status)),
                    body: Body::Bytes(body),
                    content_type: response.content_type.map(aiden_json::Value::from),
                },
                request.num_results,
            );
        }
        let config = aiden_net_trust::agent_config_for(&self.endpoint)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(self.timeout))
            .build();
        let agent = ureq::Agent::new_with_config(config);
        let mut call = agent.post(&self.endpoint);
        for (name, value) in &built.headers {
            call = call.header(*name, value);
        }
        let mut response = call.send(built.body.as_bytes()).map_err(|e| match e {
            ureq::Error::Timeout(_) => fail("timeout"),
            _ => fail("network"),
        })?;
        let status = f64::from(response.status().as_u16());
        let content_type =
            response.headers().get("content-type").and_then(|v| v.to_str().ok()).map(aiden_json::Value::from);
        // The status decides first, so an oversized body is reported by its length.
        let bytes = match read_bounded_body(response.body_mut(), exa::MAX_EXA_MCP_RESPONSE_BYTES) {
            Err(BoundedBodyError::TooLarge) => vec![0; exa::MAX_EXA_MCP_RESPONSE_BYTES + 1],
            read => read.map_err(|_| fail("network"))?,
        };
        exa_result(
            &ExaMcpResponse { status: Some(status), body: Body::Bytes(bytes), content_type },
            request.num_results,
        )
    }
}

fn exa_result(response: &ExaMcpResponse, num_results: u32) -> Result<WebSearchResultSet, CaughtError> {
    let parsed = parse_exa_mcp_response(Some(response), f64::from(num_results))
        .map_err(|e| CaughtError::Search(web_search_error(e.category.web_search_error_kind(), Some("exa"))))?;
    let envelope = aiden_json::json!({ "results": aiden_json::Value::Array(
        parsed.results.iter().map(|r| aiden_json::json!({ "title": r.title.as_str(), "url": r.url.as_str(), "text": r.text.as_str() })).collect()
    ) });
    normalize_web_search_result_set("exa", &envelope).map_err(CaughtError::Search)
}

/// `getCredential`: one provider's key, or `None` when absent or unreadable.
pub type CredentialReader = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
/// `getCredentialPool`: every pooled key for a pool-capable provider.
pub type KeyPoolReader = Arc<dyn Fn(&str) -> Option<KeyPool> + Send + Sync>;
/// `resolveExistingAuth`: the explicit existing-provider binding, re-read before I/O.
pub type ExistingAuthResolver = Arc<dyn Fn() -> Option<ResolvedExistingAuth> + Send + Sync>;

/// The main-owned credential seams, read only for providers the route actually selects
/// (`WebSearchServiceDependencies.getCredential`/`getCredentialPool`/`resolveExistingAuth`).
#[derive(Clone)]
pub struct Credentials {
    /// Reads one provider's key (`getCredential`).
    pub get_credential: CredentialReader,
    /// Reads every pooled key for a pool-capable provider (`getCredentialPool`).
    pub get_credential_pool: Option<KeyPoolReader>,
    /// Re-verifies and resolves the explicit existing-auth binding (`resolveExistingAuth`).
    pub resolve_existing_auth: Option<ExistingAuthResolver>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("pool", &self.get_credential_pool.is_some())
            .field("existing_auth", &self.resolve_existing_auth.is_some())
            .finish_non_exhaustive()
    }
}

/// One prepared attempt.
#[derive(Clone)]
pub struct PreparedAttempt {
    /// Route entry.
    pub entry: RouteEntry,
    /// Ready per main-owned status.
    pub ready: bool,
    /// The adapter, when this build has one.
    pub adapter: Option<Arc<dyn SearchAdapter>>,
    /// The key for keyed modes.
    pub credential: Option<String>,
    /// The pooled keys, when the provider rotates.
    pub key_pool: Option<KeyPool>,
    /// The re-verified existing-provider binding snapshot.
    pub existing_auth: Option<ResolvedExistingAuth>,
}

impl std::fmt::Debug for PreparedAttempt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedAttempt")
            .field("entry", &self.entry)
            .field("ready", &self.ready)
            .field("adapter", &self.adapter.is_some())
            .finish_non_exhaustive()
    }
}

/// One route entry in [`WebSearchAvailability`] (`WebSearchAvailabilityEntry`).
/// Never carries credentials, endpoints or upstream errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchAvailabilityEntry {
    /// Provider id.
    pub provider_id: String,
    /// Ready to serve a search right now (both config/credential and adapter).
    pub ready: bool,
    /// Categorical configuration state.
    pub configuration_status: ConfigurationStatus,
}

/// Local categorical readiness (`WebSearchAvailability` from `WebSearchService.availability()`).
/// Never holds credentials, endpoint details, adapter objects, or upstream errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchAvailability {
    /// Master switch.
    pub enabled: bool,
    /// `"automatic"` or `"fixed"`.
    pub mode: &'static str,
    /// Enabled and at least one route entry is ready.
    pub ready: bool,
    /// Ordered route readiness entries.
    pub route: Vec<WebSearchAvailabilityEntry>,
}

/// Result of resolving `settings.webSearch` on foreground use (`prepareGeneration` in TS).
#[derive(Clone)]
pub struct ResolvedForegroundWebSearch {
    /// Resolved v2 settings (persisted on first use when `webSearch` was absent).
    pub settings: WebSearchSettings,
    /// If `webSearch` was absent and `exaEnabled == true`, the legacy Exa key read as migration
    /// discriminator (`Some(key)`). Reused by [`WebSearchService::prepare_resolved`] so the key
    /// store is never read twice for Exa.
    pub legacy_exa_key_read: Option<Option<String>>,
}

impl std::fmt::Debug for ResolvedForegroundWebSearch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedForegroundWebSearch")
            .field("settings", &self.settings)
            .field("legacy_exa_key_read", &self.legacy_exa_key_read.as_ref().map(|v| v.as_ref().map(|_| "<redacted>")))
            .finish()
    }
}

fn incomplete_onboarding(value: Option<&aiden_json::Value>) -> bool {
    let Some(obj) = value.and_then(aiden_json::Value::as_object) else { return false };
    obj.get("outcome").and_then(aiden_json::Value::as_str) == Some("incomplete")
        && matches!(
            obj.get("lastSatisfiedStep").and_then(aiden_json::Value::as_str),
            Some("none" | "profile" | "provider")
        )
}

fn has_profile_name(settings_obj: &aiden_json::Object) -> bool {
    settings_obj
        .get("profileName")
        .and_then(aiden_json::Value::as_str)
        .is_some_and(|name| !crate::js_trim(name).is_empty())
}

/// Persists migrated v2 settings on first foreground use.
pub type PersistWebSearchSettings<'a> = &'a dyn Fn(&WebSearchSettings) -> Result<(), String>;

/// `prepareGeneration` settings resolution + first-use persistence + legacy keyed-Exa migration.
///
/// `settings_obj` is the `settings` map (`AppSettings`, i.e., `settings.json`'s `"settings"` object).
/// `marker` is the pre-seeding migration evidence (from `userData/config.json`).
/// When `webSearch` is absent:
/// - If `exaEnabled == true`, reads the legacy Exa key once via `read_legacy_exa_key` and passes
///   `hasExaKey` to `migrate_web_search_settings`.
/// - Persists the migrated `WebSearchSettings` via `persist` (if provided).
pub fn resolve_web_search_settings_for_foreground(
    settings_obj: &aiden_json::Object,
    marker: Option<&aiden_json::Object>,
    read_legacy_exa_key: &dyn Fn() -> Option<String>,
    persist: Option<PersistWebSearchSettings<'_>>,
) -> Result<ResolvedForegroundWebSearch, String> {
    if let Some(raw) = settings_obj.get("webSearch") {
        let parsed = parse_web_search_settings(raw)
            .ok_or_else(|| "Web Search settings document is malformed or unsupported.".to_owned())?;
        return Ok(ResolvedForegroundWebSearch { settings: parsed, legacy_exa_key_read: None });
    }

    let mut evidence = marker.cloned().unwrap_or_default();
    if let Some(onboarding) = settings_obj.get("onboarding") {
        evidence.insert("onboarding", onboarding.clone());
    }
    if has_profile_name(settings_obj) && !incomplete_onboarding(settings_obj.get("onboarding")) {
        evidence.insert("hasPersistedProfile", aiden_json::Value::Bool(true));
    }

    let exa_enabled = settings_obj.get("exaEnabled").and_then(aiden_json::Value::as_bool) == Some(true);
    let legacy_exa_key_read = if exa_enabled {
        let key = read_legacy_exa_key().filter(|k| !crate::js_trim(k).is_empty());
        Some(key)
    } else {
        None
    };

    let mut input = aiden_json::Object::new();
    if let Some(exa) = settings_obj.get("exaEnabled") {
        input.insert("exaEnabled", exa.clone());
    }
    if let Some(ref maybe_key) = legacy_exa_key_read {
        input.insert("hasExaKey", aiden_json::Value::Bool(maybe_key.is_some()));
    }
    input.insert("evidence", aiden_json::Value::Object(evidence));

    let durable = migrate_web_search_settings(&aiden_json::Value::Object(input))?;
    if let Some(save) = persist {
        save(&durable)?;
    }
    Ok(ResolvedForegroundWebSearch { settings: durable, legacy_exa_key_read })
}

fn route_entry_configuration_status(
    entry: &RouteEntry,
    config: Option<&registry::ProviderConfig>,
    readiness: ProviderReadiness,
    ready: bool,
    has_adapter: bool,
) -> ConfigurationStatus {
    if !has_adapter {
        return ConfigurationStatus::Invalid;
    }
    let Some(definition) = web_search_provider_definition(&entry.provider_id) else {
        return ConfigurationStatus::Invalid;
    };
    let needs_setup = (entry.credential_mode == CredentialMode::Endpoint
        && config.and_then(|c| c.endpoint.as_deref()).is_none_or(str::is_empty))
        || (entry.credential_mode == CredentialMode::ExistingProviderAuth && !readiness.has_existing_provider_auth)
        || (entry.credential_mode == CredentialMode::ApiKey && !readiness.has_credential);
    if definition.credential_kind == CredentialKind::None || entry.credential_mode == CredentialMode::Anonymous {
        if ready { ConfigurationStatus::NotRequired } else { ConfigurationStatus::Invalid }
    } else if needs_setup {
        ConfigurationStatus::NeedsSetup
    } else if ready {
        ConfigurationStatus::Configured
    } else {
        ConfigurationStatus::Invalid
    }
}

/// A generation's frozen route.
#[derive(Debug, Clone)]
pub struct PreparedGeneration {
    /// Enabled.
    pub enabled: bool,
    /// Route snapshot.
    pub route: WebSearchRouteSnapshot,
    /// Attempts in order.
    pub attempts: Vec<PreparedAttempt>,
}

impl PreparedGeneration {
    /// Whether a `web_search` tool may be published for this generation: enabled, with at least
    /// one attempt that is ready and has an adapter. A route that cannot run publishes no tool
    /// (`toolForGeneration` returns `undefined`).
    pub fn has_runnable_attempt(&self) -> bool {
        self.enabled && self.attempts.iter().any(|attempt| attempt.ready && attempt.adapter.is_some())
    }
}

/// Which adapter a route entry gets.
pub type AdapterFor = Arc<dyn Fn(&RouteEntry) -> Option<Arc<dyn SearchAdapter>> + Send + Sync>;

/// The v0.1 adapter table: anonymous Exa only.
pub fn default_adapter_for() -> AdapterFor {
    Arc::new(|entry: &RouteEntry| {
        (entry.provider_id == "exa" && entry.credential_mode == CredentialMode::Anonymous)
            .then(|| Arc::new(ExaAdapter::default()) as Arc<dyn SearchAdapter>)
    })
}

/// Callback fired when a web search returns validated, non-fenced evidence.
pub type OnSearchUsed = Arc<dyn Fn(&str) + Send + Sync>;

/// The route runner (port of `WebSearchService.executeRequest`/`runAttempt`).
#[derive(Clone)]
pub struct WebSearchService {
    adapter_for: AdapterFor,
    timeout: Duration,
    credentials: Option<Credentials>,
    /// Hosts pass [`KeyPoolTracker::shared`] so cooldowns outlive one turn's service; the
    /// default lives as long as this service.
    tracker: Arc<KeyPoolTracker>,
    /// Startup-bound provider-zoo rollout; pinned when the service is built.
    rollout: rollout::WebSearchRolloutPolicy,
    /// Optional analytics hook called with the winning provider id only after a search returns
    /// validated, non-fenced evidence (`web_search_used` with `{ search_provider }`).
    on_search_used: Option<OnSearchUsed>,
}

impl std::fmt::Debug for WebSearchService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSearchService").field("timeout", &self.timeout).finish_non_exhaustive()
    }
}

impl Default for WebSearchService {
    fn default() -> Self {
        Self::new(default_adapter_for())
    }
}

impl WebSearchService {
    /// A service with an adapter table.
    pub fn new(adapter_for: AdapterFor) -> Self {
        Self {
            adapter_for,
            timeout: WEB_SEARCH_ATTEMPT_TIMEOUT,
            credentials: None,
            tracker: Arc::new(KeyPoolTracker::new(Arc::new(|| 0))),
            rollout: rollout::WebSearchRolloutPolicy::default(),
            on_search_used: None,
        }
    }

    /// Observe successful, validated, non-fenced searches with their winning provider id
    /// (`trackEvent("web_search_used", { search_provider })`).
    pub fn with_on_search_used(mut self, callback: OnSearchUsed) -> Self {
        self.on_search_used = Some(callback);
        self
    }

    /// Read provider keys and existing-auth bindings through main-owned seams.
    pub fn with_credentials(mut self, credentials: Credentials) -> Self {
        self.credentials = Some(credentials);
        self
    }

    /// The process-local cooldown tracker shared with Settings status.
    pub fn with_key_pool_tracker(mut self, tracker: Arc<KeyPoolTracker>) -> Self {
        self.tracker = tracker;
        self
    }

    /// Set the per-attempt time limit.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Pin the startup-bound Web Search rollout policy (`dependencies.rollout`). A rollback
    /// projects every prepared route onto fixed Exa without changing the durable document.
    pub fn with_rollout(mut self, policy: rollout::WebSearchRolloutPolicy) -> Self {
        self.rollout = rollout::pin_web_search_rollout_policy(policy);
        self
    }

    /// Freeze settings and readiness at generation start.
    ///
    /// Only providers the route actually selects are asked for a key, and only when their
    /// credential mode needs one (`prepareGeneration` in TS).
    pub fn prepare(
        &self,
        settings: &WebSearchSettings,
        readiness: &dyn Fn(&str) -> ProviderReadiness,
    ) -> Result<PreparedGeneration, String> {
        self.prepare_with_prefetched_exa(settings, readiness, None)
    }

    /// Freeze settings resolved by [`resolve_web_search_settings_for_foreground`], reusing any
    /// legacy Exa credential read during migration so the key store is not read twice.
    pub fn prepare_resolved(
        &self,
        resolved: &ResolvedForegroundWebSearch,
        readiness: &dyn Fn(&str) -> ProviderReadiness,
    ) -> Result<PreparedGeneration, String> {
        self.prepare_with_prefetched_exa(&resolved.settings, readiness, resolved.legacy_exa_key_read.as_ref())
    }

    /// Local categorical readiness (`WebSearchService.availability()`). Never exposes credentials,
    /// endpoint details, adapter objects, or upstream errors.
    pub fn availability(
        &self,
        settings: &WebSearchSettings,
        readiness: &dyn Fn(&str) -> ProviderReadiness,
    ) -> WebSearchAvailability {
        let Ok(prepared) = self.prepare(settings, readiness) else {
            return WebSearchAvailability { enabled: false, mode: "automatic", ready: false, route: Vec::new() };
        };
        let route: Vec<WebSearchAvailabilityEntry> = prepared
            .attempts
            .iter()
            .map(|attempt| {
                let mut status = readiness(&attempt.entry.provider_id);
                if attempt.entry.credential_mode == CredentialMode::ApiKey && attempt.credential.is_some() {
                    status.has_credential = true;
                }
                if attempt.entry.credential_mode == CredentialMode::ExistingProviderAuth
                    && attempt.existing_auth.is_some()
                {
                    status.has_existing_provider_auth = true;
                }
                let has_adapter = attempt.adapter.is_some();
                let ready = attempt.ready && has_adapter;
                let configuration_status = route_entry_configuration_status(
                    &attempt.entry,
                    settings.config(&attempt.entry.provider_id),
                    status,
                    attempt.ready,
                    has_adapter,
                );
                WebSearchAvailabilityEntry {
                    provider_id: attempt.entry.provider_id.clone(),
                    ready,
                    configuration_status,
                }
            })
            .collect();
        let ready = prepared.enabled && route.iter().any(|entry| entry.ready);
        WebSearchAvailability { enabled: prepared.enabled, mode: prepared.route.mode, ready, route }
    }

    fn prepare_with_prefetched_exa(
        &self,
        settings: &WebSearchSettings,
        readiness: &dyn Fn(&str) -> ProviderReadiness,
        prefetched_exa: Option<&Option<String>>,
    ) -> Result<PreparedGeneration, String> {
        let settings = &web_search_settings_for_rollout(settings, self.rollout);
        let route = snapshot_web_search_route(settings)?;
        let mut read: Vec<(String, Option<String>, Option<KeyPool>)> = Vec::new();
        if let Some(exa_key) = prefetched_exa {
            read.push(("exa".to_owned(), exa_key.clone(), None));
        }
        let mut existing: Option<(String, ResolvedExistingAuth)> = None;
        if let Some(credentials) = &self.credentials {
            for entry in &route.route {
                if entry.credential_mode == CredentialMode::ApiKey
                    && !read.iter().any(|(id, _, _)| id == &entry.provider_id)
                {
                    let (credential, pool) = if credentials.get_credential_pool.is_some()
                        && key_pool::web_search_key_pool_supported(&entry.provider_id)
                    {
                        match credentials.get_credential_pool.as_ref().and_then(|read| read(&entry.provider_id)) {
                            Some(mut pool) => {
                                pool.keys.retain(|key| !crate::js_trim(&key.key).is_empty());
                                if pool.keys.is_empty() {
                                    (None, None)
                                } else {
                                    (Some(pool.keys[0].key.clone()), Some(pool))
                                }
                            }
                            None => (None, None),
                        }
                    } else {
                        (credentials.get_credential.as_ref()(&entry.provider_id), None)
                    };
                    let credential = credential.filter(|key| !crate::js_trim(key).is_empty());
                    read.push((entry.provider_id.clone(), credential, pool));
                }
                if entry.credential_mode == CredentialMode::ExistingProviderAuth
                    && existing.as_ref().is_none_or(|(_, auth)| auth.target_provider_id != entry.provider_id)
                    && let Some(resolve) = &credentials.resolve_existing_auth
                    && let Some(auth) = resolve()
                    && auth.target_provider_id == entry.provider_id
                {
                    existing = Some((entry.provider_id.clone(), auth));
                }
            }
        }
        let attempts = route
            .route
            .iter()
            .map(|entry| {
                let credential =
                    read.iter().find(|(id, _, _)| id == &entry.provider_id).and_then(|(_, c, _)| c.clone());
                let key_pool = read.iter().find(|(id, _, _)| id == &entry.provider_id).and_then(|(_, _, p)| p.clone());
                let existing_auth =
                    existing.as_ref().filter(|(id, _)| id == &entry.provider_id).map(|(_, auth)| auth.clone());
                let mut status = readiness(&entry.provider_id);
                if entry.credential_mode == CredentialMode::ApiKey && credential.is_some() {
                    status.has_credential = true;
                }
                if entry.credential_mode == CredentialMode::ExistingProviderAuth && existing_auth.is_some() {
                    status.has_existing_provider_auth = true;
                }
                PreparedAttempt {
                    entry: entry.clone(),
                    ready: web_search_route_entry_ready(entry, settings.config(&entry.provider_id), status),
                    adapter: (self.adapter_for)(entry),
                    credential,
                    key_pool,
                    existing_auth,
                }
            })
            .collect();
        Ok(PreparedGeneration { enabled: settings.enabled, route, attempts })
    }

    /// Run a normalized request through the frozen route.
    pub fn execute(
        &self,
        prepared: &PreparedGeneration,
        request: &WebSearchRequest,
        cancel: Option<&CancelProbe>,
    ) -> Result<WebSearchResultSet, WebSearchError> {
        self.execute_with(prepared, request, cancel, &SearchHooks::default())
    }

    /// [`Self::execute`] with the caller's per-attempt fences (`WebSearchSearchOptions`).
    pub fn execute_with(
        &self,
        prepared: &PreparedGeneration,
        request: &WebSearchRequest,
        cancel: Option<&CancelProbe>,
        hooks: &SearchHooks<'_>,
    ) -> Result<WebSearchResultSet, WebSearchError> {
        if !prepared.enabled {
            return Err(web_search_error("disabled", None));
        }
        if cancel.and_then(|c| c()).is_some() {
            return Err(web_search_error("cancelled", None));
        }
        if prepared.route.mode == "fixed" {
            let Some(attempt) = prepared.attempts.first() else { return Err(web_search_error("config", None)) };
            let provider = Some(attempt.entry.provider_id.as_str());
            if attempt.adapter.is_none() {
                return Err(web_search_error("unavailable", provider));
            }
            if !attempt.ready {
                return Err(web_search_error("config", provider));
            }
            return self.run_attempt(attempt, request, cancel, hooks);
        }
        for attempt in &prepared.attempts {
            if !attempt.ready || attempt.adapter.is_none() {
                continue;
            }
            match self.run_attempt(attempt, request, cancel, hooks) {
                Ok(result) => return Ok(result),
                Err(error) => {
                    if !can_fallback_web_search_error(error.kind, &prepared.route.fallback_on) {
                        return Err(error);
                    }
                    if cancel.and_then(|c| c()).is_some() {
                        return Err(web_search_error("cancelled", None));
                    }
                }
            }
        }
        Err(web_search_error("route-exhausted", None))
    }

    /// `resolveExistingAuth`, re-read now; `None` when there is no resolver or it fails.
    fn resolve_existing_auth(&self) -> Option<ResolvedExistingAuth> {
        self.credentials.as_ref().and_then(|credentials| credentials.resolve_existing_auth.as_ref()).and_then(|r| r())
    }

    /// `existingAuthStillBound`: the binding re-read after I/O still names the same provider,
    /// model, endpoint and exact credential.
    fn existing_auth_still_bound(&self, provider_id: &str, resolved: &ResolvedExistingAuth) -> bool {
        self.resolve_existing_auth().is_some_and(|current| {
            current.target_provider_id == provider_id && same_existing_auth_identity(&current, resolved)
        })
    }

    fn run_attempt(
        &self,
        attempt: &PreparedAttempt,
        request: &WebSearchRequest,
        cancel: Option<&CancelProbe>,
        hooks: &SearchHooks<'_>,
    ) -> Result<WebSearchResultSet, WebSearchError> {
        let provider = attempt.entry.provider_id.clone();
        let stamp = |error: WebSearchError| web_search_error(error.kind, Some(&provider));
        let Some(adapter) = attempt.adapter.clone() else {
            return Err(web_search_error("unavailable", Some(&provider)));
        };
        let cancelled = || cancel.and_then(|c| c()).is_some();
        if cancelled() {
            return Err(web_search_error("cancelled", Some(&provider)));
        }
        // The binding is re-read and compared immediately before I/O, before the attempt is
        // charged: a revoked or drifted binding never becomes a network call or a spent
        // attempt (`runAttempt` in TS).
        let mut existing_auth = None;
        if attempt.entry.credential_mode == CredentialMode::ExistingProviderAuth {
            let current = self.resolve_existing_auth().filter(|current| current.target_provider_id == provider).filter(
                |current| {
                    attempt.existing_auth.as_ref().is_none_or(|snapshot| same_existing_auth_identity(current, snapshot))
                },
            );
            let Some(current) = current else { return Err(web_search_error("auth", Some(&provider))) };
            existing_auth = Some(current);
        }
        // A fence failure is the caller's refusal, never a key's fault: it must not cool a key.
        let fence_failed = std::cell::Cell::new(false);
        let send = |credential: Option<String>| -> Result<WebSearchResultSet, CaughtError> {
            if let Some(before) = hooks.before_provider_attempt
                && let Err(error) = before(&provider)
            {
                fence_failed.set(true);
                return Err(CaughtError::Search(error));
            }
            if cancelled() {
                fence_failed.set(true);
                return Err(CaughtError::Search(web_search_error("cancelled", Some(&provider))));
            }
            let adapter_request = AdapterRequest {
                query: request.query.clone(),
                num_results: request.num_results,
                credential_mode: attempt.entry.credential_mode,
                credential,
                existing_auth: existing_auth.clone(),
            };
            let adapter = Arc::clone(&adapter);
            match run_bounded("aiden-web-search", self.timeout, cancel, move || adapter.search(&adapter_request)) {
                Bounded::Done(result) => result,
                Bounded::Aborted(_) => Err(CaughtError::Search(web_search_error("cancelled", Some(&provider)))),
                Bounded::TimedOut => Err(CaughtError::Search(web_search_error("timeout", Some(&provider)))),
                Bounded::Lost => Err(CaughtError::Search(web_search_error("unavailable", Some(&provider)))),
            }
        };
        let outcome = match &attempt.key_pool {
            // Each keyed request is its own provider request, so the per-request fence runs
            // before every key.
            Some(pool) => {
                let tracker = Arc::clone(&self.tracker);
                match run_with_key_pool(
                    &provider,
                    pool,
                    &tracker,
                    &cancelled,
                    |error: &CaughtError| match error {
                        _ if fence_failed.get() => None,
                        CaughtError::Search(e) if e.kind == "auth" => Some(key_pool::CooldownReason::Auth),
                        CaughtError::Search(e) if e.kind == "quota" => Some(key_pool::CooldownReason::Quota),
                        _ => None,
                    },
                    |key| send(Some(key.to_owned())),
                ) {
                    Ok(result) => Ok(result),
                    Err(KeyPoolError::Failed(error)) => Err(error),
                    Err(KeyPoolError::Exhausted(reason)) => {
                        let kind = match reason {
                            key_pool::CooldownReason::Quota => "quota",
                            key_pool::CooldownReason::Auth => "auth",
                        };
                        return Err(web_search_error(kind, Some(&provider)));
                    }
                    Err(KeyPoolError::Cancelled) => return Err(web_search_error("cancelled", Some(&provider))),
                }
            }
            None => send(attempt.credential.clone()),
        };
        let result = outcome.map_err(|error| match error {
            CaughtError::Search(e) => stamp(e),
            other => normalize_web_search_error(Some(&provider), &other),
        })?;
        if cancelled() {
            return Err(web_search_error("cancelled", Some(&provider)));
        }
        // Revocation or identity drift during the request invalidates the evidence before it
        // can be published to the model or caller.
        if let Some(bound) = &existing_auth
            && !self.existing_auth_still_bound(&provider, bound)
        {
            return Err(web_search_error("auth", Some(&provider)));
        }
        if let Some(revalidate) = hooks.revalidate_after_attempt
            && !revalidate(&provider, &result)
        {
            return Err(web_search_error("unavailable", Some(&provider)));
        }
        if cancelled() {
            return Err(web_search_error("cancelled", Some(&provider)));
        }
        if let Some(on_used) = &self.on_search_used {
            on_used(&provider);
        }
        Ok(result)
    }
}

fn same_existing_auth_identity(current: &ResolvedExistingAuth, resolved: &ResolvedExistingAuth) -> bool {
    current.target_provider_id == resolved.target_provider_id
        && current.source_provider_id == resolved.source_provider_id
        && current.model_id == resolved.model_id
        && current.model_api == resolved.model_api
        && current.endpoint == resolved.endpoint
        // The redacted status cannot tell two keys for one provider/model apart, so the exact
        // main-only credential identity is compared too.
        && current.credential == resolved.credential
}

/// `beforeProviderAttempt`: the final per-request fence (budget, authority); an error refuses it.
pub type BeforeProviderAttempt<'a> = dyn Fn(&str) -> Result<(), WebSearchError> + Sync + 'a;
/// `revalidateAfterAttempt`: `false` withholds a normalized result.
pub type RevalidateAfterAttempt<'a> = dyn Fn(&str, &WebSearchResultSet) -> bool + Sync + 'a;

/// The fences one search sets around each provider request (`WebSearchSearchOptions`).
#[derive(Default, Clone, Copy)]
pub struct SearchHooks<'a> {
    /// Called immediately before a provider request is sent (each pooled key is its own
    /// request); an error refuses that request.
    pub before_provider_attempt: Option<&'a BeforeProviderAttempt<'a>>,
    /// Called after normalization, before the result is published; `false` withholds it as
    /// `unavailable`.
    pub revalidate_after_attempt: Option<&'a RevalidateAfterAttempt<'a>>,
}

impl std::fmt::Debug for SearchHooks<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchHooks")
            .field("before_provider_attempt", &self.before_provider_attempt.is_some())
            .field("revalidate_after_attempt", &self.revalidate_after_attempt.is_some())
            .finish()
    }
}
