//! Keyed provider adapters (port of `main/services/web-search-json-adapter.ts`, the
//! `web-search-*-adapter.ts` files, `web-search-perplexity-core.ts`, `web-search-gemini-core.ts`,
//! `web-search-parallel-mcp-core.ts` and the OpenAI Responses adapter).
//!
//! Every endpoint here is one of the registry's fixed, reviewed HTTPS origins
//! (`aiden_web::search::registry`); a request whose URL leaves that origin or path fails closed
//! with `config`, exactly like TS `fixedEndpointMatches`. Requests refuse redirects, never carry
//! ambient credentials, and read at most 256 KiB; a provider key is only ever placed in a header.
//!
//! The transport is a seam ([`HttpTransport`]) so tests drive the real adapter through canned
//! responses without touching the network. [`UreqTransport`] is the production one.

use std::sync::Arc;
use std::time::Duration;

use aiden_json::{Object, Value};

use super::core::{CaughtError, WebSearchError, WebSearchResultSet, normalize_web_search_result_set, web_search_error};
use super::kit::{
    LengthUnit, bound_str, bound_text, classify_http_status_with_quota, parse_api_key, parse_media_type, parse_query,
    validate_result_url,
};
use super::registry::CredentialMode;
use super::{AdapterRequest, SearchAdapter, WEB_SEARCH_ATTEMPT_TIMEOUT};

/// Request body bound (`WEB_SEARCH_JSON_REQUEST_MAX_BYTES`).
pub const JSON_REQUEST_MAX_BYTES: usize = 8 * 1024;
/// Response bound, declared and streamed (`WEB_SEARCH_JSON_RESPONSE_MAX_BYTES`).
pub const JSON_RESPONSE_MAX_BYTES: usize = 256 * 1024;
/// Perplexity request bound.
pub const MAX_PERPLEXITY_REQUEST_BYTES: usize = 32 * 1024;
/// Perplexity response bound.
pub const MAX_PERPLEXITY_RESPONSE_BYTES: usize = 256 * 1024;
/// Perplexity result caps (bytes).
pub const MAX_PERPLEXITY_RESULT_TITLE_BYTES: usize = 512;
/// Perplexity URL cap (bytes).
pub const MAX_PERPLEXITY_RESULT_URL_BYTES: usize = 2_048;
/// Perplexity text cap (bytes).
pub const MAX_PERPLEXITY_RESULT_TEXT_BYTES: usize = 4_096;
/// Gemini request bound.
pub const MAX_GEMINI_REQUEST_BYTES: usize = 32 * 1024;
/// Gemini response bound.
pub const MAX_GEMINI_RESPONSE_BYTES: usize = 256 * 1024;
/// Gemini result caps (bytes).
pub const MAX_GEMINI_RESULT_TITLE_BYTES: usize = 512;
/// Gemini URL cap (bytes).
pub const MAX_GEMINI_RESULT_URL_BYTES: usize = 2_048;
/// Gemini text cap (bytes).
pub const MAX_GEMINI_RESULT_TEXT_BYTES: usize = 4_096;
/// Parallel MCP request bound.
pub const MAX_PARALLEL_MCP_REQUEST_BYTES: usize = 32 * 1024;
/// Parallel MCP response bound.
pub const MAX_PARALLEL_MCP_RESPONSE_BYTES: usize = 256 * 1024;
/// Parallel MCP result caps (bytes).
pub const MAX_PARALLEL_MCP_RESULT_TITLE_BYTES: usize = 512;
/// Parallel MCP URL cap (bytes).
pub const MAX_PARALLEL_MCP_RESULT_URL_BYTES: usize = 2_048;
/// Parallel MCP text cap (bytes).
pub const MAX_PARALLEL_MCP_RESULT_TEXT_BYTES: usize = 4_096;
/// OpenAI fixed endpoint.
pub const OPENAI_WEB_SEARCH_ENDPOINT: &str = "https://api.openai.com/v1/responses";
/// OpenAI model.
pub const OPENAI_WEB_SEARCH_MODEL: &str = "gpt-5.6";
/// Perplexity fixed endpoint.
pub const PERPLEXITY_ENDPOINT: &str = "https://api.perplexity.ai/chat/completions";
/// Perplexity model.
pub const PERPLEXITY_MODEL: &str = "sonar";
/// Gemini API version.
pub const GEMINI_API_VERSION: &str = "v1beta";
/// Gemini model.
pub const GEMINI_MODEL: &str = "gemini-3.6-flash";
/// Gemini fixed endpoint.
pub const GEMINI_API_ENDPOINT: &str =
    "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.6-flash:generateContent";
/// Parallel MCP fixed endpoint.
pub const PARALLEL_MCP_ENDPOINT: &str = "https://search.parallel.ai/mcp";
/// Parallel MCP tool name.
pub const PARALLEL_MCP_TOOL: &str = "web_search";
/// Brave origin.
pub const BRAVE_WEB_SEARCH_ORIGIN: &str = "https://api.search.brave.com";
/// Brave endpoint.
pub const BRAVE_WEB_SEARCH_ENDPOINT: &str = "https://api.search.brave.com/res/v1/web/search";
/// Brave query cap (code points).
pub const BRAVE_WEB_SEARCH_QUERY_MAX_CHARS: usize = 400;
/// Brave query word cap.
pub const BRAVE_WEB_SEARCH_QUERY_MAX_WORDS: usize = 50;
/// Tavily origin.
pub const TAVILY_WEB_SEARCH_ORIGIN: &str = "https://api.tavily.com";
/// Tavily endpoint.
pub const TAVILY_WEB_SEARCH_ENDPOINT: &str = "https://api.tavily.com/search";
/// Kagi endpoint.
pub const KAGI_WEB_SEARCH_ENDPOINT: &str = "https://kagi.com/api/v1/search";
/// Ollama Cloud endpoint.
pub const OLLAMA_CLOUD_WEB_SEARCH_ENDPOINT: &str = "https://ollama.com/api/web_search";
/// Serper endpoint.
pub const SERPER_WEB_SEARCH_ENDPOINT: &str = "https://google.serper.dev/search";
/// Jina endpoint (a directory URL; the query is path-encoded).
pub const JINA_WEB_SEARCH_ENDPOINT: &str = "https://s.jina.ai/";
/// TinyFish endpoint (query in the URL).
pub const TINYFISH_WEB_SEARCH_ENDPOINT: &str = "https://api.search.tinyfish.ai";
/// Search1API endpoint.
pub const SEARCH1API_WEB_SEARCH_ENDPOINT: &str = "https://api.search1api.com/search";
/// Parallel endpoint.
pub const PARALLEL_WEB_SEARCH_ENDPOINT: &str = "https://api.parallel.ai/v1/search";
/// SERPdive endpoint.
pub const SERPDIVE_WEB_SEARCH_ENDPOINT: &str = "https://api.serpdive.com/v1/search";
/// SERPdive query cap (code points).
pub const SERPDIVE_WEB_SEARCH_QUERY_MAX_CHARS: usize = 300;
/// SERPdive model.
pub const SERPDIVE_WEB_SEARCH_MODEL: &str = "krill";
/// XCrawl endpoint.
pub const XCRAWL_WEB_SEARCH_ENDPOINT: &str = "https://run.xcrawl.com/v1/search";
/// Valyu endpoint.
pub const VALYU_WEB_SEARCH_ENDPOINT: &str = "https://api.valyu.ai/v1/search";
/// AnySearch endpoint. Its exact success envelope is not yet confirmed by immutable primary
/// response evidence, so it stays out of the release adapter map (`WEB_SEARCH_WAVE4_BATCH_B_HELD`).
pub const ANYSEARCH_WEB_SEARCH_ENDPOINT: &str = "https://api.anysearch.com/v1/search";

/// One JSON-transport provider definition: the reviewed fixed endpoint and its policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonProvider {
    /// The registry id.
    pub id: &'static str,
    /// The reviewed fixed endpoint.
    pub endpoint: &'static str,
    /// `allowQuery`: a request may carry a query string.
    pub allow_query: bool,
    /// `allowOriginScopedPath`: a request may address a path beneath the endpoint.
    pub allow_origin_scoped_path: bool,
    /// Provider-specific quota statuses in addition to 429.
    pub quota_statuses: &'static [u16],
}

