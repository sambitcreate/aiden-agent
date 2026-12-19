//! Shared parsing, validation, error mapping and MCP helpers (port of
//! `main/services/web-search-adapter-kit.ts`).

use aiden_json::{Object, Value};

use crate::is_js_whitespace;

/// `WEB_SEARCH_QUERY_MAX_CHARACTERS`.
pub const QUERY_MAX_CHARACTERS: usize = 2_000;
/// `WEB_SEARCH_RESULTS_DEFAULT_COUNT`.
pub const RESULTS_DEFAULT_COUNT: f64 = 5.0;
/// `WEB_SEARCH_RESULTS_MAX_COUNT`.
pub const RESULTS_MAX_COUNT: f64 = 10.0;
/// `WEB_SEARCH_API_KEY_MAX_CHARACTERS`.
pub const API_KEY_MAX_CHARACTERS: usize = 4_096;
/// `WEB_SEARCH_API_KEY_MAX_UTF8_BYTES`.
pub const API_KEY_MAX_UTF8_BYTES: usize = 8_192;
/// `WEB_SEARCH_MCP_MAX_SSE_EVENTS`.
pub const MCP_MAX_SSE_EVENTS: usize = 64;

/// `WebSearchLengthUnit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LengthUnit {
    /// UTF-8 bytes.
    Bytes,
    /// Code points.
    CodePoints,
}

/// `\p{Cc}`.
pub fn is_cc(c: char) -> bool {
    let n = c as u32;
    n <= 0x1f || (0x7f..=0x9f).contains(&n)
}

/// `hasWebSearchControlCharacter`.
pub fn has_control_character(value: &str) -> bool {
    value.chars().any(is_cc)
}

/// `sliceCodePoints`.
pub fn slice_code_points(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

/// `sliceUtf8`: whole characters within `maximum` bytes.
pub fn slice_utf8(value: &str, maximum: usize) -> String {
    if value.len() <= maximum {
        return value.to_owned();
    }
    let mut out = String::new();
    for c in value.chars() {
        if out.len() + c.len_utf8() > maximum {
            break;
        }
        out.push(c);
    }
    out
}

fn collapse_ws(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut space = false;
    for c in value.chars() {
        if is_js_whitespace(c) {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    crate::js_trim(&out).to_owned()
}

/// `boundWebSearchText`.
pub fn bound_text(value: Option<&Value>, maximum: usize, unit: LengthUnit) -> String {
    let Some(s) = value.and_then(Value::as_str) else { return String::new() };
    bound_str(s, maximum, unit)
}

/// [`bound_text`] for a string.
pub fn bound_str(s: &str, maximum: usize, unit: LengthUnit) -> String {
    let replaced: String = s.chars().map(|c| if is_cc(c) { ' ' } else { c }).collect();
    let normalized = collapse_ws(&replaced);
    match unit {
        LengthUnit::CodePoints => slice_code_points(&normalized, maximum),
        LengthUnit::Bytes => slice_utf8(&normalized, maximum),
    }
}

/// `parseWebSearchMediaType`.
pub fn parse_media_type(content_type: Option<&Value>) -> Option<String> {
    content_type?.as_str().map(|c| c.split(';').next().unwrap_or_default().trim().to_ascii_lowercase())
}

/// A provider body (`string | Uint8Array`, or anything else).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// Text.
    Text(String),
    /// Bytes.
    Bytes(Vec<u8>),
    /// Neither (fails closed).
    Other,
}

/// `decodeWebSearchBody`.
pub fn decode_body(body: &Body, maximum_bytes: usize) -> Option<String> {
    match body {
        Body::Text(t) if t.len() <= maximum_bytes => Some(t.clone()),
        Body::Bytes(b) if b.len() <= maximum_bytes => String::from_utf8(b.clone()).ok(),
        _ => None,
    }
}

fn credential_free_http(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    if has_control_character(s) {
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
    Some(trimmed.to_owned())
}

/// `validateWebSearchResultUrl`: the trimmed raw URL, not canonicalized.
pub fn validate_result_url(value: Option<&Value>, maximum: usize, unit: LengthUnit) -> Option<String> {
    let trimmed = credential_free_http(value)?;
    let length = match unit {
        LengthUnit::CodePoints => trimmed.chars().count(),
        LengthUnit::Bytes => trimmed.len(),
    };
    (length <= maximum).then_some(trimmed)
}

/// `Number.isSafeInteger(value) && 1 <= value <= 10`.
pub fn is_valid_result_count(value: f64) -> bool {
    value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 && (1.0..=RESULTS_MAX_COUNT).contains(&value)
}

/// `parseWebSearchQuery` without raw limits.
pub fn parse_query(value: &str) -> Option<String> {
    if has_control_character(value) {
        return None;
    }
    let q = crate::js_trim(value);
    if q.is_empty() || q.chars().count() > QUERY_MAX_CHARACTERS {
        return None;
    }
    Some(q.to_owned())
}

/// `parseWebSearchApiKey`.
pub fn parse_api_key(value: Option<&str>) -> Option<String> {
    let value = value?;
    if has_control_character(value) {
        return None;
    }
    let key = crate::js_trim(value);
    if key.is_empty() || key.chars().count() > API_KEY_MAX_CHARACTERS || key.len() > API_KEY_MAX_UTF8_BYTES {
        return None;
    }
    Some(key.to_owned())
}

/// `WebSearchCoreErrorCategory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreErrorCategory {
    /// invalid_request
    InvalidRequest,
    /// authentication
    Authentication,
    /// rate_limit
    RateLimit,
    /// upstream
    Upstream,
    /// network
    Network,
    /// timeout
    Timeout,
    /// cancelled
    Cancelled,
    /// policy
    Policy,
    /// invalid_response
    InvalidResponse,
}

impl CoreErrorCategory {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::Authentication => "authentication",
            Self::RateLimit => "rate_limit",
            Self::Upstream => "upstream",
            Self::Network => "network",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Policy => "policy",
            Self::InvalidResponse => "invalid_response",
        }
    }

    /// `webSearchErrorKindFromCoreCategory`.
    pub fn web_search_error_kind(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid-request",
            Self::Authentication => "auth",
            Self::RateLimit => "quota",
            Self::Upstream => "transient",
            Self::Network => "network",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Policy => "config",
            Self::InvalidResponse => "invalid-response",
        }
    }
}

