//! Wire helpers shared by every route: the exact response headers, the JSON writer (size check
//! before headers, weak ETag and `304`, single-member gzip at 1 KiB and above), the error
//! envelope with `Retry-After`, the request-target grammar and the query and header readers.
//!
//! Ports the helpers of `main/services/aiden-remote-router.ts` (`responseHeaders`, `writeJson`,
//! `writeError`, `requestTarget`, `isSafeEncodedQuery`, `requireNoQuery`, `requiredHeader`, …).

use std::io::Write as _;

use aiden_json::{Object, Value};
use aiden_remote_host::{HostError, HostResult, ServiceError};
use aiden_remote_proto::{BASE_PATH, ErrorCode, MAX_JSON_RESPONSE_BYTES, PROTOCOL_VERSION};
use base64::Engine as _;
use sha2::Digest as _;

use crate::sse::SseBody;

/// `MAX_REQUEST_BODY_BYTES`.
pub const MAX_REQUEST_BODY_BYTES: usize = 1_048_576;
/// `MAX_REQUEST_URL_LENGTH`.
pub const MAX_REQUEST_URL_LENGTH: usize = 2_048;
/// `GZIP_MIN_RESPONSE_BYTES`: smaller bodies gain little from gzip.
pub const GZIP_MIN_RESPONSE_BYTES: usize = 1_024;
/// The `application/json` content type every JSON response carries.
pub const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";

/// Request headers in arrival order, names lower-case.
#[derive(Debug, Clone, Default)]
pub struct HeaderPairs(Vec<(String, String)>);

impl HeaderPairs {
    /// Appends a header.
    pub fn push(&mut self, name: &str, value: &str) {
        self.0.push((name.to_ascii_lowercase(), value.to_owned()));
    }

    /// How many times `name` arrived.
    pub fn count(&self, name: &str) -> usize {
        self.0.iter().filter(|(key, _)| key == name).count()
    }

    /// A single-valued header: `None` when absent or repeated (Node would join or reject it,
    /// and every header the router reads must be exactly one value).
    pub fn get(&self, name: &str) -> Option<&str> {
        let mut values = self.0.iter().filter(|(key, _)| key == name);
        let first = values.next()?;
        if values.next().is_some() { None } else { Some(first.1.as_str()) }
    }
}

/// A response body.
pub enum ReplyBody {
    /// No body (`304`, `204`).
    Empty,
    /// An identity body with `content-length`.
    Full(Vec<u8>),
    /// A single-member gzip body, sent chunked without a length.
    Gzip(Vec<u8>),
    /// An event stream.
    Sse(SseBody),
    /// The host feed's event stream.
    HostFeed(crate::sse::HostFeedBody),
    /// A piped simulator hub reply (a stream such as MJPEG/AVCC/SSE, or a whole body).
    SimulatorStream(crate::simulators::SimulatorStreamBody),
    /// A simulator hub WebSocket upgrade: 101 headers plus the upstream connection to relay.
    SimulatorUpgrade(crate::simulators::SimulatorUpgrade),
}

impl std::fmt::Debug for ReplyBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("Empty"),
            Self::Full(bytes) => write!(f, "Full({} bytes)", bytes.len()),
            Self::Gzip(bytes) => write!(f, "Gzip({} bytes)", bytes.len()),
            Self::Sse(_) => f.write_str("Sse"),
            Self::HostFeed(_) => f.write_str("HostFeed"),
            Self::SimulatorStream(_) => f.write_str("SimulatorStream"),
            Self::SimulatorUpgrade(_) => f.write_str("SimulatorUpgrade"),
        }
    }
}

/// A complete response: status, headers in emission order (lower-case names) and body.
#[derive(Debug)]
pub struct Reply {
    /// Status code.
    pub status: u16,
    /// Headers in emission order.
    pub headers: Vec<(String, String)>,
    /// Body.
    pub body: ReplyBody,
}