/// The providers whose reviewed contract is a JSON request (registry release map order).
pub const JSON_PROVIDERS: [JsonProvider; 12] = [
    JsonProvider {
        id: "brave",
        endpoint: BRAVE_WEB_SEARCH_ENDPOINT,
        allow_query: true,
        allow_origin_scoped_path: false,
        quota_statuses: &[],
    },
    JsonProvider {
        id: "tavily",
        endpoint: TAVILY_WEB_SEARCH_ENDPOINT,
        allow_query: false,
        allow_origin_scoped_path: false,
        quota_statuses: &[432, 433],
    },
    JsonProvider {
        id: "jina",
        endpoint: JINA_WEB_SEARCH_ENDPOINT,
        allow_query: true,
        allow_origin_scoped_path: true,
        quota_statuses: &[402],
    },
    JsonProvider {
        id: "tinyfish",
        endpoint: TINYFISH_WEB_SEARCH_ENDPOINT,
        allow_query: true,
        allow_origin_scoped_path: false,
        quota_statuses: &[402],
    },
    JsonProvider {
        id: "search1api",
        endpoint: SEARCH1API_WEB_SEARCH_ENDPOINT,
        allow_query: false,
        allow_origin_scoped_path: false,
        quota_statuses: &[402],
    },
    JsonProvider {
        id: "parallel",
        endpoint: PARALLEL_WEB_SEARCH_ENDPOINT,
        allow_query: false,
        allow_origin_scoped_path: false,
        quota_statuses: &[],
    },
    JsonProvider {
        id: "kagi",
        endpoint: KAGI_WEB_SEARCH_ENDPOINT,
        allow_query: false,
        allow_origin_scoped_path: false,
        quota_statuses: &[],
    },
    JsonProvider {
        id: "ollama",
        endpoint: OLLAMA_CLOUD_WEB_SEARCH_ENDPOINT,
        allow_query: false,
        allow_origin_scoped_path: false,
        quota_statuses: &[],
    },
    JsonProvider {
        id: "serper",
        endpoint: SERPER_WEB_SEARCH_ENDPOINT,
        allow_query: false,
        allow_origin_scoped_path: false,
        quota_statuses: &[],
    },
    JsonProvider {
        id: "serpdive",
        endpoint: SERPDIVE_WEB_SEARCH_ENDPOINT,
        allow_query: false,
        allow_origin_scoped_path: false,
        quota_statuses: &[],
    },
    JsonProvider {
        id: "xcrawl",
        endpoint: XCRAWL_WEB_SEARCH_ENDPOINT,
        allow_query: false,
        allow_origin_scoped_path: false,
        quota_statuses: &[402],
    },
    JsonProvider {
        id: "valyu",
        endpoint: VALYU_WEB_SEARCH_ENDPOINT,
        allow_query: false,
        allow_origin_scoped_path: false,
        quota_statuses: &[402],
    },
];

/// The JSON provider definition for `id`.
pub fn json_provider(id: &str) -> Option<&'static JsonProvider> {
    JSON_PROVIDERS.iter().find(|p| p.id == id)
}

/// `WebSearchFetch`'s request half: method, URL, headers and optional body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    /// Absolute URL (fixed origin).
    pub url: String,
    /// `GET` or `POST`.
    pub method: &'static str,
    /// Headers in order.
    pub headers: Vec<(String, String)>,
    /// JSON body for POST.
    pub body: Option<String>,
}

impl HttpRequest {
    /// A header by name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// A transport failure, classified the way TS `isRedirectTransportFailure` and AbortSignal do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportError {
    /// The request could not be sent (DNS, TLS, socket).
    Network,
    /// The per-attempt deadline expired.
    Timeout,
    /// A redirect was refused.
    Redirect,
    /// The caller aborted.
    Cancelled,
}

/// What one response carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// HTTP status.
    pub status: u16,
    /// Raw body bytes (at most the caller's bound plus one byte).
    pub body: Vec<u8>,
    /// `content-type` header as sent.
    pub content_type: Option<String>,
}

/// The network seam. Production uses [`UreqTransport`]; tests inject canned responses.
pub trait HttpTransport: Send + Sync {
    /// Send one request and read the body up to [`JSON_RESPONSE_MAX_BYTES`].
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError>;
}

/// The production transport: no redirects, no ambient credentials, the attempt deadline.
#[derive(Debug, Clone)]
pub struct UreqTransport {
    timeout: Duration,
}

impl Default for UreqTransport {
    fn default() -> Self {
        Self { timeout: WEB_SEARCH_ATTEMPT_TIMEOUT }
    }
}

impl UreqTransport {
    /// A transport with an explicit deadline.
    pub fn with_timeout(timeout: Duration) -> Self {
        Self { timeout }
    }
}

impl HttpTransport for UreqTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
        let config = aiden_net_trust::agent_config_for(&request.url)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(self.timeout))
            .build();
        let agent = ureq::Agent::new_with_config(config);
        let result = if request.method == "GET" {
            let mut call = agent.get(&request.url);
            for (name, value) in &request.headers {
                call = call.header(name.as_str(), value);
            }
            call.call()
        } else {
            let mut call = agent.post(&request.url);
            for (name, value) in &request.headers {
                call = call.header(name.as_str(), value);
            }
            call.send(request.body.as_deref().unwrap_or_default().as_bytes())
        };
        let response = result.map_err(|error| match error {
            ureq::Error::Timeout(_) => TransportError::Timeout,
            ureq::Error::RedirectFailed => TransportError::Redirect,
            _ => TransportError::Network,
        })?;
        let status = response.status().as_u16();
        let content_type = response.headers().get("content-type").and_then(|v| v.to_str().ok()).map(str::to_owned);
        if status >= 400 {
            // Non-2xx responses (such as HTTP 429 quota errors) discard their body on a detached
            // cleanup thread so a stalled upstream body never blocks error settlement or fallback.
            drop(std::thread::Builder::new().name("aiden-web-discard".into()).spawn(move || drop(response)));
            return Ok(HttpResponse { status, body: Vec::new(), content_type });
        }
        let declared_too_large = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .is_some_and(|len| len > JSON_RESPONSE_MAX_BYTES as u64);
        if declared_too_large {
            drop(std::thread::Builder::new().name("aiden-web-discard".into()).spawn(move || drop(response)));
            return Ok(HttpResponse { status, body: vec![0; JSON_RESPONSE_MAX_BYTES + 1], content_type });
        }
        let mut body = Vec::new();
        use std::io::Read as _;
        response
            .into_body()
            .as_reader()
            .take(JSON_RESPONSE_MAX_BYTES as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|_| TransportError::Network)?;
        Ok(HttpResponse { status, body, content_type })
    }
}

/// `WebSearchResolvedExistingAuth`: the main-only provider binding re-verified before I/O.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedExistingAuth {
    /// The provider this binding activates.
    pub target_provider_id: String,
    /// The chat provider whose credential it is.
    pub source_provider_id: String,
    /// The bound model.
    pub model_id: String,
    /// The bound model API.
    pub model_api: String,
    /// The bound endpoint.
    pub endpoint: String,
    /// The exact credential identity.
    pub credential: String,
    /// The provider's request headers.
    pub headers: Vec<(String, String)>,
}

/// One adapter that can run any shipped provider through the shared transport policy.
pub struct ProviderAdapter {
    provider_id: String,
    transport: Arc<dyn HttpTransport>,
}

impl std::fmt::Debug for ProviderAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderAdapter").field("provider_id", &self.provider_id).finish_non_exhaustive()
    }
}

impl ProviderAdapter {
    /// An adapter for one provider over a transport.
    pub fn new(provider_id: &str, transport: Arc<dyn HttpTransport>) -> Self {
        Self { provider_id: provider_id.to_owned(), transport }
    }
}

impl SearchAdapter for ProviderAdapter {
    fn search(&self, request: &AdapterRequest) -> Result<WebSearchResultSet, CaughtError> {
        let built = if json_provider(&self.provider_id).is_some() {
            build_json_request(&self.provider_id, request)
        } else {
            build_core_request(&self.provider_id, request)
        };
        let built = built.map_err(CaughtError::Search)?;
        let response = match self.transport.send(&built) {
            Ok(response) => response,
            Err(TransportError::Cancelled) => {
                return Err(CaughtError::Search(web_search_error("cancelled", Some(&self.provider_id))));
            }
            Err(TransportError::Timeout) => {
                return Err(CaughtError::Search(web_search_error("timeout", Some(&self.provider_id))));
            }
            Err(TransportError::Redirect) => {
                return Err(CaughtError::Search(web_search_error("config", Some(&self.provider_id))));
            }
            Err(TransportError::Network) => {
                return Err(CaughtError::Search(web_search_error("network", Some(&self.provider_id))));
            }
        };
        parse_response(&self.provider_id, &response, request.num_results).map_err(CaughtError::Search)
    }
}

