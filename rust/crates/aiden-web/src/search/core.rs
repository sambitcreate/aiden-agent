//! Web Search request/result/error contracts (port of `main/services/web-search-core.ts`).

use aiden_json::{Object, Value};

use super::registry::{
    RouteEntry, Selection, WebSearchSettings, is_web_search_provider_id, normalize_web_search_route_entry,
};

/// `WEB_SEARCH_QUERY_MAX_CHARS`.
pub const WEB_SEARCH_QUERY_MAX_CHARS: usize = 2_000;
/// `WEB_SEARCH_QUERY_MAX_BYTES`.
pub const WEB_SEARCH_QUERY_MAX_BYTES: usize = 8_192;
/// `WEB_SEARCH_RESULTS_DEFAULT`.
pub const WEB_SEARCH_RESULTS_DEFAULT: u32 = 5;
/// `WEB_SEARCH_RESULTS_MAX`.
pub const WEB_SEARCH_RESULTS_MAX: usize = 10;
/// `WEB_SEARCH_TITLE_MAX_BYTES`.
pub const WEB_SEARCH_TITLE_MAX_BYTES: usize = 512;
/// `WEB_SEARCH_URL_MAX_BYTES`.
pub const WEB_SEARCH_URL_MAX_BYTES: usize = 2_048;
/// `WEB_SEARCH_TEXT_MAX_BYTES`.
pub const WEB_SEARCH_TEXT_MAX_BYTES: usize = 4_096;
/// `WEB_SEARCH_NORMALIZED_RESULT_MAX_BYTES`.
pub const WEB_SEARCH_NORMALIZED_RESULT_MAX_BYTES: usize = 64 * 1_024;

/// `WEB_SEARCH_ERROR_KINDS`.
pub const WEB_SEARCH_ERROR_KINDS: [&str; 13] = [
    "disabled",
    "unavailable",
    "config",
    "auth",
    "invalid-request",
    "invalid-response",
    "timeout",
    "network",
    "quota",
    "transient",
    "unsupported",
    "cancelled",
    "route-exhausted",
];

fn safe_message(kind: &str) -> &'static str {
    match kind {
        "disabled" => "Web search is disabled.",
        "config" => "The selected web search provider is not configured.",
        "auth" => "The selected web search provider rejected its credentials.",
        "invalid-request" => "The web search request is invalid.",
        "invalid-response" => "The web search provider returned an invalid response.",
        "timeout" => "The web search provider timed out.",
        "network" => "The web search provider could not be reached.",
        "quota" => "The web search provider quota was reached.",
        "transient" => "The web search provider returned a temporary error.",
        "unsupported" => "The web search provider does not support this search.",
        "cancelled" => "Web search was cancelled.",
        "route-exhausted" => "All selected web search providers were unavailable.",
        _ => "Web search is temporarily unavailable.",
    }
}

fn retryable(kind: &str) -> bool {
    matches!(kind, "timeout" | "network" | "quota" | "transient" | "unsupported" | "invalid-response")
}

/// `WebSearchError`: only closed category data; raw provider text is never kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchError {
    /// Kind.
    pub kind: &'static str,
    /// Provider, when known.
    pub provider_id: Option<String>,
    /// Retryable kind.
    pub retryable: bool,
    /// Safe message.
    pub message: &'static str,
}

impl std::fmt::Display for WebSearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for WebSearchError {}

/// `webSearchError`.
pub fn web_search_error(kind: &str, provider_id: Option<&str>) -> WebSearchError {
    let kind = WEB_SEARCH_ERROR_KINDS.iter().copied().find(|k| *k == kind).unwrap_or("unavailable");
    WebSearchError {
        kind,
        provider_id: provider_id.filter(|p| is_web_search_provider_id(p)).map(str::to_owned),
        retryable: retryable(kind),
        message: safe_message(kind),
    }
}

impl WebSearchError {
    /// `snapshot()`.
    pub fn snapshot(&self) -> Value {
        let mut o = Object::new();
        o.insert("kind", Value::from(self.kind));
        if let Some(p) = &self.provider_id {
            o.insert("providerId", Value::from(p.as_str()));
        }
        o.insert("retryable", Value::Bool(self.retryable));
        Value::Object(o)
    }
}