/// `WebSearchCoreErrorContract`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreError {
    /// Provider.
    pub provider_id: String,
    /// Category.
    pub category: CoreErrorCategory,
    /// May continue an automatic route.
    pub fallback_eligible: bool,
    /// Safe message.
    pub message: String,
}

impl CoreError {
    /// As JSON (TS key order).
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("providerId", Value::from(self.provider_id.as_str()));
        o.insert("category", Value::from(self.category.as_str()));
        o.insert("fallbackEligible", Value::Bool(self.fallback_eligible));
        o.insert("message", Value::from(self.message.as_str()));
        Value::Object(o)
    }
}

/// `createWebSearchCoreError`.
pub fn core_error(provider_id: &str, label: &str, category: CoreErrorCategory) -> CoreError {
    use CoreErrorCategory as C;
    let message = match category {
        C::InvalidRequest => format!("{label} rejected the search request."),
        C::Authentication => format!("{label} authentication failed."),
        C::RateLimit => format!("{label} search is temporarily rate limited."),
        C::Upstream => format!("{label} search is temporarily unavailable."),
        C::Network => format!("{label} search could not reach the provider."),
        C::Timeout => format!("{label} search timed out."),
        C::Cancelled => format!("{label} search was cancelled."),
        C::Policy => format!("{label} search was blocked by the network policy."),
        C::InvalidResponse => format!("{label} returned an invalid response."),
    };
    CoreError {
        provider_id: provider_id.to_owned(),
        category,
        fallback_eligible: matches!(
            category,
            C::RateLimit | C::Upstream | C::Network | C::Timeout | C::InvalidResponse
        ),
        message,
    }
}