/// `encodeURIComponent`.
fn encode_uri_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `URLSearchParams`-compatible query append: spaces become `+`.
fn with_query(base: &str, pairs: &[(&str, &str)]) -> String {
    let Ok(mut url) = url::Url::parse(base) else { return base.to_owned() };
    {
        let mut query = url.query_pairs_mut();
        for (name, value) in pairs {
            query.append_pair(name, value);
        }
    }
    url.to_string()
}

/// `fixedEndpointMatches`: a request may not leave the reviewed https origin/path policy.
pub fn fixed_endpoint_matches(
    endpoint: &str,
    request_url: &str,
    allow_query: bool,
    allow_origin_scoped_path: bool,
) -> bool {
    let (Ok(expected), Ok(actual)) = (url::Url::parse(endpoint), url::Url::parse(request_url)) else {
        return false;
    };
    let base_path =
        if expected.path().ends_with('/') { expected.path().to_owned() } else { format!("{}/", expected.path()) };
    let path_matches = if allow_origin_scoped_path {
        actual.path() == expected.path() || actual.path().starts_with(&base_path)
    } else {
        actual.path() == expected.path()
    };
    expected.scheme() == "https"
        && expected.username().is_empty()
        && expected.password().is_none()
        && expected.query().is_none()
        && expected.fragment().is_none()
        && actual.scheme() == expected.scheme()
        && actual.origin() == expected.origin()
        && path_matches
        && actual.username().is_empty()
        && actual.password().is_none()
        && actual.fragment().is_none()
        && (allow_query || actual.query() == expected.query())
}

/// `normalizeWebSearchJsonInput` at the adapter boundary.
fn normalize_input(provider_id: &str, request: &AdapterRequest) -> Result<(String, u32), WebSearchError> {
    let invalid = || web_search_error("invalid-request", Some(provider_id));
    let query = parse_query(&request.query).ok_or_else(invalid)?;
    if request.query.len() > 8_192 {
        return Err(invalid());
    }
    if !(1..=10).contains(&request.num_results) {
        return Err(invalid());
    }
    Ok((query, request.num_results))
}

/// `requireWebSearchApiKey`: `auth` unless the mode is api-key and the key is usable.
fn require_api_key(provider_id: &str, request: &AdapterRequest) -> Result<String, WebSearchError> {
    if request.credential_mode != CredentialMode::ApiKey {
        return Err(web_search_error("auth", Some(provider_id)));
    }
    parse_api_key(request.credential.as_deref()).ok_or_else(|| web_search_error("auth", Some(provider_id)))
}