impl Reply {
    /// The value of header `name` (lower-case).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    /// The identity body, decompressing a gzip body (tests and the logger only).
    pub fn body_bytes(&self) -> Vec<u8> {
        match &self.body {
            ReplyBody::Full(bytes) => bytes.clone(),
            ReplyBody::Gzip(bytes) => gunzip(bytes).unwrap_or_default(),
            ReplyBody::Empty
            | ReplyBody::Sse(_)
            | ReplyBody::HostFeed(_)
            | ReplyBody::SimulatorStream(_)
            | ReplyBody::SimulatorUpgrade(_) => Vec::new(),
        }
    }

    /// The body parsed as JSON (tests).
    pub fn json(&self) -> Option<Value> {
        let bytes = self.body_bytes();
        aiden_json::parse(std::str::from_utf8(&bytes).ok()?).ok()
    }
}

/// Decodes one gzip member.
pub fn gunzip(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut decoder = flate2::read::GzDecoder::new(bytes);
    std::io::Read::read_to_end(&mut decoder, &mut out)?;
    Ok(out)
}

/// `responseHeaders(contentType)`.
pub fn response_headers(content_type: &str) -> Vec<(String, String)> {
    vec![
        ("aiden-protocol-version".into(), PROTOCOL_VERSION.to_string()),
        ("cache-control".into(), "no-store".into()),
        ("content-type".into(), content_type.into()),
        ("cross-origin-resource-policy".into(), "same-site".into()),
        ("referrer-policy".into(), "no-referrer".into()),
        ("x-content-type-options".into(), "nosniff".into()),
    ]
}

/// What a successful read may negotiate: only status-200 `GET`s are revalidated or compressed.
#[derive(Debug, Clone, Default)]
pub struct Negotiation {
    /// The request was a `GET`.
    pub get: bool,
    /// `If-None-Match` (members joined with `,`).
    pub if_none_match: Option<String>,
    /// `Accept-Encoding` (members joined with `,`).
    pub accept_encoding: Option<String>,
}

fn list_members(header: Option<&str>) -> Vec<&str> {
    header.map_or_else(Vec::new, |value| value.split(',').map(str::trim).filter(|m| !m.is_empty()).collect())
}

/// `Number(text)` for a `q=` weight: a malformed weight is `0`.
fn js_number(text: &str) -> f64 {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0.0;
    }
    trimmed.parse::<f64>().ok().filter(|n| n.is_finite()).unwrap_or(0.0)
}

/// `acceptsGzipEncoding`: only an explicit gzip (or `*`) with a non-zero weight.
pub fn accepts_gzip(header: Option<&str>) -> bool {
    let mut gzip: Option<f64> = None;
    let mut wildcard: Option<f64> = None;
    for member in list_members(header) {
        let mut parts = member.split(';').map(str::trim);
        let coding = parts.next().unwrap_or_default().to_ascii_lowercase();
        let q = parts
            .find(|param| param.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("q=")))
            .map_or(1.0, |param| js_number(param.get(2..).unwrap_or_default()));
        if coding == "gzip" || coding == "x-gzip" {
            gzip = Some(q);
        } else if coding == "*" {
            wildcard = Some(q);
        }
    }
    gzip.or(wildcard).unwrap_or(0.0) > 0.0
}

/// `ifNoneMatchSatisfied`: weak comparison of `If-None-Match` against `etag`.
pub fn if_none_match_satisfied(header: Option<&str>, etag: &str) -> bool {
    let opaque = etag.strip_prefix("W/").unwrap_or(etag);
    list_members(header)
        .into_iter()
        .any(|member| member == "*" || member.strip_prefix("W/").unwrap_or(member) == opaque)
}

/// `W/"<base64url sha256(body)>"`.
pub fn weak_etag(body: &[u8]) -> String {
    format!("W/\"{}\"", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(body)))
}

/// One gzip member at the default level, with Node's header (no name, mtime 0, OS unix).
pub fn gzip(body: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut encoder = flate2::GzBuilder::new()
        .operating_system(3)
        .write(Vec::with_capacity(body.len() / 3 + 32), flate2::Compression::default());
    encoder.write_all(body)?;
    encoder.finish()
}