/// A caught failure to normalize.
#[derive(Debug, Clone, PartialEq)]
pub enum CaughtError {
    /// Already a [`WebSearchError`].
    Search(WebSearchError),
    /// A record with optional `status`/`kind` (only those fields are read).
    Record {
        /// Numeric status.
        status: Option<f64>,
        /// Requested kind.
        kind: Option<String>,
    },
    /// Anything else (an `Error` or a string): never inspected.
    Opaque,
}

/// `normalizeWebSearchError(providerId, caught)`.
pub fn normalize_web_search_error(provider_id: Option<&str>, input: &CaughtError) -> WebSearchError {
    let provider = provider_id.filter(|p| is_web_search_provider_id(p));
    match input {
        CaughtError::Search(e) => {
            if e.provider_id.as_deref() == provider || provider.is_none() {
                e.clone()
            } else {
                web_search_error(e.kind, provider)
            }
        }
        CaughtError::Record { status, kind } => {
            if let Some(k) = kind.as_deref().filter(|k| WEB_SEARCH_ERROR_KINDS.contains(k)) {
                return web_search_error(k, provider);
            }
            let kind = match *status {
                Some(s) if s == 401.0 || s == 403.0 => "auth",
                Some(408.0) => "timeout",
                Some(429.0) => "quota",
                Some(s) if (500.0..=599.0).contains(&s) => "transient",
                Some(s) if (400.0..=499.0).contains(&s) => "invalid-request",
                _ => "unavailable",
            };
            web_search_error(kind, provider)
        }
        CaughtError::Opaque => web_search_error("unavailable", provider),
    }
}

/// `webSearchErrorSnapshot`.
pub fn web_search_error_snapshot(error: &CaughtError, provider_id: Option<&str>) -> Value {
    normalize_web_search_error(provider_id, error).snapshot()
}

/// `canFallbackWebSearchError`.
pub fn can_fallback_web_search_error(kind: &str, fallback_on: &[String]) -> bool {
    matches!(kind, "timeout" | "network" | "quota" | "transient" | "unsupported" | "invalid-response")
        && fallback_on.iter().any(|k| k == kind)
}

/// `WebSearchRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchRequest {
    /// Trimmed query.
    pub query: String,
    /// 1..=10.
    pub num_results: u32,
}

fn has_control(value: &str) -> bool {
    value.chars().any(|c| (c as u32) <= 0x1f || c as u32 == 0x7f)
}

/// `normalizeWebSearchRequest`: the model cannot select providers, endpoints or credentials.
pub fn normalize_web_search_request(value: &Value) -> Result<WebSearchRequest, WebSearchError> {
    let invalid = || web_search_error("invalid-request", None);
    let o = value.as_object().ok_or_else(invalid)?;
    let query = o.get("query").and_then(Value::as_str).ok_or_else(invalid)?;
    if crate::js_trim(query).is_empty()
        || has_control(query)
        || query.chars().count() > WEB_SEARCH_QUERY_MAX_CHARS
        || query.len() > WEB_SEARCH_QUERY_MAX_BYTES
    {
        return Err(invalid());
    }
    let num_results = match o.get("numResults") {
        None => WEB_SEARCH_RESULTS_DEFAULT,
        Some(Value::Number(n)) if n.fract() == 0.0 && (1.0..=WEB_SEARCH_RESULTS_MAX as f64).contains(n) => *n as u32,
        Some(_) => return Err(invalid()),
    };
    if o.keys().any(|k| k != "query" && k != "numResults") {
        return Err(invalid());
    }
    Ok(WebSearchRequest { query: crate::js_trim(query).to_owned(), num_results })
}

/// `WebSearchResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchResult {
    /// Title.
    pub title: String,
    /// URL.
    pub url: String,
    /// Text.
    pub text: String,
}

/// `WebSearchResultSet`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchResultSet {
    /// Exactly one provider.
    pub provider_id: String,
    /// Bounded results.
    pub results: Vec<WebSearchResult>,
}

impl WebSearchResultSet {
    /// As JSON: `{ providerId, results, untrusted: true }`.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("providerId", Value::from(self.provider_id.as_str()));
        o.insert(
            "results",
            Value::Array(
                self.results
                    .iter()
                    .map(|r| aiden_json::json!({ "title": r.title.as_str(), "url": r.url.as_str(), "text": r.text.as_str() }))
                    .collect(),
            ),
        );
        o.insert("untrusted", Value::Bool(true));
        Value::Object(o)
    }
}

fn truncate_utf8(value: &str, maximum: usize) -> String {
    super::kit::slice_utf8(value, maximum)
}