fn post_json(url: &str, headers: Vec<(&'static str, String)>, body: Value) -> HttpRequest {
    let mut all: Vec<(String, String)> = headers.into_iter().map(|(name, value)| (name.to_owned(), value)).collect();
    all.push(("Content-Type".to_owned(), "application/json".to_owned()));
    HttpRequest { url: url.to_owned(), method: "POST", headers: all, body: Some(aiden_json::to_string(&body)) }
}

fn get(url: &str, headers: Vec<(&'static str, String)>) -> HttpRequest {
    HttpRequest {
        url: url.to_owned(),
        method: "GET",
        headers: headers.into_iter().map(|(name, value)| (name.to_owned(), value)).collect(),
        body: None,
    }
}

fn bearer(provider_id: &str, request: &AdapterRequest) -> Result<String, WebSearchError> {
    Ok(format!("Bearer {}", require_api_key(provider_id, request)?))
}

/// `codePointLength`.
fn code_point_length(value: &str) -> usize {
    value.chars().count()
}

/// Build the request for one JSON-transport provider (`build<Provider>WebSearchRequest`).
pub fn build_json_request(provider_id: &str, request: &AdapterRequest) -> Result<HttpRequest, WebSearchError> {
    let provider = json_provider(provider_id).ok_or_else(|| web_search_error("unavailable", Some(provider_id)))?;
    let (query, num_results) = normalize_input(provider_id, request)?;
    let built = match provider_id {
        "brave" => {
            let key = require_api_key(provider_id, request)?;
            if code_point_length(&query) > BRAVE_WEB_SEARCH_QUERY_MAX_CHARS
                // `query.split(/\s+/u)`: a run of whitespace separates two words, never more.
                || query.split(crate::is_js_whitespace).filter(|word| !word.is_empty()).count()
                    > BRAVE_WEB_SEARCH_QUERY_MAX_WORDS
            {
                return Err(web_search_error("invalid-request", Some(provider_id)));
            }
            get(
                &with_query(provider.endpoint, &[("q", &query), ("count", &num_results.to_string())]),
                vec![("Accept", "application/json".to_owned()), ("X-Subscription-Token", key)],
            )
        }
        "tavily" => {
            let authorization = bearer(provider_id, request)?;
            post_json(
                provider.endpoint,
                vec![("Accept", "application/json".to_owned()), ("Authorization", authorization)],
                aiden_json::json!({ "query": query, "search_depth": "basic", "max_results": num_results }),
            )
        }
        "kagi" => {
            let authorization = bearer(provider_id, request)?;
            post_json(
                provider.endpoint,
                vec![("Accept", "application/json".to_owned()), ("Authorization", authorization)],
                aiden_json::json!({ "query": query, "limit": num_results }),
            )
        }
        "ollama" => {
            let authorization = bearer(provider_id, request)?;
            post_json(
                provider.endpoint,
                vec![("Accept", "application/json".to_owned()), ("Authorization", authorization)],
                aiden_json::json!({ "query": query, "max_results": num_results }),
            )
        }
        "serper" => {
            let key = require_api_key(provider_id, request)?;
            post_json(
                provider.endpoint,
                vec![("Accept", "application/json".to_owned()), ("X-API-KEY", key)],
                aiden_json::json!({ "q": query, "num": num_results }),
            )
        }
        "jina" => {
            let authorization = bearer(provider_id, request)?;
            let Ok(base) = url::Url::parse(provider.endpoint) else {
                return Err(web_search_error("config", Some(provider_id)));
            };
            let Ok(mut url) = base.join(&encode_uri_component(&query)) else {
                return Err(web_search_error("invalid-request", Some(provider_id)));
            };
            url.query_pairs_mut().append_pair("count", &num_results.to_string());
            get(
                url.as_str(),
                vec![
                    ("Accept", "application/json".to_owned()),
                    ("Authorization", authorization),
                    ("X-Respond-With", "no-content".to_owned()),
                    ("X-Retain-Images", "none".to_owned()),
                ],
            )
        }
        "tinyfish" => {
            let key = require_api_key(provider_id, request)?;
            get(
                &with_query(provider.endpoint, &[("query", &query)]),
                vec![("Accept", "application/json".to_owned()), ("X-API-Key", key)],
            )
        }
        "search1api" => {
            let key = require_api_key(provider_id, request)?;
            post_json(
                provider.endpoint,
                vec![("Accept", "application/json".to_owned()), ("Authorization", format!("Bearer {key}"))],
                aiden_json::json!({ "query": query, "max_results": num_results, "crawl_results": 0 }),
            )
        }
        "parallel" => {
            let key = require_api_key(provider_id, request)?;
            post_json(
                provider.endpoint,
                vec![("Accept", "application/json".to_owned()), ("x-api-key", key)],
                aiden_json::json!({
                    "objective": query,
                    "search_queries": [query],
                    "advanced_settings": { "max_results": num_results },
                }),
            )
        }
        "serpdive" => {
            if code_point_length(&query) > SERPDIVE_WEB_SEARCH_QUERY_MAX_CHARS {
                return Err(web_search_error("invalid-request", Some(provider_id)));
            }
            let authorization = bearer(provider_id, request)?;
            post_json(
                provider.endpoint,
                vec![("Accept", "application/json".to_owned()), ("Authorization", authorization)],
                aiden_json::json!({ "query": query, "model": SERPDIVE_WEB_SEARCH_MODEL, "max_results": num_results }),
            )
        }
        "xcrawl" => {
            let authorization = bearer(provider_id, request)?;
            post_json(
                provider.endpoint,
                vec![("Accept", "application/json".to_owned()), ("Authorization", authorization)],
                aiden_json::json!({ "query": query, "limit": num_results }),
            )
        }
        "valyu" => {
            let key = require_api_key(provider_id, request)?;
            post_json(
                provider.endpoint,
                vec![("Accept", "application/json".to_owned()), ("X-API-Key", key)],
                aiden_json::json!({ "query": query, "max_num_results": num_results, "search_type": "web" }),
            )
        }
        _ => return Err(web_search_error("unavailable", Some(provider_id))),
    };
    if let Some(body) = &built.body
        && body.len() > JSON_REQUEST_MAX_BYTES
    {
        return Err(web_search_error("invalid-request", Some(provider_id)));
    }
    if !fixed_endpoint_matches(provider.endpoint, &built.url, provider.allow_query, provider.allow_origin_scoped_path) {
        return Err(web_search_error("config", Some(provider_id)));
    }
    Ok(built)
}

/// `buildAnySearchWebSearchRequest`: the held AnySearch contract, anonymous or API-key.
pub fn build_anysearch_request(request: &AdapterRequest) -> Result<HttpRequest, WebSearchError> {
    let (query, num_results) = normalize_input("anysearch", request)?;
    let mut headers = vec![("Accept", "application/json".to_owned())];
    match request.credential_mode {
        CredentialMode::Anonymous => {}
        CredentialMode::ApiKey => {
            let key = require_api_key("anysearch", request)?;
            headers.push(("Authorization", format!("Bearer {key}")));
        }
        _ => return Err(web_search_error("auth", Some("anysearch"))),
    }
    Ok(post_json(
        ANYSEARCH_WEB_SEARCH_ENDPOINT,
        headers,
        aiden_json::json!({ "query": query, "max_results": num_results }),
    ))
}

/// `parseAnySearchWebSearchResponse`.
pub fn parse_anysearch_payload(
    body: &[u8],
    content_type: Option<&str>,
    maximum_results: usize,
) -> Result<Value, WebSearchError> {
    let invalid = || web_search_error("invalid-response", Some("anysearch"));
    let payload = decode_json_body(body, content_type).map_err(|_| invalid())?;
    let o = payload.as_object().ok_or_else(invalid)?;
    if o.get("code").and_then(Value::as_f64) != Some(0.0) {
        return Err(invalid());
    }
    let data = o.get("data").and_then(Value::as_object).ok_or_else(invalid)?;
    let items = data.get("results").and_then(Value::as_array).ok_or_else(invalid)?;
    if !data.get("metadata").is_some_and(Value::is_object) {
        return Err(invalid());
    }
    let results = collect_unique_results(
        items,
        maximum_results,
        |item, _| {
            let title = field(item, &["title"]).filter(|t| t.as_str().is_some())?.clone();
            let text = field(item, &["snippet"]).filter(|t| t.as_str().is_some())?.clone();
            if let Some(content) = field(item, &["content"])
                && !matches!(content, Value::Null)
                && content.as_str().is_none()
            {
                return None;
            }
            Some((title, text))
        },
        item_url,
    );
    Ok(aiden_json::json!({ "results": results }))
}

/// Build the request for one core (non-JSON-transport) provider.
pub fn build_core_request(provider_id: &str, request: &AdapterRequest) -> Result<HttpRequest, WebSearchError> {
    match provider_id {
        "openai" => build_openai_request(request),
        "perplexity" => build_perplexity_request(request),
        "gemini" => build_gemini_request(request),
        "parallel-mcp" => build_parallel_mcp_request(request),
        _ => Err(web_search_error("unavailable", Some(provider_id))),
    }
}

pub fn build_openai_request(request: &AdapterRequest) -> Result<HttpRequest, WebSearchError> {
    let (query, _) = normalize_input("openai", request)?;
    let bound = match request.credential_mode {
        CredentialMode::ExistingProviderAuth => Some(verified_openai_auth(request.existing_auth.as_ref())?),
        CredentialMode::ApiKey if request.existing_auth.is_none() => None,
        _ => return Err(web_search_error("config", Some("openai"))),
    };
    let api_key = match &bound {
        Some(bound) => bound.api_key.clone(),
        None => require_api_key("openai", request)?,
    };
    let model = bound.as_ref().map_or(OPENAI_WEB_SEARCH_MODEL, |b| b.model_id.as_str());
    let body = aiden_json::json!({
        "model": model,
        "tools": [{ "type": "web_search" }],
        "input": query,
        "include": ["web_search_call.action.sources"],
        "store": false,
    });
    let mut headers: Vec<(String, String)> = vec![
        ("Accept".to_owned(), "application/json".to_owned()),
        ("Authorization".to_owned(), format!("Bearer {api_key}")),
    ];
    if let Some(bound) = &bound {
        headers = bound.headers.clone();
    }
    let mut all = headers;
    if !all.iter().any(|(name, _)| name.eq_ignore_ascii_case("content-type")) {
        all.push(("Content-Type".to_owned(), "application/json".to_owned()));
    }
    let built = HttpRequest {
        url: OPENAI_WEB_SEARCH_ENDPOINT.to_owned(),
        method: "POST",
        headers: all,
        body: Some(aiden_json::to_string(&body)),
    };
    if built.body.as_ref().is_some_and(|b| b.len() > JSON_REQUEST_MAX_BYTES) {
        return Err(web_search_error("invalid-request", Some("openai")));
    }
    Ok(built)
}

struct VerifiedOpenAiAuth {
    model_id: String,
    api_key: String,
    headers: Vec<(String, String)>,
}

fn verified_openai_auth(value: Option<&ResolvedExistingAuth>) -> Result<VerifiedOpenAiAuth, WebSearchError> {
    let config = || web_search_error("config", Some("openai"));
    let Some(value) = value else { return Err(config()) };
    if value.target_provider_id != "openai"
        || value.source_provider_id != "openai"
        || value.model_api != "openai-responses"
        || value.endpoint != OPENAI_WEB_SEARCH_ENDPOINT
    {
        return Err(config());
    }
    let api_key = parse_api_key(Some(&value.credential)).ok_or_else(|| web_search_error("auth", Some("openai")))?;
    let mut names: Vec<&str> = value.headers.iter().map(|(n, _)| n.as_str()).collect();
    names.sort_unstable();
    let authorization = format!("Bearer {api_key}");
    let header = |name: &str| value.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
    if names != ["Accept", "Authorization", "Content-Type"]
        || header("Accept") != Some("application/json")
        || header("Authorization") != Some(authorization.as_str())
        || header("Content-Type") != Some("application/json")
    {
        return Err(config());
    }
    let model = value.model_id.trim();
    if model.is_empty() || model.chars().any(super::kit::is_cc) || model.chars().count() > 256 || model.len() > 1_024 {
        return Err(config());
    }
    Ok(VerifiedOpenAiAuth { model_id: model.to_owned(), api_key, headers: value.headers.clone() })
}

fn build_perplexity_request(request: &AdapterRequest) -> Result<HttpRequest, WebSearchError> {
    let (query, _) = normalize_input("perplexity", request)?;
    let authorization = bearer("perplexity", request)?;
    let built = post_json(
        PERPLEXITY_ENDPOINT,
        vec![("Accept", "application/json".to_owned()), ("Authorization", authorization)],
        aiden_json::json!({
            "model": PERPLEXITY_MODEL,
            "messages": [{ "role": "user", "content": query }],
            "max_tokens": 1_024,
            "return_related_questions": false,
        }),
    );
    if built.body.as_ref().is_some_and(|b| b.len() > MAX_PERPLEXITY_REQUEST_BYTES) {
        return Err(web_search_error("invalid-request", Some("perplexity")));
    }
    Ok(built)
}

fn build_gemini_request(request: &AdapterRequest) -> Result<HttpRequest, WebSearchError> {
    let (query, _) = normalize_input("gemini", request)?;
    let key = require_api_key("gemini", request)?;
    let built = post_json(
        GEMINI_API_ENDPOINT,
        vec![("Accept", "application/json".to_owned()), ("x-goog-api-key", key)],
        aiden_json::json!({
            "contents": [{ "role": "user", "parts": [{ "text": query }] }],
            "tools": [{ "google_search": {} }],
        }),
    );
    if built.body.as_ref().is_some_and(|b| b.len() > MAX_GEMINI_REQUEST_BYTES) {
        return Err(web_search_error("invalid-request", Some("gemini")));
    }
    Ok(built)
}

fn build_parallel_mcp_request(request: &AdapterRequest) -> Result<HttpRequest, WebSearchError> {
    let (query, _) = normalize_input("parallel-mcp", request)?;
    let mut headers = vec![
        ("Accept", "application/json, text/event-stream".to_owned()),
        ("Content-Type", "application/json".to_owned()),
    ];
    match request.credential_mode {
        CredentialMode::Anonymous => {}
        CredentialMode::ApiKey => {
            let key = parse_api_key(request.credential.as_deref())
                .ok_or_else(|| web_search_error("auth", Some("parallel-mcp")))?;
            headers.push(("Authorization", format!("Bearer {key}")));
        }
        _ => return Err(web_search_error("auth", Some("parallel-mcp"))),
    }
    let body = aiden_json::to_string(&aiden_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": PARALLEL_MCP_TOOL, "arguments": { "objective": query, "search_queries": [query] } }
    }));
    if body.len() > MAX_PARALLEL_MCP_REQUEST_BYTES {
        return Err(web_search_error("invalid-request", Some("parallel-mcp")));
    }
    Ok(HttpRequest {
        url: PARALLEL_MCP_ENDPOINT.to_owned(),
        method: "POST",
        headers: headers.into_iter().map(|(name, value)| (name.to_owned(), value)).collect(),
        body: Some(body),
    })
}