/// `classifyWebSearchHttpStatus` with provider-specific quota statuses.
pub fn classify_http_status_with_quota(status: Option<f64>, quota_statuses: &[u16]) -> CoreErrorCategory {
    use CoreErrorCategory as C;
    let Some(s) = status.filter(|s| s.fract() == 0.0 && (100.0..=599.0).contains(s)) else {
        return C::InvalidResponse;
    };
    if (300.0..400.0).contains(&s) {
        return C::Policy;
    }
    if s == 401.0 || s == 403.0 {
        return C::Authentication;
    }
    if s == 408.0 {
        return C::Timeout;
    }
    if s == 429.0 || quota_statuses.iter().any(|code| f64::from(*code) == s) {
        return C::RateLimit;
    }
    if (400.0..500.0).contains(&s) {
        return C::InvalidRequest;
    }
    if s >= 500.0 {
        return C::Upstream;
    }
    C::InvalidResponse
}

/// `classifyWebSearchHttpStatus`.
pub fn classify_http_status(status: Option<f64>) -> CoreErrorCategory {
    classify_http_status_with_quota(status, &[])
}

/// `classifyWebSearchTransportFailure`.
pub fn classify_transport_failure(kind: &str) -> CoreErrorCategory {
    match kind {
        "redirect" => CoreErrorCategory::Policy,
        "network" => CoreErrorCategory::Network,
        "timeout" => CoreErrorCategory::Timeout,
        "cancelled" => CoreErrorCategory::Cancelled,
        _ => CoreErrorCategory::InvalidResponse,
    }
}

fn parse_sse(body: &str, max_events: usize) -> Option<Vec<Value>> {
    let mut candidates = Vec::new();
    let mut data: Vec<String> = Vec::new();
    let mut events = 0usize;
    let flush = |data: &mut Vec<String>, events: &mut usize, candidates: &mut Vec<Value>| {
        if data.is_empty() {
            return;
        }
        *events += 1;
        let joined = data.join("\n");
        let text = crate::js_trim(&joined);
        data.clear();
        if text.is_empty() || text == "[DONE]" {
            return;
        }
        if let Ok(v) = aiden_json::parse(text) {
            candidates.push(v);
        }
    };
    let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
    for line in normalized.split('\n') {
        if line.is_empty() {
            flush(&mut data, &mut events, &mut candidates);
            if events > max_events {
                return None;
            }
            continue;
        }
        if line == "data" {
            data.push(String::new());
        } else if let Some(rest) = line.strip_prefix("data:") {
            data.push(rest.trim_start_matches(is_js_whitespace).to_owned());
        }
    }
    flush(&mut data, &mut events, &mut candidates);
    (events <= max_events).then_some(candidates)
}

/// `parseWebSearchMcpCandidates`.
pub fn parse_mcp_candidates(body: &str, content_type: Option<&Value>, max_sse_events: usize) -> Option<Vec<Value>> {
    let media = parse_media_type(content_type);
    if let Some(m) = &media
        && m != "application/json"
        && m != "text/event-stream"
    {
        return None;
    }
    let lead = body.trim_start_matches(is_js_whitespace);
    if media.as_deref() == Some("text/event-stream")
        || lead.starts_with("data:")
        || lead.starts_with("event:")
        || lead.starts_with(':')
    {
        return parse_sse(body, max_sse_events);
    }
    aiden_json::parse(body).ok().map(|v| vec![v])
}

/// A formatted result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedResult {
    /// Title.
    pub title: String,
    /// URL.
    pub url: String,
    /// Text.
    pub text: String,
}

/// Options for [`parse_formatted_results`].
#[derive(Debug, Clone, Copy)]
pub struct FormattedOptions {
    /// Result cap.
    pub maximum_results: usize,
    /// Title cap.
    pub max_title: usize,
    /// URL cap.
    pub max_url: usize,
    /// Text cap.
    pub max_text: usize,
    /// Unit.
    pub unit: LengthUnit,
    /// Accept `Excerpt:`.
    pub allow_excerpt_header: bool,
}

