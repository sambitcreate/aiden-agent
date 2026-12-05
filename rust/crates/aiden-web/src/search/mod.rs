//! Web Search: contracts ([`core`]), the adapter kit ([`kit`]), the Exa route ([`exa`]), the
//! settings model ([`registry`]) and the route runner ([`WebSearchService`]).
//!
//! v0.1 routes only the default anonymous Exa provider (master plan D7). Every other provider has
//! no adapter yet and answers `unavailable` (fixed mode) or is skipped (automatic mode), exactly
//! as TS treats a provider without an adapter.

pub mod core;
pub mod exa;
pub mod kit;
pub mod registry;

use std::io::Read as _;
use std::sync::Arc;
use std::time::Duration;

use self::core::{
    CaughtError, WebSearchError, WebSearchRequest, WebSearchResultSet, WebSearchRouteSnapshot,
    can_fallback_web_search_error, normalize_web_search_error, normalize_web_search_result_set,
    snapshot_web_search_route, web_search_error,
};
use self::exa::{ExaCredential, ExaMcpResponse, build_exa_mcp_request, parse_exa_mcp_response};
use self::kit::Body;
use self::registry::{CredentialMode, ProviderReadiness, RouteEntry, WebSearchSettings, web_search_route_entry_ready};
use crate::bounded::{Bounded, run_bounded};
use crate::transport::CancelProbe;

/// The tool name.
pub const WEB_SEARCH_TOOL_NAME: &str = "web_search";
/// Per-attempt time limit.
pub const WEB_SEARCH_ATTEMPT_TIMEOUT: Duration = Duration::from_millis(20_000);

/// What an adapter receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterRequest {
    /// Query.
    pub query: String,
    /// Result count.
    pub num_results: u32,
    /// Mode.
    pub credential_mode: CredentialMode,
    /// The stored key for keyed modes.
    pub credential: Option<String>,
}

/// A provider adapter. Blocking; it must bound its own I/O time.
pub trait SearchAdapter: Send + Sync {
    /// Search once.
    fn search(&self, request: &AdapterRequest) -> Result<WebSearchResultSet, CaughtError>;
}

/// The hosted Exa MCP adapter (fixed endpoint, POST, redirects refused, 256 KiB bound).
#[derive(Debug, Clone)]
pub struct ExaAdapter {
    endpoint: String,
    timeout: Duration,
}

impl Default for ExaAdapter {
    fn default() -> Self {
        Self { endpoint: exa::EXA_MCP_ENDPOINT.to_owned(), timeout: WEB_SEARCH_ATTEMPT_TIMEOUT }
    }
}

impl ExaAdapter {
    /// Tests only: point the adapter at a loopback recording of the Exa endpoint.
    #[doc(hidden)]
    pub fn with_endpoint_for_tests(endpoint: impl Into<String>) -> Self {
        Self { endpoint: endpoint.into(), timeout: WEB_SEARCH_ATTEMPT_TIMEOUT }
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
        let response = call.send(built.body.as_bytes()).map_err(|e| match e {
            ureq::Error::Timeout(_) => fail("timeout"),
            _ => fail("network"),
        })?;
        let status = f64::from(response.status().as_u16());
        let content_type =
            response.headers().get("content-type").and_then(|v| v.to_str().ok()).map(aiden_json::Value::from);
        let mut bytes = Vec::new();
        response
            .into_body()
            .as_reader()
            .take(exa::MAX_EXA_MCP_RESPONSE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| fail("network"))?;
        let parsed = parse_exa_mcp_response(
            Some(&ExaMcpResponse { status: Some(status), body: Body::Bytes(bytes), content_type }),
            f64::from(request.num_results),
        )
        .map_err(|e| fail(e.category.web_search_error_kind()))?;
        let envelope = aiden_json::json!({ "results": aiden_json::Value::Array(
            parsed.results.iter().map(|r| aiden_json::json!({ "title": r.title.as_str(), "url": r.url.as_str(), "text": r.text.as_str() })).collect()
        ) });
        normalize_web_search_result_set("exa", &envelope).map_err(CaughtError::Search)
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

/// Which adapter a route entry gets.
pub type AdapterFor = Arc<dyn Fn(&RouteEntry) -> Option<Arc<dyn SearchAdapter>> + Send + Sync>;

/// The v0.1 adapter table: anonymous Exa only.
pub fn default_adapter_for() -> AdapterFor {
    Arc::new(|entry: &RouteEntry| {
        (entry.provider_id == "exa" && entry.credential_mode == CredentialMode::Anonymous)
            .then(|| Arc::new(ExaAdapter::default()) as Arc<dyn SearchAdapter>)
    })
}

/// The route runner (port of `WebSearchService.executeRequest`/`runAttempt`).
#[derive(Clone)]
pub struct WebSearchService {
    adapter_for: AdapterFor,
    timeout: Duration,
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
        Self { adapter_for, timeout: WEB_SEARCH_ATTEMPT_TIMEOUT }
    }

    /// Set the per-attempt time limit.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Freeze settings and readiness at generation start.
    pub fn prepare(
        &self,
        settings: &WebSearchSettings,
        readiness: &dyn Fn(&str) -> ProviderReadiness,
    ) -> Result<PreparedGeneration, String> {
        let route = snapshot_web_search_route(settings)?;
        let attempts = route
            .route
            .iter()
            .map(|entry| PreparedAttempt {
                entry: entry.clone(),
                ready: web_search_route_entry_ready(
                    entry,
                    settings.config(&entry.provider_id),
                    readiness(&entry.provider_id),
                ),
                adapter: (self.adapter_for)(entry),
                credential: None,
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
            return self.run_attempt(attempt, request, cancel);
        }
        for attempt in &prepared.attempts {
            if !attempt.ready || attempt.adapter.is_none() {
                continue;
            }
            match self.run_attempt(attempt, request, cancel) {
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

    fn run_attempt(
        &self,
        attempt: &PreparedAttempt,
        request: &WebSearchRequest,
        cancel: Option<&CancelProbe>,
    ) -> Result<WebSearchResultSet, WebSearchError> {
        let provider = attempt.entry.provider_id.clone();
        let Some(adapter) = attempt.adapter.clone() else {
            return Err(web_search_error("unavailable", Some(&provider)));
        };
        let adapter_request = AdapterRequest {
            query: request.query.clone(),
            num_results: request.num_results,
            credential_mode: attempt.entry.credential_mode,
            credential: attempt.credential.clone(),
        };
        let outcome = run_bounded("aiden-web-search", self.timeout, cancel, move || adapter.search(&adapter_request));
        let result = match outcome {
            Bounded::Done(result) => result,
            Bounded::Aborted(_) => return Err(web_search_error("cancelled", Some(&provider))),
            Bounded::TimedOut => return Err(web_search_error("timeout", Some(&provider))),
            Bounded::Lost => return Err(web_search_error("unavailable", Some(&provider))),
        };
        if cancel.and_then(|c| c()).is_some() {
            return Err(web_search_error("cancelled", Some(&provider)));
        }
        result.map_err(|error| match error {
            CaughtError::Search(e) => web_search_error(e.kind, Some(&provider)),
            other => normalize_web_search_error(Some(&provider), &other),
        })
    }
}