/// Parse a response into the normalized result set (`runCoreAdapterSearch`'s tail and
/// `createWebSearchJsonAdapter`'s tail).
pub fn parse_response(
    provider_id: &str,
    response: &HttpResponse,
    num_results: u32,
) -> Result<WebSearchResultSet, WebSearchError> {
    let invalid_response = || web_search_error("invalid-response", Some(provider_id));
    if !(1..=10).contains(&num_results) {
        return Err(web_search_error("invalid-request", Some(provider_id)));
    }
    let max = num_results as usize;
    let status = f64::from(response.status);
    let json = json_provider(provider_id);
    let quota = json.map(|p| p.quota_statuses).unwrap_or(&[]);
    if !(200.0..300.0).contains(&status) {
        let category = if json.is_some() {
            classify_http_status_with_quota(Some(status), quota)
        } else {
            classify_http_status_with_quota(Some(status), &[])
        };
        return Err(web_search_error(category.web_search_error_kind(), Some(provider_id)));
    }
    let bound = match provider_id {
        "perplexity" => MAX_PERPLEXITY_RESPONSE_BYTES,
        "gemini" => MAX_GEMINI_RESPONSE_BYTES,
        "parallel-mcp" => MAX_PARALLEL_MCP_RESPONSE_BYTES,
        _ => JSON_RESPONSE_MAX_BYTES,
    };
    if response.body.len() > bound {
        return Err(invalid_response());
    }
    let envelope = match provider_id {
        "openai" => parse_openai_payload(&response.body, response.content_type.as_deref(), max)?,
        "perplexity" => parse_perplexity_payload(&response.body, response.content_type.as_deref(), max)?,
        "gemini" => parse_gemini_payload(&response.body, response.content_type.as_deref(), max)?,
        "parallel-mcp" => parse_parallel_mcp_payload(&response.body, response.content_type.as_deref(), max)?,
        other => parse_json_payload(other, &response.body, response.content_type.as_deref(), max)?,
    };
    normalize_web_search_result_set(provider_id, &envelope).map_err(|_| invalid_response())
}

fn media_type(content_type: Option<&str>) -> Option<String> {
    let value = Value::from(content_type?);
    parse_media_type(Some(&value))
}

fn decode_json_body(body: &[u8], content_type: Option<&str>) -> Result<Value, ()> {
    let media = media_type(content_type);
    if media.as_deref().is_some_and(|m| m != "application/json" && !m.ends_with("+json")) {
        return Err(());
    }
    let text = std::str::from_utf8(body).map_err(|_| ())?;
    aiden_json::parse(text).map_err(|_| ())
}

/// `normalizeWebSearchSourceUrl`: a credential-free HTTP(S) URL, canonicalized.
fn normalize_source_url(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    if s.chars().any(super::kit::is_cc) {
        return None;
    }
    let trimmed = crate::js_trim(s);
    if trimmed.is_empty() {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    Some(parsed.to_string())
}

fn field<'a>(item: &'a Value, names: &[&str]) -> Option<&'a Value> {
    let o = item.as_object()?;
    names.iter().find_map(|name| o.get(name))
}

/// `collectUniqueWebSearchResults`: normalize the URL, dedupe in order, cap.
pub fn collect_unique_results(
    items: &[Value],
    maximum_results: usize,
    map_item: impl Fn(&Value, &str) -> Option<(Value, Value)>,
    select_url: impl Fn(&Value) -> Option<&Value>,
) -> Vec<Value> {
    if !(1..=10).contains(&maximum_results) {
        return Vec::new();
    }
    let mut results: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for item in items {
        if !item.is_object() {
            continue;
        }
        let Some(url) = select_url(item).and_then(|v| normalize_source_url(Some(v))) else { continue };
        if seen.contains(&url) {
            continue;
        }
        let Some((title, text)) = map_item(item, &url) else { continue };
        seen.push(url.clone());
        let mut o = Object::new();
        if !matches!(title, Value::Null) {
            o.insert("title", title);
        }
        o.insert("url", Value::from(url.as_str()));
        if !matches!(text, Value::Null) {
            o.insert("text", text);
        }
        results.push(Value::Object(o));
        if results.len() >= maximum_results {
            break;
        }
    }
    results
}

fn item_text(item: &Value, names: &[&str]) -> Value {
    field(item, names).cloned().unwrap_or(Value::Null)
}

fn item_url(item: &Value) -> Option<&Value> {
    item.as_object()?.get("url")
}