/// `^Prefix\s*(.*)$` (multiline): `\s*` may cross line breaks, the value ends at a line break.
fn line_value(block: &str, prefix: &str) -> Option<String> {
    let mut offset = 0;
    for line in block.split_inclusive('\n') {
        if line.starts_with(prefix) {
            let rest = block[offset + prefix.len()..].trim_start_matches(is_js_whitespace);
            return Some(rest.split('\n').next().unwrap_or("").to_owned());
        }
        offset += line.len();
    }
    None
}

/// `parseWebSearchFormattedResults`.
pub fn parse_formatted_results(content: &str, options: &FormattedOptions) -> Option<Vec<FormattedResult>> {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    // Split before every line that starts with `Title:`.
    let mut blocks: Vec<&str> = Vec::new();
    let mut start = 0;
    let mut offset = 0;
    for line in normalized.split_inclusive('\n') {
        if offset > 0 && line.starts_with("Title:") {
            blocks.push(&normalized[start..offset]);
            start = offset;
        }
        offset += line.len();
    }
    blocks.push(&normalized[start..]);
    let headers: &[&str] =
        if options.allow_excerpt_header { &["Text:", "Highlights:", "Excerpt:"] } else { &["Text:", "Highlights:"] };
    let mut results = Vec::new();
    for block in blocks {
        let title = line_value(block, "Title:").unwrap_or_default();
        let raw_url = line_value(block, "URL:").map(|u| Value::from(u.as_str()));
        let Some(url) = validate_result_url(raw_url.as_ref(), options.max_url, options.unit) else { continue };
        let mut text = String::new();
        let mut line_start = 0;
        for line in block.split_inclusive('\n') {
            let bare = line.strip_suffix('\n').unwrap_or(line);
            if let Some(h) = headers.iter().find(|h| bare.starts_with(**h)) {
                let inline = bare[h.len()..].trim_start_matches([' ', '\t']);
                let remainder = &block[line_start + line.len()..];
                let trailing = find_separator(remainder).map_or(remainder, |i| &remainder[..i]);
                text = if inline.is_empty() { trailing.to_owned() } else { format!("{inline}\n{trailing}") };
                break;
            }
            line_start += line.len();
        }
        results.push(FormattedResult {
            title: {
                let t = bound_str(&title, options.max_title, options.unit);
                if t.is_empty() { format!("Source {}", results.len() + 1) } else { t }
            },
            url,
            text: bound_str(&text, options.max_text, options.unit),
        });
        if results.len() >= options.maximum_results {
            break;
        }
    }
    (!results.is_empty()).then_some(results)
}

/// `/\n---[ \t]*(?:\n|$)/`.
fn find_separator(s: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = s[from..].find("\n---") {
        let at = from + i;
        let after = s[at + 4..].trim_start_matches([' ', '\t']);
        if after.is_empty() || after.starts_with('\n') {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

/// One chunk yielded by a [`BoundedBodySource`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundedBodyChunk {
    /// A valid byte chunk.
    Bytes(Vec<u8>),
    /// A malformed chunk (non-bytes in JS).
    Invalid,
    /// Clean end of stream.
    Eof,
}

/// Streaming response body source with explicit lock and non-blocking cancel semantics
/// (`readBoundedWebSearchResponse` / `readBoundedWebSearchJsonResponse`).
pub trait BoundedBodySource: Send + Sync {
    /// Declared `Content-Length` header value, if any.
    fn declared_content_length(&self) -> Option<u64> {
        None
    }
    /// Acquire the reader lock (mirrors `ReadableStream.getReader()`).
    fn lock(&self) {}
    /// Release the reader lock (mirrors `reader.releaseLock()`).
    fn unlock(&self) {}
    /// Pull the next chunk, or block until `abort` triggers.
    fn next_chunk(&self, abort: &std::sync::atomic::AtomicBool) -> BoundedBodyChunk;
    /// Cancel/discard the underlying stream. Called on a detached cleanup thread so slow or
    /// rejecting cleanups never stall callers.
    fn cancel(&self) -> Result<(), String>;
}

/// Outcome error of [`read_bounded_web_search_response`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundedBodyError {
    /// Bounded invalid-response error (never leaks cleanup/provider details).
    InvalidResponse(super::core::WebSearchError),
    /// Caller aborted the read.
    Aborted,
}

fn trigger_detached_cancel<S: BoundedBodySource + 'static>(source: std::sync::Arc<S>) {
    drop(std::thread::Builder::new().name("aiden-web-body-cancel".into()).spawn(move || {
        drop(source.cancel());
    }));
}