/// `payload_too_large` for a projection over the JSON limit.
pub fn response_too_large() -> HostError {
    HostError::service(ErrorCode::PayloadTooLarge, "This response exceeds the Aiden Remote JSON limit.", 413)
}

/// `writeJson(response, status, value)`: refuses an oversized body before any header is chosen.
pub fn write_json(negotiation: &Negotiation, status: u16, value: &Value) -> HostResult<Reply> {
    write_json_tagged(negotiation, status, value, None)
}

/// `writeNotModified(response, etag)`.
pub(crate) fn not_modified(etag: String) -> Reply {
    let mut headers: Vec<(String, String)> =
        response_headers(JSON_CONTENT_TYPE).into_iter().filter(|(name, _)| name != "content-type").collect();
    headers.push(("etag".into(), etag));
    headers.push(("vary".into(), "accept-encoding".into()));
    Reply { status: 304, headers, body: ReplyBody::Empty }
}

/// [`write_json`] with the `ETag` computed before `value` was projected (`precomputedEtag`).
pub(crate) fn write_json_tagged(
    negotiation: &Negotiation,
    status: u16,
    value: &Value,
    precomputed_etag: Option<String>,
) -> HostResult<Reply> {
    let body = aiden_json::to_string(value).into_bytes();
    if body.len() > MAX_JSON_RESPONSE_BYTES {
        return Err(response_too_large());
    }
    if status != 200 || !negotiation.get {
        let mut headers = response_headers(JSON_CONTENT_TYPE);
        headers.push(("content-length".into(), body.len().to_string()));
        return Ok(Reply { status, headers, body: ReplyBody::Full(body) });
    }
    let etag = precomputed_etag.unwrap_or_else(|| weak_etag(&body));
    if if_none_match_satisfied(negotiation.if_none_match.as_deref(), &etag) {
        return Ok(not_modified(etag));
    }
    let mut headers = response_headers(JSON_CONTENT_TYPE);
    headers.push(("etag".into(), etag));
    headers.push(("vary".into(), "accept-encoding".into()));
    if body.len() >= GZIP_MIN_RESPONSE_BYTES && accepts_gzip(negotiation.accept_encoding.as_deref()) {
        let compressed = gzip(&body).map_err(|_| HostError::msg("gzip failed"))?;
        headers.push(("content-encoding".into(), "gzip".into()));
        return Ok(Reply { status: 200, headers, body: ReplyBody::Gzip(compressed) });
    }
    headers.push(("content-length".into(), body.len().to_string()));
    Ok(Reply { status: 200, headers, body: ReplyBody::Full(body) })
}

/// `writeVisualDocument(response, request, document)` (`main/services/aiden-remote-router.ts`).
pub fn write_visual_document(negotiation: &Negotiation, document: &str) -> HostResult<Reply> {
    let body = document.as_bytes().to_vec();
    let etag = crate::workspace_artifacts::visual_viewer_document_etag(document);
    if if_none_match_satisfied(negotiation.if_none_match.as_deref(), &etag) {
        let mut headers: Vec<(String, String)> = response_headers("text/html; charset=utf-8")
            .into_iter()
            .filter(|(name, _)| name != "content-type")
            .collect();
        headers.push(("content-security-policy".into(), crate::workspace_artifacts::VISUAL_VIEWER_CSP.into()));
        headers.push(("etag".into(), etag));
        headers.push(("vary".into(), "accept-encoding".into()));
        return Ok(Reply { status: 304, headers, body: ReplyBody::Empty });
    }
    let mut headers = response_headers("text/html; charset=utf-8");
    headers.push(("content-security-policy".into(), crate::workspace_artifacts::VISUAL_VIEWER_CSP.into()));
    headers.push(("etag".into(), etag));
    headers.push(("vary".into(), "accept-encoding".into()));
    if accepts_gzip(negotiation.accept_encoding.as_deref()) {
        let compressed = gzip(&body).map_err(|_| HostError::msg("gzip failed"))?;
        headers.push(("content-encoding".into(), "gzip".into()));
        return Ok(Reply { status: 200, headers, body: ReplyBody::Gzip(compressed) });
    }
    headers.push(("content-length".into(), body.len().to_string()));
    Ok(Reply { status: 200, headers, body: ReplyBody::Full(body) })
}