pub fn parse_json_payload(
    provider_id: &str,
    body: &[u8],
    content_type: Option<&str>,
    maximum_results: usize,
) -> Result<Value, WebSearchError> {
    let invalid = || web_search_error("invalid-response", Some(provider_id));
    let payload = decode_json_body(body, content_type).map_err(|_| invalid())?;
    let results = match provider_id {
        "brave" => {
            let Some(web) = payload.as_object().and_then(|o| o.get("web")) else { return Err(invalid()) };
            if web == &Value::Null {
                Vec::new()
            } else {
                let items =
                    web.as_object().and_then(|o| o.get("results")).and_then(Value::as_array).ok_or_else(invalid)?;
                collect_unique_results(
                    items,
                    maximum_results,
                    |item, _| Some((item_text(item, &["title"]), item_text(item, &["description", "snippet"]))),
                    item_url,
                )
            }
        }
        "tavily" => {
            let items =
                payload.as_object().and_then(|o| o.get("results")).and_then(Value::as_array).ok_or_else(invalid)?;
            collect_unique_results(
                items,
                maximum_results,
                |item, _| Some((item_text(item, &["title"]), item_text(item, &["content", "raw_content"]))),
                item_url,
            )
        }
        "kagi" => {
            let items = payload
                .as_object()
                .and_then(|o| o.get("data"))
                .and_then(|d| d.as_object())
                .and_then(|d| d.get("search"))
                .and_then(Value::as_array)
                .ok_or_else(invalid)?;
            collect_unique_results(
                items,
                maximum_results,
                |item, _| Some((item_text(item, &["title"]), item_text(item, &["snippet"]))),
                item_url,
            )
        }
        "ollama" => {
            let items =
                payload.as_object().and_then(|o| o.get("results")).and_then(Value::as_array).ok_or_else(invalid)?;
            collect_unique_results(
                items,
                maximum_results,
                |item, _| Some((item_text(item, &["title"]), item_text(item, &["content"]))),
                item_url,
            )
        }
        "serper" => {
            let items =
                payload.as_object().and_then(|o| o.get("organic")).and_then(Value::as_array).ok_or_else(invalid)?;
            collect_unique_results(
                items,
                maximum_results,
                |item, _| Some((item_text(item, &["title"]), item_text(item, &["snippet"]))),
                |item| item.as_object()?.get("link"),
            )
        }
        "jina" => {
            let items = if let Some(array) = payload.as_array() {
                array
            } else {
                let o = payload.as_object().ok_or_else(invalid)?;
                if let Some(code) = o.get("code") {
                    let Some(code) = code.as_f64() else { return Err(invalid()) };
                    if code.fract() != 0.0 || code.abs() > 9_007_199_254_740_991.0 {
                        return Err(invalid());
                    }
                    if code != 200.0 {
                        let category = super::kit::classify_http_status_with_quota(Some(code), &[402]);
                        return Err(web_search_error(category.web_search_error_kind(), Some("jina")));
                    }
                }
                o.get("data").and_then(Value::as_array).ok_or_else(invalid)?
            };
            collect_unique_results(
                items,
                maximum_results,
                |item, _| Some((item_text(item, &["title"]), item_text(item, &["description", "content"]))),
                item_url,
            )
        }
        "tinyfish" => {
            let items =
                payload.as_object().and_then(|o| o.get("results")).and_then(Value::as_array).ok_or_else(invalid)?;
            collect_unique_results(
                items,
                maximum_results,
                |item, _| Some((item_text(item, &["title"]), item_text(item, &["snippet"]))),
                item_url,
            )
        }
        "search1api" => {
            let items =
                payload.as_object().and_then(|o| o.get("results")).and_then(Value::as_array).ok_or_else(invalid)?;
            collect_unique_results(
                items,
                maximum_results,
                |item, _| Some((item_text(item, &["title"]), item_text(item, &["snippet", "content"]))),
                |item| item.as_object()?.get("link"),
            )
        }
        "parallel" => {
            let items =
                payload.as_object().and_then(|o| o.get("results")).and_then(Value::as_array).ok_or_else(invalid)?;
            collect_unique_results(
                items,
                maximum_results,
                |item, _| {
                    let excerpts = item
                        .as_object()
                        .and_then(|o| o.get("excerpts"))
                        .and_then(Value::as_array)
                        .map(|entries| {
                            entries
                                .iter()
                                .filter_map(Value::as_str)
                                .filter(|s| !crate::js_trim(s).is_empty())
                                .collect::<Vec<_>>()
                                .join("\n\n")
                        })
                        .unwrap_or_default();
                    Some((item_text(item, &["title"]), Value::from(excerpts)))
                },
                item_url,
            )
        }
        "serpdive" => {
            let o = payload.as_object().ok_or_else(invalid)?;
            if let Some(error) = o.get("error").filter(|e| *e != &Value::Null) {
                let kind = business_error_kind(error.as_str());
                return Err(web_search_error(kind, Some("serpdive")));
            }
            let items = o.get("results").and_then(Value::as_array).ok_or_else(invalid)?;
            collect_unique_results(
                items,
                maximum_results,
                |item, _| Some((item_text(item, &["title"]), item_text(item, &["content", "snippet"]))),
                item_url,
            )
        }
        "xcrawl" => {
            let o = payload.as_object().ok_or_else(invalid)?;
            if o.get("endpoint").and_then(Value::as_str) != Some("search")
                || o.get("status").and_then(Value::as_str) != Some("completed")
            {
                return Err(invalid());
            }
            let data = o.get("data").and_then(Value::as_object).ok_or_else(invalid)?;
            if data.get("status").and_then(Value::as_str) != Some("success") {
                return Err(invalid());
            }
            let items = data.get("data").and_then(Value::as_array).ok_or_else(invalid)?;
            collect_unique_results(
                items,
                maximum_results,
                |item, url| {
                    let title =
                        field(item, &["title"]).filter(|t| t.as_str().is_some_and(|s| !crate::js_trim(s).is_empty()));
                    let text = field(item, &["description"]).filter(|t| t.as_js_string().is_some()).cloned();
                    Some((title.cloned().unwrap_or_else(|| Value::from(url)), text.unwrap_or_else(|| Value::from(""))))
                },
                item_url,
            )
        }
        "valyu" => {
            let o = payload.as_object().ok_or_else(invalid)?;
            if o.get("success") != Some(&Value::Bool(true)) {
                return Err(invalid());
            }
            let items = o.get("results").and_then(Value::as_array).ok_or_else(invalid)?;
            collect_unique_results(
                items,
                maximum_results,
                |item, _| {
                    let title = field(item, &["title"]).filter(|t| t.as_js_string().is_some())?.clone();
                    let text = field(item, &["content"])
                        .filter(|t| t.as_js_string().is_some())
                        .or_else(|| field(item, &["description"]).filter(|t| t.as_js_string().is_some()))
                        .cloned()
                        .unwrap_or_else(|| Value::from(""));
                    Some((title, text))
                },
                item_url,
            )
        }
        _ => return Err(invalid()),
    };
    Ok(aiden_json::json!({ "results": results }))
}

/// SERPdive's closed business-error mapping.
fn business_error_kind(value: Option<&str>) -> &'static str {
    let Some(value) = value else { return "invalid-response" };
    match crate::js_trim(value).to_ascii_lowercase().as_str() {
        "invalid_json" | "missing_query" => "invalid-request",
        "missing_api_key" | "invalid_api_key" => "auth",
        "rate_limit_exceeded" | "monthly_quota_exceeded" | "key_limit_exceeded" | "too_many_concurrent_requests" => {
            "quota"
        }
        "search_failed" | "server_busy" => "transient",
        _ => "invalid-response",
    }
}

/// The OpenAI Responses parser: cited sources only, never the answer prose.
pub fn parse_openai_payload(
    body: &[u8],
    content_type: Option<&str>,
    maximum_results: usize,
) -> Result<Value, WebSearchError> {
    let invalid = || web_search_error("invalid-response", Some("openai"));
    let payload = decode_json_body(body, content_type).map_err(|_| invalid())?;
    let Some(output) = payload.as_object().and_then(|o| o.get("output")).and_then(Value::as_array) else {
        return Err(invalid());
    };
    struct Collector {
        collected: Vec<Value>,
        by_url: Vec<(String, usize)>,
    }
    impl Collector {
        fn add(&mut self, value: Option<Value>, text: &str) {
            let Some(result) = source_result(value, self.collected.len(), text) else { return };
            let Some(o) = result.as_object() else { return };
            let url = o.get("url").and_then(Value::as_str).unwrap_or_default().to_owned();
            if let Some((_, index)) = self.by_url.iter().find(|(seen, _)| *seen == url) {
                // `backfillEmptyText`
                // `backfillEmptyText`: a later citation that repeats an already-seen URL may fill
                // that entry's empty text, but never replace text it already has.
                let existing_text = self.collected[*index].as_object().and_then(|e| e.get("text"));
                let existing_empty = existing_text.is_none() || existing_text.and_then(Value::as_str) == Some("");
                if existing_empty
                    && let Some(text) = o.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                    && let Some(existing) = self.collected[*index].as_object_mut()
                {
                    existing.insert("text", Value::from(text));
                }
                return;
            }
            self.by_url.push((url, self.collected.len()));
            self.collected.push(result);
        }
    }
    let mut collector = Collector { collected: Vec::new(), by_url: Vec::new() };
    let mut web_search_call_seen = false;
    for item in output {
        let Some(o) = item.as_object() else { continue };
        match o.get("type").and_then(Value::as_str) {
            Some("web_search_call") => {
                if matches!(o.get("status").and_then(Value::as_str), Some("failed" | "incomplete")) {
                    return Err(invalid());
                }
                web_search_call_seen = true;
                let action = o.get("action").filter(|a| a.is_object());
                let groups = [
                    action.and_then(|a| a.get("sources")),
                    action.and_then(|a| a.get("results")),
                    o.get("sources"),
                    o.get("results"),
                ];
                for group in groups.into_iter().flatten() {
                    if let Some(sources) = group.as_array() {
                        for source in sources {
                            collector.add(Some(source.clone()), "");
                        }
                    }
                }
            }
            Some("message") => {
                let Some(content) = o.get("content").and_then(Value::as_array) else { continue };
                for part in content {
                    let Some(part) = part.as_object() else { continue };
                    let text = part.get("text").and_then(Value::as_str).unwrap_or_default();
                    let Some(annotations) = part.get("annotations").and_then(Value::as_array) else { continue };
                    for annotation in annotations {
                        let Some(annotation_object) = annotation.as_object() else { continue };
                        if annotation_object.get("type").and_then(Value::as_str) != Some("url_citation") {
                            continue;
                        }
                        let citation = annotation_object
                            .get("url_citation")
                            .filter(|c| c.is_object())
                            .cloned()
                            .unwrap_or_else(|| annotation.clone());
                        let Some(citation_object) = citation.as_object() else { continue };
                        let excerpt =
                            excerpt_around(text, citation_object.get("start_index"), citation_object.get("end_index"));
                        collector.add(Some(citation), &excerpt);
                    }
                }
            }
            _ => {}
        }
    }
    if !web_search_call_seen {
        return Err(invalid());
    }
    collector.collected.truncate(maximum_results);
    Ok(aiden_json::json!({ "results": collector.collected }))
}