fn bounded_text(value: Option<&Value>, maximum: usize) -> String {
    match value.and_then(Value::as_str) {
        Some(s) if !has_control(s) => truncate_utf8(s, maximum),
        _ => String::new(),
    }
}

fn bounded_url(value: Option<&Value>) -> String {
    let Some(s) = value.and_then(Value::as_str) else { return String::new() };
    if crate::js_trim(s).is_empty() || s.len() > WEB_SEARCH_URL_MAX_BYTES {
        return String::new();
    }
    let Ok(parsed) = url::Url::parse(crate::js_trim(s)) else { return String::new() };
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.username().is_empty() || parsed.password().is_some() {
        return String::new();
    }
    let normalized = parsed.to_string();
    if normalized.len() <= WEB_SEARCH_URL_MAX_BYTES { normalized } else { String::new() }
}

/// `normalizeWebSearchResult`.
pub fn normalize_web_search_result(value: &Value) -> WebSearchResult {
    let Some(o) = value.as_object() else {
        return WebSearchResult { title: String::new(), url: String::new(), text: String::new() };
    };
    let text_source = match o.get("text") {
        None | Some(Value::Null) => o.get("snippet"),
        some => some,
    };
    WebSearchResult {
        title: bounded_text(o.get("title"), WEB_SEARCH_TITLE_MAX_BYTES),
        url: bounded_url(o.get("url")),
        text: bounded_text(text_source, WEB_SEARCH_TEXT_MAX_BYTES),
    }
}

/// `normalizeWebSearchResultSet`.
pub fn normalize_web_search_result_set(provider_id: &str, value: &Value) -> Result<WebSearchResultSet, WebSearchError> {
    if !is_web_search_provider_id(provider_id) {
        return Err(web_search_error("invalid-response", None));
    }
    let Some(items) = value.as_object().and_then(|o| o.get("results")).and_then(Value::as_array) else {
        return Err(web_search_error("invalid-response", Some(provider_id)));
    };
    let results = items.iter().take(WEB_SEARCH_RESULTS_MAX).map(normalize_web_search_result).collect();
    let set = WebSearchResultSet { provider_id: provider_id.to_owned(), results };
    if aiden_json::to_string(&set.to_value()).len() > WEB_SEARCH_NORMALIZED_RESULT_MAX_BYTES {
        return Err(web_search_error("invalid-response", Some(provider_id)));
    }
    Ok(set)
}

/// `WebSearchRouteSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchRouteSnapshot {
    /// `fixed` or `automatic`.
    pub mode: &'static str,
    /// The route.
    pub route: Vec<RouteEntry>,
    /// Fallback categories (empty for fixed).
    pub fallback_on: Vec<String>,
}

/// `snapshotWebSearchRoute`: freeze user-owned routing at generation start.
pub fn snapshot_web_search_route(settings: &WebSearchSettings) -> Result<WebSearchRouteSnapshot, String> {
    match &settings.selection {
        Selection::Fixed { provider_id, credential_mode } => {
            let entry =
                aiden_json::json!({ "providerId": provider_id.as_str(), "credentialMode": credential_mode.as_str() });
            Ok(WebSearchRouteSnapshot {
                mode: "fixed",
                route: vec![normalize_web_search_route_entry(&entry)?],
                fallback_on: Vec::new(),
            })
        }
        Selection::Automatic { route, fallback_on } => {
            Ok(WebSearchRouteSnapshot { mode: "automatic", route: route.clone(), fallback_on: fallback_on.clone() })
        }
    }
}

/// `webSearchSettingsHasSecretMetadata`: portable settings carry no secret-shaped keys.
pub fn web_search_settings_has_secret_metadata(value: &Value) -> bool {
    static FORBIDDEN: std::sync::LazyLock<Option<regex::Regex>> = std::sync::LazyLock::new(|| {
        regex::Regex::new("(?i)(?:secret|password|token|api.?key|authorization|header)").ok()
    });
    fn visit(v: &Value, re: &regex::Regex) -> bool {
        match v {
            Value::Array(a) => a.iter().any(|c| visit(c, re)),
            Value::Object(o) => o.iter().any(|(k, c)| re.is_match(k) || visit(c, re)),
            _ => false,
        }
    }
    match FORBIDDEN.as_ref() {
        Some(re) => value.is_object() && visit(value, re),
        None => true,
    }
}