/// A bare status with the standard headers and no body (`204`).
pub fn empty_reply(status: u16) -> Reply {
    Reply { status, headers: response_headers(JSON_CONTENT_TYPE), body: ReplyBody::Empty }
}

/// `writeError(response, id, error)`: the envelope, plus `Retry-After` for a positive wait.
pub fn error_reply(request_id: &str, error: &ServiceError) -> Reply {
    let mut body = Object::new();
    body.insert("code", error.code.as_str().into());
    body.insert("message", error.message.as_str().into());
    body.insert("requestId", request_id.into());
    body.insert("retryable", error.retryable.into());
    if let Some(details) = &error.details {
        body.insert("details", Value::Object(details.clone()));
    }
    let mut envelope = Object::new();
    envelope.insert("error", Value::Object(body));
    let retry_after = error
        .details
        .as_ref()
        .and_then(|d| d.get("retryAfterSeconds"))
        .and_then(Value::as_f64)
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0);
    // Error envelopes are never negotiated (status is not 200).
    let mut reply = write_json(&Negotiation::default(), error.status, &Value::Object(envelope)).unwrap_or_else(|_| {
        // Unreachable in practice: an envelope is far below the limit.
        Reply { status: error.status, headers: response_headers(JSON_CONTENT_TYPE), body: ReplyBody::Empty }
    });
    if let Some(seconds) = retry_after {
        reply.headers.insert(0, ("retry-after".into(), aiden_json::js_number_to_string(seconds.ceil())));
    }
    reply
}

/// `invalid_request` with `message` (400).
pub fn invalid(message: &str) -> HostError {
    HostError::service(ErrorCode::InvalidRequest, message, 400)
}

/// `not_found` "This endpoint is unavailable." for an unwired dependency.
pub fn endpoint_unavailable() -> HostError {
    HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404)
}

fn has_ascii_control(value: &str) -> bool {
    value.bytes().any(|b| b <= 0x1f || b == 0x7f)
}

/// `decodeURIComponent`: `None` for a malformed escape or invalid UTF-8.
pub fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = bytes.get(index + 1..index + 3)?;
            let text = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(text, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `isSafeEncodedQuery`: every `%` starts a hex escape, the escapes decode as UTF-8, and none is
/// a control character.
pub fn is_safe_encoded_query(query: &str) -> bool {
    if !query.contains('%') {
        return true;
    }
    let bytes = query.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'%' {
            let valid = bytes.get(index + 1..index + 3).is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit));
            if !valid {
                return false;
            }
        }
    }
    decode_uri_component(&query.replace('+', " ")).is_some_and(|decoded| !has_ascii_control(&decoded))
}

fn invalid_url() -> HostError {
    invalid("The request URL is invalid.")
}

/// `requestTarget(request)`: the path below the base path (empty when outside it) and the raw
/// query. Paths are never percent-decoded.
pub fn request_target(raw: &str) -> HostResult<(String, String)> {
    if raw.is_empty()
        || raw.encode_utf16().count() > MAX_REQUEST_URL_LENGTH
        || raw.contains('#')
        || raw.contains('\\')
        || has_ascii_control(raw)
    {
        return Err(invalid_url());
    }
    let (path, query) = match raw.find('?') {
        Some(at) => (&raw[..at], Some(&raw[at + 1..])),
        None => (raw, None),
    };
    if path.contains('%') || query.is_some_and(|q| !is_safe_encoded_query(q)) {
        return Err(invalid_url());
    }
    if !path.starts_with('/') || path.contains("//") || path.split('/').any(|s| s == "." || s == "..") {
        return Err(invalid_url());
    }
    let query = query.unwrap_or_default().to_owned();
    let prefix = format!("{BASE_PATH}/");
    if path.starts_with(&prefix) {
        return Ok((path[BASE_PATH.len()..].to_owned(), query));
    }
    Ok((String::new(), query))
}