fn excerpt_around(text: &str, start: Option<&Value>, end: Option<&Value>) -> String {
    let (Some(start), Some(end)) = (start.and_then(Value::as_f64), end.and_then(Value::as_f64)) else {
        return String::new();
    };
    if !is_safe_integer(start) || !is_safe_integer(end) || start < 0.0 || end < start {
        return String::new();
    }
    if text.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let before = (start - 120.0).max(0.0) as usize;
    let after = ((end + 120.0) as usize).min(chars.len());
    let before = before.min(chars.len());
    let slice: String = chars[before..after.max(before)].iter().collect();
    // `\[([^\]]*)\]\([^)]*\)` → `$1`
    let mut stripped = String::with_capacity(slice.len());
    let mut rest = slice.as_str();
    while let Some(open) = rest.find('[') {
        let Some(close_rel) = rest[open..].find("](") else { break };
        let close = open + close_rel;
        let Some(paren_rel) = rest[close + 2..].find(')') else { break };
        let paren = close + 2 + paren_rel;
        if rest[open + 1..close].contains(']') {
            stripped.push_str(&rest[..open + 1]);
            rest = &rest[open + 1..];
            continue;
        }
        stripped.push_str(&rest[..open]);
        stripped.push_str(&rest[open + 1..close]);
        rest = &rest[paren + 1..];
    }
    stripped.push_str(rest);
    let collapsed = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(512).collect()
}