/// Why [`read_bounded_body`] returned no bytes (`BoundedBodyErrors`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BoundedBodyFailure {
    /// The declared or streamed size exceeded the limit.
    #[error("The response body is too large.")]
    TooLarge,
    /// The stream yielded something other than bytes.
    #[error("The response body is not a byte stream.")]
    InvalidChunk,
    /// The caller aborted the read.
    #[error("The request was aborted.")]
    Aborted,
}

/// `readBoundedBody` (`main/shared/bounded-body.ts`): a response body of at most `max_bytes`.
///
/// A declared length above the budget is refused without reading, streamed bytes are counted chunk
/// by chunk, and every failure releases the reader and starts the source's cancellation without
/// waiting for it, so a stalled peer cannot hold the error open.
pub fn read_bounded_body<S: BoundedBodySource + 'static>(
    source: std::sync::Arc<S>,
    abort: &std::sync::atomic::AtomicBool,
    max_bytes: usize,
) -> Result<Vec<u8>, BoundedBodyFailure> {
    let aborted = || abort.load(std::sync::atomic::Ordering::Acquire);
    let refused = if aborted() {
        Some(BoundedBodyFailure::Aborted)
    } else if source.declared_content_length().is_some_and(|declared| declared > max_bytes as u64) {
        Some(BoundedBodyFailure::TooLarge)
    } else {
        None
    };
    if let Some(failure) = refused {
        trigger_detached_cancel(source);
        return Err(failure);
    }
    source.lock();
    let mut out = Vec::new();
    let failure = loop {
        if aborted() {
            break BoundedBodyFailure::Aborted;
        }
        match source.next_chunk(abort) {
            // A stalled source gives up with `Eof` once the caller aborts; that is not a whole body.
            BoundedBodyChunk::Eof if aborted() => break BoundedBodyFailure::Aborted,
            BoundedBodyChunk::Eof => {
                source.unlock();
                return Ok(out);
            }
            BoundedBodyChunk::Invalid => break BoundedBodyFailure::InvalidChunk,
            BoundedBodyChunk::Bytes(chunk) if out.len().saturating_add(chunk.len()) > max_bytes => {
                break BoundedBodyFailure::TooLarge;
            }
            BoundedBodyChunk::Bytes(chunk) => out.extend_from_slice(&chunk),
        }
    };
    source.unlock();
    trigger_detached_cancel(source);
    Err(failure)
}

/// Read a response body up to `max_bytes` without waiting for discarded body cleanup
/// (`readBoundedWebSearchResponse`).
pub fn read_bounded_web_search_response<S: BoundedBodySource + 'static>(
    source: std::sync::Arc<S>,
    abort: &std::sync::atomic::AtomicBool,
    max_bytes: usize,
    provider_id: &str,
) -> Result<Vec<u8>, BoundedBodyError> {
    read_bounded_body(source, abort, max_bytes).map_err(|failure| match failure {
        BoundedBodyFailure::Aborted => BoundedBodyError::Aborted,
        BoundedBodyFailure::TooLarge | BoundedBodyFailure::InvalidChunk => {
            BoundedBodyError::InvalidResponse(super::core::web_search_error("invalid-response", Some(provider_id)))
        }
    })
}

/// JSON-adapter bounded body reader (`readBoundedWebSearchJsonResponse`).
pub fn read_bounded_web_search_json_response<S: BoundedBodySource + 'static>(
    source: std::sync::Arc<S>,
    abort: &std::sync::atomic::AtomicBool,
    max_bytes: usize,
    provider_id: &str,
) -> Result<Vec<u8>, BoundedBodyError> {
    read_bounded_web_search_response(source, abort, max_bytes, provider_id)
}