/// `requireNoQuery(query)`.
pub fn require_no_query(query: &str) -> HostResult<()> {
    if query.is_empty() { Ok(()) } else { Err(invalid("This endpoint does not accept query parameters.")) }
}

/// `singleRawQueryValue(query, key, message)`.
pub fn single_raw_query_value(query: &str, key: &str, message: &str) -> HostResult<Option<String>> {
    if query.is_empty() {
        return Ok(None);
    }
    match query.find('=') {
        Some(separator) if separator > 0 && &query[..separator] == key && !query.contains('&') => {
            Ok(Some(query[separator + 1..].to_owned()))
        }
        _ => Err(invalid(message)),
    }
}

/// `new URLSearchParams(query)`: `(key, value)` pairs with `+` as space and lossy escapes.
pub fn url_search_params(query: &str) -> Vec<(String, String)> {
    let decode = |text: &str| -> String {
        let spaced = text.replace('+', " ");
        decode_uri_component(&spaced).unwrap_or(spaced)
    };
    query
        .split('&')
        .filter(|component| !component.is_empty())
        .map(|component| match component.find('=') {
            Some(at) => (decode(&component[..at]), decode(&component[at + 1..])),
            None => (decode(component), String::new()),
        })
        .collect()
}

/// `^[A-Za-z0-9._:-]{1,128}$`.
pub fn is_safe_id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// `^[A-Za-z0-9_-]{1,128}$`.
pub fn is_workspace_id(value: &str) -> bool {
    (1..=128).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// `^[\x21-\x7e]{16,128}$`.
pub fn is_idempotency_key(value: &str) -> bool {
    (16..=128).contains(&value.len()) && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// `requiredHeader(request, "idempotency-key", …)`.
pub fn idempotency_key(value: Option<&str>) -> HostResult<String> {
    value
        .filter(|v| is_idempotency_key(v))
        .map(str::to_owned)
        .ok_or_else(|| invalid("Idempotency-Key is required and invalid."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gzip_negotiation_follows_weights() {
        assert!(accepts_gzip(Some("gzip")));
        assert!(accepts_gzip(Some("br, gzip;q=0.5")));
        assert!(!accepts_gzip(Some("gzip;q=0")));
        assert!(accepts_gzip(Some("*")));
        assert!(!accepts_gzip(Some("identity")));
        assert!(!accepts_gzip(None));
        assert!(accepts_gzip(Some("x-gzip")));
        assert!(!accepts_gzip(Some("gzip;q=abc")));
        // A non-ASCII parameter must not split a character (the in-process Router API takes
        // raw header text).
        assert!(accepts_gzip(Some("gzip;a\u{e9}")));
        assert!(accepts_gzip(Some("gzip;\u{e9}")));
        assert!(!accepts_gzip(Some("gzip;q=\u{e9}")));
    }

    #[test]
    fn targets_strip_the_base_path_and_refuse_traversal() {
        assert_eq!(request_target("/api/aiden/v1/health").ok(), Some(("/health".into(), String::new())));
        assert_eq!(request_target("/health").ok(), Some((String::new(), String::new())));
        assert!(request_target("/api/aiden/v1/../x").is_err());
        assert!(request_target("/api/aiden/v1/%2e%2e/x").is_err());
        assert!(request_target("/api/aiden/v1//x").is_err());
        assert!(request_target("/api/aiden/v1/x?a=%zz").is_err());
        assert!(request_target("/api/aiden/v1/x?a=%0a").is_err());
        assert!(request_target("/api/aiden/v1/x?a=%C3%A9").is_ok());
    }
}