fn is_safe_integer(value: f64) -> bool {
    value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

fn source_result(value: Option<Value>, fallback_index: usize, text: &str) -> Option<Value> {
    let value = value?;
    let o = value.as_object()?;
    let citation = o.get("url_citation").filter(|c| c.is_object()).unwrap_or(&value);
    let citation_object = citation.as_object()?;
    let url = citation_object
        .get("url")
        .or_else(|| citation_object.get("source_website_url"))
        .and_then(|v| normalize_source_url(Some(v)))?;
    let title = citation_object.get("title").filter(|t| t.as_str().is_some_and(|s| !crate::js_trim(s).is_empty()));
    let source_text = citation_object
        .get("text")
        .or_else(|| citation_object.get("description"))
        .or_else(|| citation_object.get("snippet"))
        .cloned()
        .unwrap_or_else(|| Value::from(text));
    let mut out = Object::new();
    out.insert("title", title.cloned().unwrap_or_else(|| Value::from(format!("Source {}", fallback_index + 1))));
    out.insert("url", Value::from(url.as_str()));
    out.insert("text", source_text);
    Some(Value::Object(out))
}

/// The Perplexity parser: `search_results`/`results` then `citations`, bounded.
pub fn parse_perplexity_payload(
    body: &[u8],
    content_type: Option<&str>,
    maximum_results: usize,
) -> Result<Value, WebSearchError> {
    let invalid = || web_search_error("invalid-response", Some("perplexity"));
    let payload = decode_json_body(body, content_type).map_err(|_| invalid())?;
    let o = payload.as_object().ok_or_else(invalid)?;
    let mut results: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let search_results = o
        .get("search_results")
        .and_then(Value::as_array)
        .or_else(|| o.get("results").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default();
    let citations = o.get("citations").and_then(Value::as_array).cloned().unwrap_or_default();
    let add = |value: &Value, index: usize, results: &mut Vec<Value>, seen: &mut Vec<String>| {
        let record = if value.as_js_string().is_some() {
            let mut record = Object::new();
            record.insert("url", value.clone());
            Value::Object(record)
        } else if value.is_object() {
            value.clone()
        } else {
            return;
        };
        let Some(record) = record.as_object() else { return };
        let url = validate_result_url(
            record.get("url").or_else(|| record.get("link")).or_else(|| record.get("source")),
            MAX_PERPLEXITY_RESULT_URL_BYTES,
            LengthUnit::Bytes,
        );
        let Some(url) = url else { return };
        if seen.contains(&url) || results.len() >= maximum_results {
            return;
        }
        seen.push(url.clone());
        let title = ["title", "name"]
            .iter()
            .find_map(|name| {
                record
                    .get(name)
                    .and_then(Value::as_str)
                    .filter(|s| !crate::js_trim(s).is_empty())
                    .map(|s| bound_str(s, MAX_PERPLEXITY_RESULT_TITLE_BYTES, LengthUnit::Bytes))
            })
            .unwrap_or_else(|| format!("Source {}", index + 1));
        let text = ["snippet", "description", "content", "text", "summary"]
            .iter()
            .find_map(|name| record.get(name).and_then(Value::as_str))
            .map(|s| bound_str(s, MAX_PERPLEXITY_RESULT_TEXT_BYTES, LengthUnit::Bytes))
            .unwrap_or_default();
        let mut out = Object::new();
        out.insert("title", Value::from(title));
        out.insert("url", Value::from(url.as_str()));
        out.insert("text", Value::from(text));
        results.push(Value::Object(out));
    };
    for (index, value) in search_results.iter().enumerate() {
        add(value, index, &mut results, &mut seen);
        if results.len() >= maximum_results {
            break;
        }
    }
    for (index, value) in citations.iter().enumerate() {
        add(value, results.len() + index, &mut results, &mut seen);
        if results.len() >= maximum_results {
            break;
        }
    }
    if results.is_empty() {
        return Err(invalid());
    }
    Ok(aiden_json::json!({ "results": results }))
}

/// The Gemini grounding parser.
pub fn parse_gemini_payload(
    body: &[u8],
    content_type: Option<&str>,
    maximum_results: usize,
) -> Result<Value, WebSearchError> {
    let invalid = || web_search_error("invalid-response", Some("gemini"));
    let payload = decode_json_body(body, content_type).map_err(|_| invalid())?;
    let candidate = payload
        .as_object()
        .and_then(|o| o.get("candidates"))
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .cloned()
        .ok_or_else(invalid)?;
    let candidate = candidate.as_object().ok_or_else(invalid)?;
    let metadata = candidate
        .get("groundingMetadata")
        .filter(|m| m.is_object())
        .or_else(|| candidate.get("grounding_metadata").filter(|m| m.is_object()));
    let chunks = metadata
        .and_then(|m| m.get("groundingChunks").or_else(|| m.get("grounding_chunks")))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut results: Vec<Value> = Vec::new();
    let mut result_index_by_chunk: Vec<(usize, usize)> = Vec::new();
    for (index, chunk) in chunks.iter().enumerate() {
        let Some(web) = chunk.as_object().and_then(|c| c.get("web")).filter(|w| w.is_object()) else { continue };
        let Some(web) = web.as_object() else { continue };
        let Some(url) = validate_result_url(web.get("uri"), MAX_GEMINI_RESULT_URL_BYTES, LengthUnit::Bytes) else {
            continue;
        };
        if let Some((existing, _)) = results.iter().enumerate().find(|(_, result)| {
            result.as_object().and_then(|r| r.get("url")).and_then(Value::as_str) == Some(url.as_str())
        }) {
            result_index_by_chunk.push((index, existing));
            continue;
        }
        let title = bound_text(web.get("title"), MAX_GEMINI_RESULT_TITLE_BYTES, LengthUnit::Bytes);
        result_index_by_chunk.push((index, results.len()));
        let mut out = Object::new();
        out.insert("title", Value::from(if title.is_empty() { format!("Source {}", index + 1) } else { title }));
        out.insert("url", Value::from(url.as_str()));
        out.insert("text", Value::from(""));
        results.push(Value::Object(out));
        if results.len() >= maximum_results {
            break;
        }
    }
    if results.is_empty() {
        return Err(invalid());
    }
    let supports = metadata
        .and_then(|m| m.get("groundingSupports").or_else(|| m.get("grounding_supports")))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for support in &supports {
        let Some(support) = support.as_object() else { continue };
        let text = bound_text(
            support.get("segment").and_then(|s| s.get("text")),
            MAX_GEMINI_RESULT_TEXT_BYTES,
            LengthUnit::Bytes,
        );
        if text.is_empty() {
            continue;
        }
        let Some(indices) = support.get("groundingChunkIndices").and_then(Value::as_array) else { continue };
        for index in indices {
            let Some(index) = index.as_f64().filter(|i| is_safe_integer(*i) && *i >= 0.0) else { continue };
            let index = index as usize;
            let Some((_, result_index)) = result_index_by_chunk.iter().find(|(chunk, _)| *chunk == index) else {
                continue;
            };
            if let Some(result) = results.get_mut(*result_index).and_then(Value::as_object_mut)
                && result.get("text").and_then(Value::as_str) == Some("")
            {
                result.insert("text", Value::from(text.as_str()));
            }
        }
    }
    Ok(aiden_json::json!({ "results": results }))
}

/// The Parallel MCP parser: JSON-RPC `structuredContent` or text payload.
pub fn parse_parallel_mcp_payload(
    body: &[u8],
    content_type: Option<&str>,
    maximum_results: usize,
) -> Result<Value, WebSearchError> {
    let invalid = || web_search_error("invalid-response", Some("parallel-mcp"));
    let text = std::str::from_utf8(body).map_err(|_| invalid())?;
    let content_type_value = Value::from(content_type.unwrap_or_default());
    let content_type_arg = if content_type.is_some() { Some(&content_type_value) } else { None };
    let candidates =
        super::kit::parse_mcp_candidates(text, content_type_arg, super::kit::MCP_MAX_SSE_EVENTS).ok_or_else(invalid)?;
    for candidate in &candidates {
        let Some(candidate) = candidate.as_object() else { continue };
        if candidate.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || candidate.get("id").and_then(Value::as_f64) != Some(1.0)
        {
            continue;
        }
        if candidate.get("error").is_some_and(Value::is_object) {
            return Err(web_search_error("transient", Some("parallel-mcp")));
        }
        let Some(result) = candidate.get("result").filter(|r| r.is_object()) else { continue };
        if result.get("isError") == Some(&Value::Bool(true)) {
            return Err(web_search_error("transient", Some("parallel-mcp")));
        }
        let payload = match result.get("structuredContent") {
            Some(value) if !matches!(value, Value::Null) => value.clone(),
            _ => {
                let Some(content) = result.get("content").and_then(Value::as_array) else { continue };
                let Some(text) = content.iter().find(|entry| {
                    entry.get("type").and_then(Value::as_str) == Some("text")
                        && entry.get("text").and_then(Value::as_str).is_some_and(|t| !crate::js_trim(t).is_empty())
                }) else {
                    continue;
                };
                text.get("text").cloned().unwrap_or(Value::Null)
            }
        };
        if let Some(results) = parse_parallel_mcp_results(&payload, maximum_results) {
            return Ok(aiden_json::json!({ "results": results }));
        }
    }
    Err(invalid())
}

fn parse_parallel_mcp_results(value: &Value, maximum_results: usize) -> Option<Vec<Value>> {
    let object_results = |value: &Value| -> Option<Vec<Value>> {
        let o = value.as_object()?;
        let nested = o.get("data").filter(|d| d.is_object()).unwrap_or(value);
        let items = nested.as_object()?.get("results")?.as_array()?;
        let mut results = Vec::new();
        for (index, item) in items.iter().enumerate() {
            if let Some(result) = parallel_mcp_result(item, index) {
                results.push(result);
            }
            if results.len() >= maximum_results {
                break;
            }
        }
        (!results.is_empty()).then_some(results)
    };
    if let Some(results) = object_results(value) {
        return Some(results);
    }
    let Value::String(text) = value else { return None };
    if let Ok(parsed) = aiden_json::parse(text)
        && let Some(results) = object_results(&parsed)
    {
        return Some(results);
    }
    super::kit::parse_formatted_results(
        text,
        &super::kit::FormattedOptions {
            maximum_results,
            max_title: MAX_PARALLEL_MCP_RESULT_TITLE_BYTES,
            max_url: MAX_PARALLEL_MCP_RESULT_URL_BYTES,
            max_text: MAX_PARALLEL_MCP_RESULT_TEXT_BYTES,
            unit: LengthUnit::Bytes,
            allow_excerpt_header: true,
        },
    )
    .map(|results| {
        results.into_iter().map(|r| aiden_json::json!({ "title": r.title, "url": r.url, "text": r.text })).collect()
    })
}

fn parallel_mcp_result(item: &Value, index: usize) -> Option<Value> {
    let o = item.as_object()?;
    let url = validate_result_url(o.get("url"), MAX_PARALLEL_MCP_RESULT_URL_BYTES, LengthUnit::Bytes)?;
    let excerpts = o
        .get("excerpts")
        .and_then(Value::as_array)
        .map(|entries| entries.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let text_value = o.get("text").or_else(|| o.get("snippet")).or_else(|| o.get("content")).cloned();
    let title = bound_text(o.get("title"), MAX_PARALLEL_MCP_RESULT_TITLE_BYTES, LengthUnit::Bytes);
    let text = match text_value {
        Some(value) => bound_text(Some(&value), MAX_PARALLEL_MCP_RESULT_TEXT_BYTES, LengthUnit::Bytes),
        None => bound_str(&excerpts, MAX_PARALLEL_MCP_RESULT_TEXT_BYTES, LengthUnit::Bytes),
    };
    Some(aiden_json::json!({
        "title": if title.is_empty() { format!("Source {}", index + 1) } else { title },
        "url": url,
        "text": text,
    }))
}

/// The shipped adapter table: every provider whose reviewed contract ships a factory in TS.
pub fn shipped_provider_ids() -> [&'static str; 17] {
    [
        "openai",
        "brave",
        "parallel",
        "parallel-mcp",
        "tinyfish",
        "search1api",
        "tavily",
        "jina",
        "perplexity",
        "gemini",
        "exa",
        "serpdive",
        "kagi",
        "ollama",
        "serper",
        "xcrawl",
        "valyu",
    ]
}

/// `webSearchAdapterAvailable`.
pub fn web_search_adapter_available(provider_id: &str) -> bool {
    shipped_provider_ids().contains(&provider_id)
}

/// The adapter for `provider_id`, with the production transport.
pub fn provider_adapter(provider_id: &str) -> Option<Arc<dyn SearchAdapter>> {
    provider_adapter_with_transport(provider_id, Arc::new(UreqTransport::default()))
}

/// The adapter for `provider_id` over an explicit transport (tests, or a loopback fake).
pub fn provider_adapter_with_transport(
    provider_id: &str,
    transport: Arc<dyn HttpTransport>,
) -> Option<Arc<dyn SearchAdapter>> {
    if provider_id == "exa" {
        return Some(Arc::new(super::ExaAdapter::with_transport(transport)));
    }
    if !web_search_adapter_available(provider_id) {
        return None;
    }
    Some(Arc::new(ProviderAdapter::new(provider_id, transport)))
}

/// The adapter table used by the desktop and server: every shipped provider, production transport.
pub fn shipped_adapters() -> super::AdapterFor {
    let transport: Arc<dyn HttpTransport> = Arc::new(UreqTransport::default());
    Arc::new(move |entry: &super::registry::RouteEntry| {
        // Exa keeps its own direct client (the v0.1 route); every other provider shares the
        // fixed-endpoint transport.
        if entry.provider_id == "exa" {
            return Some(Arc::new(super::ExaAdapter::default()) as Arc<dyn super::SearchAdapter>);
        }
        provider_adapter_with_transport(&entry.provider_id, Arc::clone(&transport))
    })
}

#[cfg(test)]
mod brave_word_limit_tests {
    use super::*;
    use crate::search::registry::CredentialMode;

    fn brave(query: String) -> Result<HttpRequest, WebSearchError> {
        build_json_request(
            "brave",
            &AdapterRequest {
                query,
                num_results: 5,
                credential_mode: CredentialMode::ApiKey,
                credential: Some("brave-test-key".to_owned()),
                existing_auth: None,
            },
        )
    }

    #[test]
    fn brave_counts_words_the_way_js_splits_on_whitespace_runs() {
        // 50 words separated by double spaces: `split(/\s+/u)` sees 50, so the request is built.
        let fifty = vec!["word"; BRAVE_WEB_SEARCH_QUERY_MAX_WORDS].join("  ");
        assert!(brave(fifty).is_ok());
        let fifty_one = vec!["word"; BRAVE_WEB_SEARCH_QUERY_MAX_WORDS + 1].join(" ");
        assert_eq!(brave(fifty_one).unwrap_err().kind, "invalid-request");
    }
}
